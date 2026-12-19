//! Storage bus types (`STORAGE_BUS_TYPE`), kept platform-free so detection
//! logic can be tested anywhere.

/// The bus a disk is connected through, as Windows reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bus {
    Scsi,
    Atapi,
    Ata,
    Ieee1394,
    Ssa,
    Fibre,
    Usb,
    Raid,
    Iscsi,
    Sas,
    Sata,
    Sd,
    Mmc,
    Virtual,
    FileBackedVirtual,
    Spaces,
    Nvme,
    Scm,
    Ufs,
    Other(i32),
}

impl Bus {
    /// Maps the numeric `STORAGE_BUS_TYPE` value.
    pub fn from_raw(v: i32) -> Bus {
        match v {
            1 => Bus::Scsi,
            2 => Bus::Atapi,
            3 => Bus::Ata,
            4 => Bus::Ieee1394,
            5 => Bus::Ssa,
            6 => Bus::Fibre,
            7 => Bus::Usb,
            8 => Bus::Raid,
            9 => Bus::Iscsi,
            10 => Bus::Sas,
            11 => Bus::Sata,
            12 => Bus::Sd,
            13 => Bus::Mmc,
            14 => Bus::Virtual,
            15 => Bus::FileBackedVirtual,
            16 => Bus::Spaces,
            17 => Bus::Nvme,
            18 => Bus::Scm,
            19 => Bus::Ufs,
            o => Bus::Other(o),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Bus::Scsi => "SCSI",
            Bus::Atapi => "ATAPI",
            Bus::Ata => "ATA",
            Bus::Ieee1394 => "FireWire",
            Bus::Ssa => "SSA",
            Bus::Fibre => "Fibre Channel",
            Bus::Usb => "USB",
            Bus::Raid => "RAID",
            Bus::Iscsi => "iSCSI",
            Bus::Sas => "SAS",
            Bus::Sata => "SATA",
            Bus::Sd => "SD card",
            Bus::Mmc => "MMC",
            Bus::Virtual => "Virtual",
            Bus::FileBackedVirtual => "Virtual disk file",
            Bus::Spaces => "Storage Spaces",
            Bus::Nvme => "NVMe",
            Bus::Scm => "Storage class memory",
            Bus::Ufs => "UFS",
            Bus::Other(_) => "Other",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_bus_values() {
        assert_eq!(Bus::from_raw(15), Bus::FileBackedVirtual);
        assert_eq!(Bus::from_raw(16), Bus::Spaces);
        assert_eq!(Bus::from_raw(7), Bus::Usb);
        assert_eq!(Bus::from_raw(99), Bus::Other(99));
        assert_eq!(Bus::Nvme.name(), "NVMe");
    }
}
