//! The GPUI window: top bar, sidebar, disk table with to-scale disk maps,
//! and a properties panel. Read-only in this version: the Apply, Discard
//! and Undo buttons are shown but have nothing to act on yet.

use crate::strings as s;
use crate::view::{self, MapBlock, Selection};
use ferrodisk_core::model::{Segment, Snapshot};
use ferrodisk_core::text;
use ferrodisk_core::units::Bytes;
use gpui::{
    App, Bounds, Context, FontWeight, SharedString, Task, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, relative, rgb, size,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Colours of the dark theme (the light theme comes in Phase 9).
struct Theme;
impl Theme {
    const BG: u32 = 0x16181D;
    const PANEL: u32 = 0x1E2128;
    const BORDER: u32 = 0x2C3038;
    const TEXT: u32 = 0xE6E8EC;
    const MUTED: u32 = 0x8A909C;
    const ACCENT: u32 = 0x4C8DFF;
    const SELECTED: u32 = 0xFFFFFF;
    const WARN_BG: u32 = 0x3A2F14;
}

pub struct FerrodiskApp {
    snapshot: Option<Snapshot>,
    loading: bool,
    elevated: bool,
    selection: Selection,
    generation: u64,
    changed: Arc<AtomicBool>,
    _watcher: Option<ferrodisk_win::devwatch::DeviceWatcher>,
    _poll: Task<()>,
}

impl FerrodiskApp {
    fn new(cx: &mut Context<Self>) -> Self {
        let elevated = ferrodisk_win::elevation::is_elevated().unwrap_or(false);
        let changed = Arc::new(AtomicBool::new(false));
        let flag = changed.clone();
        // L1: a disk arriving or leaving marks the view stale.
        let watcher =
            ferrodisk_win::devwatch::DeviceWatcher::start(move || flag.store(true, Ordering::SeqCst)).ok();
        let poll_flag = changed.clone();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(750)).await;
                if poll_flag.swap(false, Ordering::SeqCst)
                    && this.update(cx, |app, cx| app.refresh(cx)).is_err()
                {
                    break;
                }
            }
        });
        let mut app = FerrodiskApp {
            snapshot: None,
            loading: false,
            elevated,
            selection: Selection::None,
            generation: 0,
            changed,
            _watcher: watcher,
            _poll: poll,
        };
        if elevated {
            app.refresh(cx);
        }
        app
    }

    /// Reads every disk again on a background thread.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading || !self.elevated {
            if self.loading {
                self.changed.store(true, Ordering::SeqCst);
            }
            return;
        }
        self.loading = true;
        self.generation += 1;
        let generation = self.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move { ferrodisk_win::inventory::snapshot(generation) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.loading = false;
                app.selection = keep_selection(app.selection, &snap);
                app.snapshot = Some(snap);
                cx.notify();
            });
        })
        .detach();
    }

    fn select(&mut self, sel: Selection, cx: &mut Context<Self>) {
        self.selection = sel;
        cx.notify();
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, label: &'static str, enabled: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(rgb(Theme::BORDER))
                .text_sm()
                .when(enabled, |b| b.cursor_pointer().bg(rgb(Theme::PANEL)))
                .when(!enabled, |b| b.text_color(rgb(Theme::MUTED)))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(Theme::BORDER))
            .bg(rgb(Theme::PANEL))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_lg()
                    .child(s::WINDOW_TITLE),
            )
            .child(div().flex_1())
            .child(div().text_sm().text_color(rgb(Theme::MUTED)).child(s::pending(0)))
            .child(button("apply", s::APPLY, false))
            .child(button("discard", s::DISCARD, false))
            .child(button("undo", s::UNDO, false))
            .child(
                button("refresh", s::REFRESH, self.elevated)
                    .on_click(cx.listener(|app, _, _, cx| app.refresh(cx))),
            )
    }

    fn sidebar(&self) -> impl IntoElement {
        let mut col = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .w(px(210.))
            .flex_shrink_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(Theme::BORDER))
            .bg(rgb(Theme::PANEL))
            .p_3()
            .gap_1();
        for (group, actions) in s::SIDEBAR {
            col = col.child(
                div()
                    .mt_2()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(Theme::MUTED))
                    .child(group.to_uppercase()),
            );
            for (name, _phase) in *actions {
                col = col.child(
                    div()
                        .pl_2()
                        .py(px(3.))
                        .text_sm()
                        .text_color(rgb(Theme::MUTED))
                        .child(*name),
                );
            }
        }
        col.child(
            div()
                .mt_3()
                .text_xs()
                .text_color(rgb(Theme::MUTED))
                .child(s::COMING_LATER),
        )
    }

    fn block(&self, disk: usize, b: &MapBlock, cx: &mut Context<Self>) -> impl IntoElement {
        let sel = match b.segment {
            Segment::Partition(part) => Selection::Partition { disk, part },
            Segment::Free { .. } => Selection::Free {
                disk,
                seg: b.seg_index,
            },
        };
        let selected = self.selection == sel;
        let id = ("block", disk * 1000 + b.seg_index);
        div()
            .id(id)
            .relative()
            .flex_none()
            .w(relative(b.w))
            .h_full()
            .px_1()
            .border_1()
            .border_color(rgb(if selected { Theme::SELECTED } else { Theme::BG }))
            .bg(rgb(b.color))
            .overflow_hidden()
            .cursor_pointer()
            .on_click(cx.listener(move |app, _, _, cx| app.select(sel, cx)))
            .when_some(b.used, |el, used| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .h(px(5.))
                        .w(relative(used))
                        .bg(rgb(0xFFFFFF))
                        .opacity(0.55),
                )
            })
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .truncate()
                    .child(b.title.clone()),
            )
            .child(div().text_xs().truncate().child(b.subtitle.clone()))
    }

    fn disks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("disks")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .p_4()
            .gap_4();
        col = col.child(
            div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(Theme::WARN_BG))
                .text_sm()
                .child(text::READ_ONLY_BANNER),
        );
        if !self.elevated {
            return col.child(
                div()
                    .text_color(rgb(Theme::TEXT))
                    .child(ferrodisk_win::elevation::NOT_ELEVATED_MESSAGE),
            );
        }
        let Some(snap) = &self.snapshot else {
            return col.child(div().text_color(rgb(Theme::MUTED)).child(s::LOADING));
        };
        if snap.disks.is_empty() {
            col = col.child(div().child(s::NO_DISKS));
        }
        for (i, d) in snap.disks.iter().enumerate() {
            let selected = self.selection == Selection::Disk(i);
            let header = div()
                .id(("disk", i))
                .flex()
                .gap_4()
                .items_center()
                .cursor_pointer()
                .on_click(cx.listener(move |app, _, _, cx| app.select(Selection::Disk(i), cx)))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(if selected { Theme::ACCENT } else { Theme::TEXT }))
                        .child(format!("{} {}", s::COL_DISK, d.number)),
                )
                .child(div().flex_1().truncate().child(if d.model.is_empty() {
                    "—".to_string()
                } else {
                    d.model.clone()
                }))
                .child(div().text_sm().text_color(rgb(Theme::MUTED)).child(d.bus.clone()))
                .child(div().text_sm().child(Bytes(d.size).to_string()))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(Theme::MUTED))
                        .child(d.style.name()),
                );
            let mut bar = div().flex().w_full().h(px(52.)).rounded_md().overflow_hidden();
            for b in view::disk_map(d) {
                bar = bar.child(self.block(i, &b, cx));
            }
            let mut card = div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(rgb(if selected { Theme::ACCENT } else { Theme::BORDER }))
                .bg(rgb(Theme::PANEL))
                .child(header)
                .child(bar);
            for n in &d.notes {
                card = card.child(div().text_xs().text_color(rgb(Theme::MUTED)).child(n.clone()));
            }
            col = col.child(card);
        }
        for e in &snap.errors {
            col = col.child(div().text_sm().text_color(rgb(0xE0A040)).child(e.clone()));
        }
        col
    }

    fn properties(&self) -> impl IntoElement {
        let mut col = div()
            .id("properties")
            .flex()
            .flex_col()
            .w(px(320.))
            .flex_shrink_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(rgb(Theme::BORDER))
            .bg(rgb(Theme::PANEL))
            .p_4()
            .gap_2()
            .child(div().font_weight(FontWeight::BOLD).child(s::PROPERTIES));
        let rows = self
            .snapshot
            .as_ref()
            .map(|snap| view::properties(snap, self.selection))
            .unwrap_or_default();
        if rows.is_empty() {
            return col.child(
                div()
                    .text_sm()
                    .text_color(rgb(Theme::MUTED))
                    .child(s::NOTHING_SELECTED),
            );
        }
        for (k, v) in rows {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(Theme::MUTED))
                            .child(SharedString::from(k)),
                    )
                    .child(div().text_sm().child(SharedString::from(v))),
            );
        }
        col
    }
}

impl std::fmt::Debug for FerrodiskApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FerrodiskApp")
            .field("loading", &self.loading)
            .field("elevated", &self.elevated)
            .field("selection", &self.selection)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// Keeps the selection if it still points at something after a refresh.
fn keep_selection(sel: Selection, snap: &Snapshot) -> Selection {
    let ok = match sel {
        Selection::None => true,
        Selection::Disk(d) => d < snap.disks.len(),
        Selection::Partition { disk, part } => {
            snap.disks.get(disk).is_some_and(|d| part < d.partitions.len())
        }
        Selection::Free { disk, seg } => snap.disks.get(disk).is_some_and(|d| seg < d.segments().len()),
    };
    if ok { sel } else { Selection::None }
}

impl Render for FerrodiskApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(Theme::BG))
            .text_color(rgb(Theme::TEXT))
            .child(self.top_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar())
                    .child(self.disks(cx))
                    .child(self.properties()),
            )
    }
}

/// Opens the main window.
pub fn run() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(s::WINDOW_TITLE.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(FerrodiskApp::new),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
