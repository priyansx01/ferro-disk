//! SMART data, parsed from the raw bytes a drive returns.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Status {
    Good,
    /// Worth watching; back up soon.
    Warning,
    /// The drive itself says it is failing, or is already losing data.
    Bad,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Health {
    pub status: Status,
    pub temperature_c: Option<i32>,
    pub power_on_hours: Option<u64>,
    /// Plain-language reasons for the status, most serious first.
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attribute {
    pub id: u8,
    pub name: &'static str,
    pub value: u8,
    pub worst: u8,
    pub threshold: u8,
    pub raw: u64,
    pub prefail: bool,
}

pub fn attribute_name(id: u8) -> &'static str {
    match id {
        1 => "Read error rate",
        5 => "Reallocated sectors",
        9 => "Power-on hours",
        10 => "Spin retries",
        12 => "Power cycles",
        177 => "Wear levelling count",
        187 => "Reported uncorrectable errors",
        188 => "Command timeouts",
        190 | 194 => "Temperature",
        196 => "Reallocation events",
        197 => "Sectors waiting to be reallocated",
        198 => "Sectors that couldn't be read offline",
        199 => "Cable (CRC) errors",
        231 => "SSD life left",
        233 => "Media wearout",
        241 => "Total writes",
        _ => "Vendor-specific",
    }
}

/// Parses ATA SMART READ DATA and READ THRESHOLDS (512 bytes each).
pub fn ata_attributes(data: &[u8], thresholds: &[u8]) -> Vec<Attribute> {
    let mut v = Vec::new();
    if data.len() < 362 {
        return v;
    }
    for i in 0..30 {
        let e = &data[2 + i * 12..2 + i * 12 + 12];
        let id = e[0];
        if id == 0 {
            continue;
        }
        let flags = u16::from_le_bytes([e[1], e[2]]);
        let mut raw = [0u8; 8];
        raw[..6].copy_from_slice(&e[5..11]);
        let threshold = (0..30)
            .filter_map(|j| thresholds.get(2 + j * 12..2 + j * 12 + 2))
            .find(|t| t[0] == id)
            .map_or(0, |t| t[1]);
        v.push(Attribute {
            id,
            name: attribute_name(id),
            value: e[3],
            worst: e[4],
            threshold,
            raw: u64::from_le_bytes(raw),
            prefail: flags & 1 != 0,
        });
    }
    v
}

pub fn ata_health(attrs: &[Attribute]) -> Health {
    let mut status = Status::Good;
    let mut reasons = Vec::new();
    let raw = |id: u8| attrs.iter().find(|a| a.id == id).map(|a| a.raw);
    for a in attrs {
        if a.prefail && a.threshold != 0 && a.value <= a.threshold {
            status = Status::Bad;
            reasons.push(format!(
                "The drive reports \"{}\" past its failure limit. Copy your data off it now.",
                a.name
            ));
        }
    }
    for (id, what) in [
        (5, "sectors have been replaced with spares"),
        (
            197,
            "sectors are waiting to be replaced because they couldn't be read",
        ),
        (198, "sectors couldn't be read during the drive's own scan"),
        (187, "read errors couldn't be corrected"),
    ] {
        if let Some(n) = raw(id).filter(|&n| n > 0) {
            if status < Status::Warning {
                status = Status::Warning;
            }
            reasons.push(format!("{n} {what}. Back up soon and watch whether this grows."));
        }
    }
    if let Some(n) = raw(199).filter(|&n| n > 0) {
        reasons.push(format!(
            "{n} transfer errors on the cable. Usually a loose or poor cable rather than the drive."
        ));
    }
    let temperature_c = raw(194).or(raw(190)).map(|r| (r & 0xFF) as i32);
    if let Some(t) = temperature_c.filter(|&t| t >= 60) {
        if status < Status::Warning {
            status = Status::Warning;
        }
        reasons.push(format!("It is running hot ({t} °C). Check its airflow."));
    }
    Health {
        status,
        temperature_c,
        power_on_hours: raw(9).map(|r| r & 0xFFFF_FFFF),
        reasons,
    }
}

fn u128_at(b: &[u8], o: usize) -> u128 {
    u128::from_le_bytes(b[o..o + 16].try_into().expect("16 bytes"))
}

/// Parses the NVMe SMART / Health Information log page (log 02h, 512
/// bytes).
pub fn nvme_health(log: &[u8]) -> Health {
    if log.len() < 512 {
        return Health {
            status: Status::Unknown,
            temperature_c: None,
            power_on_hours: None,
            reasons: vec!["The drive's health log was too short to read.".into()],
        };
    }
    let warn = log[0];
    let kelvin = u16::from_le_bytes([log[1], log[2]]) as i32;
    let spare = log[3];
    let spare_threshold = log[4];
    let used = log[5];
    let media_errors = u128_at(log, 160);
    let mut status = Status::Good;
    let mut reasons = Vec::new();
    let bad = |s: &mut Status, r: &mut Vec<String>, msg: String| {
        *s = Status::Bad;
        r.push(msg);
    };
    if warn & 0x04 != 0 {
        bad(
            &mut status,
            &mut reasons,
            "The drive says its reliability has degraded. Copy your data off it now.".into(),
        );
    }
    if warn & 0x08 != 0 {
        bad(
            &mut status,
            &mut reasons,
            "The drive has switched itself to read-only to protect your data.".into(),
        );
    }
    if warn & 0x01 != 0 || (spare_threshold > 0 && spare < spare_threshold) {
        bad(
            &mut status,
            &mut reasons,
            format!(
                "Only {spare}% of its spare space is left, below the drive's limit of {spare_threshold}%."
            ),
        );
    }
    if media_errors > 0 {
        if status < Status::Warning {
            status = Status::Warning;
        }
        reasons.push(format!(
            "{media_errors} data errors couldn't be corrected. Back up soon."
        ));
    }
    if used >= 90 {
        if status < Status::Warning {
            status = Status::Warning;
        }
        reasons.push(format!("{used}% of its rated life is used up."));
    }
    let temperature_c = (kelvin > 0).then_some(kelvin - 273);
    if warn & 0x02 != 0 || temperature_c.is_some_and(|t| t >= 70) {
        if status < Status::Warning {
            status = Status::Warning;
        }
        reasons.push(format!(
            "It is running hot ({} °C). Check its airflow or heatsink.",
            temperature_c.unwrap_or(0)
        ));
    }
    Health {
        status,
        temperature_c,
        power_on_hours: Some(u128_at(log, 128).min(u64::MAX as u128) as u64),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds ATA SMART data with `(id, flags, value, worst, raw)` and
    /// thresholds `(id, threshold)`, in the layout the spec gives.
    fn ata(attrs: &[(u8, u16, u8, u8, u64)], th: &[(u8, u8)]) -> (Vec<u8>, Vec<u8>) {
        let mut d = vec![0u8; 512];
        for (i, &(id, f, v, w, raw)) in attrs.iter().enumerate() {
            let e = &mut d[2 + i * 12..2 + i * 12 + 12];
            e[0] = id;
            e[1..3].copy_from_slice(&f.to_le_bytes());
            e[3] = v;
            e[4] = w;
            e[5..11].copy_from_slice(&raw.to_le_bytes()[..6]);
        }
        let mut t = vec![0u8; 512];
        for (i, &(id, x)) in th.iter().enumerate() {
            t[2 + i * 12] = id;
            t[3 + i * 12] = x;
        }
        (d, t)
    }

    #[test]
    fn healthy_ata_drive() {
        let (d, t) = ata(
            &[
                (5, 0x33, 100, 100, 0),
                (9, 0x32, 95, 95, 12345),
                (194, 0x22, 64, 50, 0x0012_0024),
            ],
            &[(5, 10)],
        );
        let a = ata_attributes(&d, &t);
        assert_eq!(a.len(), 3);
        assert_eq!(a[0].threshold, 10);
        let h = ata_health(&a);
        assert_eq!(h.status, Status::Good);
        assert_eq!(h.temperature_c, Some(36));
        assert_eq!(h.power_on_hours, Some(12345));
    }

    #[test]
    fn pending_sectors_warn_and_threshold_fails() {
        let (d, t) = ata(&[(5, 0x33, 100, 100, 0), (197, 0x32, 100, 100, 8)], &[(5, 10)]);
        let h = ata_health(&ata_attributes(&d, &t));
        assert_eq!(h.status, Status::Warning);
        assert!(h.reasons[0].contains("8 sectors are waiting"), "{:?}", h.reasons);
        let (d, t) = ata(&[(5, 0x33, 9, 9, 3000)], &[(5, 10)]);
        let h = ata_health(&ata_attributes(&d, &t));
        assert_eq!(h.status, Status::Bad);
        assert!(h.reasons[0].contains("Copy your data off it now"));
    }

    #[test]
    fn nvme_log_fields() {
        let mut log = vec![0u8; 512];
        log[1..3].copy_from_slice(&(273u16 + 41).to_le_bytes());
        log[3] = 100;
        log[4] = 10;
        log[5] = 3;
        log[128..144].copy_from_slice(&(4321u128).to_le_bytes());
        let h = nvme_health(&log);
        assert_eq!(
            (h.status, h.temperature_c, h.power_on_hours),
            (Status::Good, Some(41), Some(4321))
        );
        log[160..176].copy_from_slice(&(2u128).to_le_bytes());
        assert_eq!(nvme_health(&log).status, Status::Warning);
        log[0] = 0x08;
        let h = nvme_health(&log);
        assert_eq!(h.status, Status::Bad);
        assert!(h.reasons[0].contains("read-only"));
    }
}
