//! The safety guard.
//!
//! Rules (README, "Golden rule"):
//!
//! * [`SafeWriter`] is the only way to write a sector. It needs a
//!   [`WriteToken`], and only [`Guard`] issues tokens.
//! * Disks inside the test harness folder (a path with a
//!   `ferrodisk-harness` component) and RAM disks can be written in any
//!   build. These are the only disks a debug build can write (G1).
//! * Every other disk (physical, or a VHDX/image the user owns) needs
//!   [`Guard::authorize_confirmed`], which exists only in release builds
//!   with the `physical-writes` feature, and needs the user to type the
//!   disk's model name (G2).
//! * The system and boot disks are refused unless the guard runs in the
//!   PreOS agent (G3).
//! * Locked BitLocker, dynamic, Storage Spaces, RAID/VMD, hibernated, Fast
//!   Startup, read-only and offline disks are refused with a reason (G8,
//!   L17).
//! * A token lists the byte ranges the plan may touch; a write outside them
//!   is a hard error (G4).
//! * A token pins the disk's identity; [`SafeWriter::open`] refuses if any
//!   part of it changed since (G2, L1).

use crate::identity::{DiskIdentity, DiskKind};
use crate::io::{BlockDevice, BlockWrite, IoError, WriteProof};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Name of the folder the VHDX test harness keeps its disks in.
pub const HARNESS_DIR_NAME: &str = "ferrodisk-harness";

/// Where the guard is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Inside running Windows.
    Normal,
    /// Inside the WinPE agent, where the Windows volume is not in use.
    PreOs,
}

/// A byte range the plan is allowed to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub start: u64,
    pub len: u64,
}

impl Extent {
    pub fn new(start: u64, len: u64) -> Self {
        Extent { start, len }
    }
    pub fn end(&self) -> u64 {
        self.start + self.len
    }
    fn contains(&self, offset: u64, len: u64) -> bool {
        offset >= self.start && offset.checked_add(len).is_some_and(|e| e <= self.end())
    }
}

/// Why the guard said no. The `Display` text is shown to the user as is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error(
        "Writing to this disk is switched off in this build. Development builds can only write to test disks in the {HARNESS_DIR_NAME} folder."
    )]
    PhysicalWritesDisabled,
    #[error("{path} is not inside the {HARNESS_DIR_NAME} folder, so it is treated as a real disk.")]
    NotInHarness { path: String },
    #[error("This disk needs you to type its model name to confirm.")]
    ConfirmationRequired,
    #[error("The name you typed doesn't match this disk's model, \"{expected}\". Nothing was changed.")]
    ConfirmationMismatch { expected: String },
    #[error("This disk doesn't report a model name, so it can't be confirmed safely.")]
    NoModelToConfirm,
    #[error("This is the disk Windows is running from. Changes to it run after a restart, outside Windows.")]
    SystemDisk,
    #[error(
        "This disk holds the boot files this PC started from. Changes to it run after a restart, outside Windows."
    )]
    BootDisk,
    #[error("A BitLocker volume on this disk is locked. Unlock it first.")]
    BitLockerLocked,
    #[error("This is a dynamic disk. Ferrodisk doesn't change dynamic disks yet.")]
    DynamicDisk,
    #[error("This disk belongs to Storage Spaces. Changing it here could break the pool.")]
    StorageSpaces,
    #[error("This disk is behind a RAID controller or Intel VMD. Ferrodisk doesn't change those yet.")]
    RaidOrVmd,
    #[error(
        "A volume on this disk holds a hibernation image. Changing it now would corrupt data; shut Windows down fully first."
    )]
    Hibernated,
    #[error(
        "A volume on this disk was left in a Fast Startup state. Changing it now would corrupt data; turn off Fast Startup or restart first."
    )]
    FastStartup,
    #[error("Windows reports this disk as read-only.")]
    ReadOnly,
    #[error("This disk is offline in Windows.")]
    Offline,
    #[error("The plan doesn't touch any part of the disk.")]
    EmptyPlan,
    #[error("A planned range (byte {start}, {len} bytes) goes past the end of the disk ({size} bytes).")]
    ExtentOutOfRange { start: u64, len: u64, size: u64 },
    #[error("A planned range (byte {start}, {len} bytes) isn't aligned to the {sector}-byte sector size.")]
    ExtentUnaligned { start: u64, len: u64, sector: u32 },
    #[error(
        "The disk changed since the plan was made ({what} is different). Ferrodisk re-reads the disk and plans again."
    )]
    IdentityChanged { what: &'static str },
    #[error("Blocked a write at byte {offset} ({len} bytes) that is outside what plan {plan_id} may touch.")]
    OutsidePlannedExtent { offset: u64, len: u64, plan_id: String },
    #[error(
        "Blocked a write at byte {offset} ({len} bytes) that isn't aligned to the {sector}-byte sector size."
    )]
    UnalignedWrite { offset: u64, len: u64, sector: u32 },
}

/// Permission to write certain byte ranges of one disk, for one plan.
///
/// Only [`Guard`] can make one. It is deliberately not `Clone`.
#[derive(Debug)]
pub struct WriteToken {
    id: u64,
    identity: DiskIdentity,
    extents: Vec<Extent>,
    plan_id: String,
    mode: Mode,
}

impl WriteToken {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn identity(&self) -> &DiskIdentity {
        &self.identity
    }
    pub fn extents(&self) -> &[Extent] {
        &self.extents
    }
    pub fn plan_id(&self) -> &str {
        &self.plan_id
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Issues write tokens.
#[derive(Debug, Clone)]
pub struct Guard {
    mode: Mode,
}

impl Guard {
    pub fn new(mode: Mode) -> Self {
        Guard { mode }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Authorises writes to a RAM disk or a disk in the test harness folder.
    /// Anything else is refused; real disks need
    /// [`Guard::authorize_confirmed`].
    pub fn authorize(
        &self,
        identity: &DiskIdentity,
        extents: &[Extent],
        plan_id: &str,
    ) -> Result<WriteToken, Refusal> {
        match &identity.kind {
            DiskKind::Memory => {}
            DiskKind::ImageFile { path } | DiskKind::Virtual { backing_file: path } => {
                if !is_in_harness(path) {
                    return Err(if cfg!(all(not(debug_assertions), feature = "physical-writes")) {
                        Refusal::ConfirmationRequired
                    } else {
                        Refusal::NotInHarness {
                            path: path.display().to_string(),
                        }
                    });
                }
            }
            DiskKind::Physical => {
                return Err(if cfg!(all(not(debug_assertions), feature = "physical-writes")) {
                    Refusal::ConfirmationRequired
                } else {
                    Refusal::PhysicalWritesDisabled
                });
            }
        }
        self.common_checks(identity, extents)?;
        Ok(self.issue(identity, extents, plan_id))
    }

    /// Authorises writes to a real disk after the user typed its model name.
    ///
    /// This function does not exist in debug builds, or without the
    /// `physical-writes` feature. That is checked by the compile-fail test
    /// `debug_build_has_no_physical_path`.
    #[cfg(all(not(debug_assertions), feature = "physical-writes"))]
    pub fn authorize_confirmed(
        &self,
        identity: &DiskIdentity,
        typed_model: &str,
        extents: &[Extent],
        plan_id: &str,
    ) -> Result<WriteToken, Refusal> {
        check_confirmation(&identity.model, typed_model)?;
        self.common_checks(identity, extents)?;
        Ok(self.issue(identity, extents, plan_id))
    }

    fn common_checks(&self, identity: &DiskIdentity, extents: &[Extent]) -> Result<(), Refusal> {
        let f = &identity.flags;
        if self.mode == Mode::Normal {
            if f.system {
                return Err(Refusal::SystemDisk);
            }
            if f.boot {
                return Err(Refusal::BootDisk);
            }
        }
        let checks = [
            (f.bitlocker_locked, Refusal::BitLockerLocked),
            (f.dynamic, Refusal::DynamicDisk),
            (f.storage_spaces, Refusal::StorageSpaces),
            (f.raid_or_vmd, Refusal::RaidOrVmd),
            (f.hibernated, Refusal::Hibernated),
            (f.fast_startup, Refusal::FastStartup),
            (f.read_only, Refusal::ReadOnly),
            (f.offline, Refusal::Offline),
        ];
        if let Some((_, r)) = checks.into_iter().find(|(set, _)| *set) {
            return Err(r);
        }
        if extents.is_empty() || extents.iter().all(|e| e.len == 0) {
            return Err(Refusal::EmptyPlan);
        }
        let sector = identity.logical_sector.max(1) as u64;
        for e in extents {
            if e.start
                .checked_add(e.len)
                .is_none_or(|end| end > identity.size_bytes)
            {
                return Err(Refusal::ExtentOutOfRange {
                    start: e.start,
                    len: e.len,
                    size: identity.size_bytes,
                });
            }
            if e.start % sector != 0 || e.len % sector != 0 {
                return Err(Refusal::ExtentUnaligned {
                    start: e.start,
                    len: e.len,
                    sector: identity.logical_sector,
                });
            }
        }
        Ok(())
    }

    fn issue(&self, identity: &DiskIdentity, extents: &[Extent], plan_id: &str) -> WriteToken {
        let id = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        tracing::info!(token = id, plan = plan_id, disk = %identity.device_path, "write token issued");
        WriteToken {
            id,
            identity: identity.clone(),
            extents: extents.to_vec(),
            plan_id: plan_id.to_string(),
            mode: self.mode,
        }
    }
}

/// Whether `path` lies inside a folder named [`HARNESS_DIR_NAME`].
pub fn is_in_harness(path: &Path) -> bool {
    // Reject relative paths and `..`, so a path can't climb out of the folder.
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let mut comps = path.components().collect::<Vec<_>>();
    comps.pop(); // the file itself doesn't count
    comps
        .iter()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(HARNESS_DIR_NAME))
}

/// Compares what the user typed with the disk's model name, ignoring case and
/// surrounding spaces.
pub fn check_confirmation(model: &str, typed: &str) -> Result<(), Refusal> {
    let model = model.trim();
    if model.is_empty() {
        return Err(Refusal::NoModelToConfirm);
    }
    if model.eq_ignore_ascii_case(typed.trim()) {
        Ok(())
    } else {
        Err(Refusal::ConfirmationMismatch {
            expected: model.to_string(),
        })
    }
}

/// Error from a guarded write.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error(transparent)]
    Io(#[from] IoError),
}

/// The only path to write a sector.
#[derive(Debug)]
pub struct SafeWriter<D: BlockWrite> {
    dev: D,
    token: WriteToken,
    proof: WriteProof,
    bytes_written: u64,
}

impl<D: BlockWrite> SafeWriter<D> {
    /// Opens `dev` for writing under `token`. `current` is the identity read
    /// from the disk just now; every field must still match the token.
    pub fn open(dev: D, token: WriteToken, current: &DiskIdentity) -> Result<Self, Refusal> {
        let t = &token.identity;
        let diffs: [(&'static str, bool); 8] = [
            ("disk kind", t.kind != current.kind),
            ("device path", t.device_path != current.device_path),
            ("model", t.model != current.model),
            ("serial number", t.serial != current.serial),
            (
                "size",
                t.size_bytes != current.size_bytes || dev.len() != t.size_bytes,
            ),
            (
                "sector size",
                t.logical_sector != current.logical_sector
                    || t.physical_sector != current.physical_sector
                    || dev.logical_sector_size() != t.logical_sector,
            ),
            (
                "partition table",
                t.table_fingerprint != current.table_fingerprint,
            ),
            ("disk state", t.flags != current.flags),
        ];
        if let Some((what, _)) = diffs.into_iter().find(|(_, d)| *d) {
            tracing::warn!(plan = %token.plan_id, what, "identity changed; refusing to open");
            return Err(Refusal::IdentityChanged { what });
        }
        Ok(SafeWriter {
            dev,
            token,
            proof: WriteProof::new(),
            bytes_written: 0,
        })
    }

    pub fn token(&self) -> &WriteToken {
        &self.token
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Writes `buf` at `offset`, only if the whole range is sector-aligned
    /// and inside one of the token's extents.
    pub fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), WriteError> {
        let len = buf.len() as u64;
        let sector = self.dev.logical_sector_size();
        if !offset.is_multiple_of(sector as u64) || !len.is_multiple_of(sector as u64) {
            tracing::error!(plan = %self.token.plan_id, offset, len, "unaligned write blocked");
            return Err(Refusal::UnalignedWrite { offset, len, sector }.into());
        }
        if !self.token.extents.iter().any(|e| e.contains(offset, len)) {
            tracing::error!(plan = %self.token.plan_id, offset, len, "write outside planned extents blocked");
            return Err(Refusal::OutsidePlannedExtent {
                offset,
                len,
                plan_id: self.token.plan_id.clone(),
            }
            .into());
        }
        self.dev.write_at(&self.proof, offset, buf)?;
        self.bytes_written += len;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), WriteError> {
        Ok(self.dev.flush(&self.proof)?)
    }

    pub fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.dev.read_at(offset, buf)
    }

    /// Flushes and gives the device back. The token is consumed.
    pub fn finish(mut self) -> Result<D, WriteError> {
        self.flush()?;
        tracing::info!(plan = %self.token.plan_id, bytes = self.bytes_written, "writer finished");
        Ok(self.dev)
    }

    /// Read access to the device for tests and verification.
    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }
}

impl<D: BlockWrite> BlockDevice for SafeWriter<D> {
    fn len(&self) -> u64 {
        self.dev.len()
    }
    fn logical_sector_size(&self) -> u32 {
        self.dev.logical_sector_size()
    }
    fn physical_sector_size(&self) -> u32 {
        self.dev.physical_sector_size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.dev.read_at(offset, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::DiskFlags;
    use crate::io::MemDisk;
    use crate::units::MIB;
    use std::path::PathBuf;

    fn harness_path() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\work\target\ferrodisk-harness\t1.vhdx")
        } else {
            PathBuf::from("/work/target/ferrodisk-harness/t1.vhdx")
        }
    }

    fn outside_path() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\Users\me\disk.vhdx")
        } else {
            PathBuf::from("/home/me/disk.vhdx")
        }
    }

    fn ident(kind: DiskKind) -> DiskIdentity {
        DiskIdentity {
            kind,
            device_path: r"\\.\PhysicalDrive7".into(),
            model: "Msft Virtual Disk".into(),
            serial: "S1".into(),
            size_bytes: 64 * MIB,
            logical_sector: 512,
            physical_sector: 4096,
            table_fingerprint: "abc".into(),
            flags: DiskFlags::default(),
        }
    }

    fn virt() -> DiskIdentity {
        ident(DiskKind::Virtual {
            backing_file: harness_path(),
        })
    }

    fn all() -> Vec<Extent> {
        vec![Extent::new(0, 64 * MIB)]
    }

    #[test]
    fn debug_build_refuses_physical_disk() {
        let g = Guard::new(Mode::Normal);
        let r = g.authorize(&ident(DiskKind::Physical), &all(), "p1").unwrap_err();
        if cfg!(debug_assertions) || !cfg!(feature = "physical-writes") {
            assert_eq!(r, Refusal::PhysicalWritesDisabled);
        } else {
            assert_eq!(r, Refusal::ConfirmationRequired);
        }
    }

    #[test]
    fn guard_virtual_requires_file_backed_and_temp_path() {
        let g = Guard::new(Mode::Normal);
        assert!(g.authorize(&virt(), &all(), "p1").is_ok());
        let outside = ident(DiskKind::Virtual {
            backing_file: outside_path(),
        });
        assert!(g.authorize(&outside, &all(), "p1").is_err());
        let relative = ident(DiskKind::Virtual {
            backing_file: PathBuf::from("ferrodisk-harness/t.vhdx"),
        });
        assert!(g.authorize(&relative, &all(), "p1").is_err());
        let climbing = ident(DiskKind::Virtual {
            backing_file: harness_path().join("..").join("..").join("x.vhdx"),
        });
        assert!(g.authorize(&climbing, &all(), "p1").is_err());
        // The harness name must be a folder, not the file itself.
        let file_named = if cfg!(windows) {
            PathBuf::from(r"C:\x\ferrodisk-harness")
        } else {
            PathBuf::from("/x/ferrodisk-harness")
        };
        assert!(!is_in_harness(&file_named));
    }

    #[test]
    fn guard_refuses_system_disk_outside_preos() {
        let mut id = virt();
        id.flags.system = true;
        assert_eq!(
            Guard::new(Mode::Normal).authorize(&id, &all(), "p").unwrap_err(),
            Refusal::SystemDisk
        );
        assert!(Guard::new(Mode::PreOs).authorize(&id, &all(), "p").is_ok());
        let mut id = virt();
        id.flags.boot = true;
        assert_eq!(
            Guard::new(Mode::Normal).authorize(&id, &all(), "p").unwrap_err(),
            Refusal::BootDisk
        );
    }

    #[test]
    fn guard_refusals_have_reasons() {
        type Set = fn(&mut DiskFlags);
        let cases: [(Set, Refusal); 8] = [
            (|f| f.bitlocker_locked = true, Refusal::BitLockerLocked),
            (|f| f.dynamic = true, Refusal::DynamicDisk),
            (|f| f.storage_spaces = true, Refusal::StorageSpaces),
            (|f| f.raid_or_vmd = true, Refusal::RaidOrVmd),
            (|f| f.hibernated = true, Refusal::Hibernated),
            (|f| f.fast_startup = true, Refusal::FastStartup),
            (|f| f.read_only = true, Refusal::ReadOnly),
            (|f| f.offline = true, Refusal::Offline),
        ];
        let g = Guard::new(Mode::PreOs);
        for (set, want) in cases {
            let mut id = virt();
            set(&mut id.flags);
            let got = g.authorize(&id, &all(), "p").unwrap_err();
            assert_eq!(got, want);
            let text = got.to_string();
            assert!(text.len() > 20 && text.ends_with('.'), "reason too thin: {text}");
        }
    }

    #[test]
    fn guard_refuses_hibernated_volume() {
        let mut id = virt();
        id.flags.hibernated = true;
        assert_eq!(
            Guard::new(Mode::Normal).authorize(&id, &all(), "p").unwrap_err(),
            Refusal::Hibernated
        );
    }

    #[test]
    fn guard_refuses_fast_startup_volume() {
        let mut id = virt();
        id.flags.fast_startup = true;
        assert_eq!(
            Guard::new(Mode::Normal).authorize(&id, &all(), "p").unwrap_err(),
            Refusal::FastStartup
        );
    }

    #[test]
    fn extents_are_checked() {
        let g = Guard::new(Mode::Normal);
        assert_eq!(g.authorize(&virt(), &[], "p").unwrap_err(), Refusal::EmptyPlan);
        assert!(matches!(
            g.authorize(&virt(), &[Extent::new(64 * MIB - 512, 1024)], "p"),
            Err(Refusal::ExtentOutOfRange { .. })
        ));
        assert!(matches!(
            g.authorize(&virt(), &[Extent::new(u64::MAX - 1, 1024)], "p"),
            Err(Refusal::ExtentOutOfRange { .. })
        ));
        assert!(matches!(
            g.authorize(&virt(), &[Extent::new(100, 512)], "p"),
            Err(Refusal::ExtentUnaligned { .. })
        ));
    }

    #[test]
    fn confirmation_must_match_model() {
        assert!(check_confirmation("Samsung SSD 990 PRO 2TB", " samsung ssd 990 pro 2tb ").is_ok());
        assert_eq!(
            check_confirmation("Samsung SSD 990 PRO 2TB", "Samsung"),
            Err(Refusal::ConfirmationMismatch {
                expected: "Samsung SSD 990 PRO 2TB".into()
            })
        );
        assert_eq!(check_confirmation("  ", "x"), Err(Refusal::NoModelToConfirm));
    }

    fn mem_setup() -> (MemDisk, DiskIdentity) {
        let mut d = MemDisk::new(4 * MIB, 512);
        let id = DiskIdentity::memory(&mut d).unwrap();
        (d, id)
    }

    #[test]
    fn token_rejects_identity_change() {
        let g = Guard::new(Mode::Normal);
        let (d, id) = mem_setup();
        let mut changed = id.clone();
        changed.serial = "other".into();
        let t = g.authorize(&id, &[Extent::new(0, 4 * MIB)], "p").unwrap();
        assert_eq!(
            SafeWriter::open(d.clone(), t, &changed).unwrap_err(),
            Refusal::IdentityChanged {
                what: "serial number"
            }
        );
        let mut changed = id.clone();
        changed.table_fingerprint = "different".into();
        let t = g.authorize(&id, &[Extent::new(0, 4 * MIB)], "p").unwrap();
        assert_eq!(
            SafeWriter::open(d.clone(), t, &changed).unwrap_err(),
            Refusal::IdentityChanged {
                what: "partition table"
            }
        );
        // A device of a different size than the token says.
        let other = MemDisk::new(8 * MIB, 512);
        let t = g.authorize(&id, &[Extent::new(0, 4 * MIB)], "p").unwrap();
        assert_eq!(
            SafeWriter::open(other, t, &id).unwrap_err(),
            Refusal::IdentityChanged { what: "size" }
        );
    }

    #[test]
    fn write_outside_extent_is_error() {
        let g = Guard::new(Mode::Normal);
        let (d, id) = mem_setup();
        let t = g.authorize(&id, &[Extent::new(MIB, MIB)], "plan-7").unwrap();
        let mut w = SafeWriter::open(d, t, &id).unwrap();
        w.write_at(MIB, &[1u8; 512]).unwrap();
        w.write_at(2 * MIB - 512, &[2u8; 512]).unwrap();
        let e = w.write_at(2 * MIB - 512, &[3u8; 1024]).unwrap_err();
        assert!(matches!(
            e,
            WriteError::Refused(Refusal::OutsidePlannedExtent { ref plan_id, .. }) if plan_id == "plan-7"
        ));
        assert!(matches!(
            w.write_at(0, &[0u8; 512]),
            Err(WriteError::Refused(Refusal::OutsidePlannedExtent { .. }))
        ));
        assert!(matches!(
            w.write_at(MIB + 1, &[0u8; 512]),
            Err(WriteError::Refused(Refusal::UnalignedWrite { .. }))
        ));
        assert_eq!(w.bytes_written(), 1024);
        let d = w.finish().unwrap();
        assert_eq!(d.bytes()[MIB as usize], 1);
        assert_eq!(d.bytes()[(2 * MIB - 1) as usize], 2);
        assert_eq!(d.bytes()[(2 * MIB) as usize], 0);
    }
}
