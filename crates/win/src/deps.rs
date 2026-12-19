//! Gathers what on this PC refers to which drive (L7): environment
//! variables and PATH, known folders, services, page files, WSL
//! distributions and installed programs, from the registry.

use crate::wide::{from_wide, to_wide};
use ferrodisk_core::deps::{Kind, Reference, path_entries};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_NOEXPAND, RRF_RT_ANY, RegCloseKey,
    RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key came from RegOpenKeyExW and is closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open(root: HKEY, path: &str) -> Option<Key> {
    let p = to_wide(path);
    let mut k = HKEY::default();
    // SAFETY: `p` is NUL-terminated; `k` is an out-pointer.
    let rc = unsafe { RegOpenKeyExW(root, PCWSTR(p.as_ptr()), None, KEY_READ, &mut k) };
    (rc == ERROR_SUCCESS).then_some(Key(k))
}

fn subkeys(k: &Key) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0.. {
        let mut name = vec![0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: `name` is a live buffer of `len` UTF-16 units.
        let rc = unsafe {
            RegEnumKeyExW(
                k.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        out.push(from_wide(&name[..len as usize]));
    }
    out
}

/// Value names and their string data (REG_SZ, REG_EXPAND_SZ unexpanded,
/// REG_MULTI_SZ joined with `;`).
fn values(k: &Key) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for i in 0.. {
        let mut name = vec![0u16; 512];
        let mut nlen = name.len() as u32;
        let mut data = vec![0u8; 16 * 1024];
        let mut dlen = data.len() as u32;
        let mut ty = 0u32;
        // SAFETY: both buffers are live with their lengths passed in.
        let rc = unsafe {
            RegEnumValueW(
                k.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut nlen,
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut dlen),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        // REG_SZ = 1, REG_EXPAND_SZ = 2, REG_MULTI_SZ = 7.
        if matches!(ty, 1 | 2 | 7) {
            let units: Vec<u16> = data[..dlen as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let s = units
                .split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect::<Vec<_>>()
                .join(";");
            out.push((from_wide(&name[..nlen as usize]), s));
        }
    }
    out
}

fn get(root: HKEY, path: &str, value: &str) -> Option<String> {
    let p = to_wide(path);
    let v = to_wide(value);
    let mut buf = vec![0u16; 8192];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: strings are NUL-terminated; `buf` is live with `bytes` bytes.
    let rc = unsafe {
        RegGetValueW(
            root,
            PCWSTR(p.as_ptr()),
            PCWSTR(v.as_ptr()),
            RRF_RT_ANY | RRF_NOEXPAND,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    (rc == ERROR_SUCCESS).then(|| {
        let units = &buf[..(bytes as usize / 2).min(buf.len())];
        units
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect::<Vec<_>>()
            .join(";")
    })
}

/// Everything found. Parts that can't be read are skipped.
pub fn gather() -> Vec<Reference> {
    let mut refs = Vec::new();
    // Environment of this process (system + user) and the stored values.
    for (k, v) in std::env::vars() {
        if k.eq_ignore_ascii_case("PATH") {
            refs.extend(path_entries(&v, "the PATH variable"));
        } else if v.contains(":\\") {
            refs.push(Reference {
                kind: Kind::EnvVar,
                source: format!("The {k} variable"),
                path: v,
            });
        }
    }
    for (root, path, who) in [
        (
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            "system",
        ),
        (HKEY_CURRENT_USER, r"Environment", "user"),
    ] {
        if let Some(k) = open(root, path) {
            for (name, v) in values(&k) {
                if name.eq_ignore_ascii_case("Path") {
                    refs.extend(path_entries(&v, &format!("the {who} PATH")));
                } else if v.contains(":\\") {
                    refs.push(Reference {
                        kind: Kind::EnvVar,
                        source: format!("The {who} variable {name}"),
                        path: v,
                    });
                }
            }
        }
    }
    // Known folders (Downloads, Documents, ...).
    if let Some(k) = open(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
    ) {
        for (name, v) in values(&k) {
            let friendly = match name.as_str() {
                "{374DE290-123F-4565-9164-39C4925E467B}" => "Downloads".to_string(),
                "Personal" => "Documents".to_string(),
                "My Pictures" => "Pictures".to_string(),
                "My Music" => "Music".to_string(),
                "My Video" => "Videos".to_string(),
                other => other.to_string(),
            };
            refs.push(Reference {
                kind: Kind::KnownFolder,
                source: format!("The {friendly} folder"),
                path: v,
            });
        }
    }
    // Services.
    if let Some(k) = open(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services") {
        for s in subkeys(&k) {
            if let Some(p) = get(
                HKEY_LOCAL_MACHINE,
                &format!(r"SYSTEM\CurrentControlSet\Services\{s}"),
                "ImagePath",
            ) {
                refs.push(Reference {
                    kind: Kind::Service,
                    source: s,
                    path: p,
                });
            }
        }
    }
    // Page files: "D:\pagefile.sys 0 0" entries.
    if let Some(v) = get(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
        "PagingFiles",
    ) {
        for e in v.split(';') {
            refs.push(Reference {
                kind: Kind::PageFile,
                source: "Page file".into(),
                path: e.to_string(),
            });
        }
    }
    // WSL distributions.
    if let Some(k) = open(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Lxss",
    ) {
        for d in subkeys(&k) {
            let base = format!(r"Software\Microsoft\Windows\CurrentVersion\Lxss\{d}");
            if let Some(p) = get(HKEY_CURRENT_USER, &base, "BasePath") {
                let name = get(HKEY_CURRENT_USER, &base, "DistributionName").unwrap_or(d);
                refs.push(Reference {
                    kind: Kind::Wsl,
                    source: name,
                    path: p,
                });
            }
        }
    }
    // Installed programs.
    for (root, path) in [
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
    ] {
        if let Some(k) = open(root, path) {
            for app in subkeys(&k) {
                let sub = format!(r"{path}\{app}");
                if let Some(loc) = get(root, &sub, "InstallLocation").filter(|s| !s.is_empty()) {
                    let name = get(root, &sub, "DisplayName").unwrap_or(app);
                    refs.push(Reference {
                        kind: Kind::InstalledApp,
                        source: name,
                        path: loc,
                    });
                }
            }
        }
    }
    refs
}
