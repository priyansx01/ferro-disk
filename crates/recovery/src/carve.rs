//! Finds files by their signatures in raw bytes (JPEG, PNG, PDF), for when
//! the file system's records are gone. A carved file is taken from its
//! header to its end marker, up to a size limit, and only if it is in one
//! piece on the disk.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Kind {
    Jpeg,
    Png,
    Pdf,
}

impl Kind {
    pub fn extension(&self) -> &'static str {
        match self {
            Kind::Jpeg => "jpg",
            Kind::Png => "png",
            Kind::Pdf => "pdf",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Carved {
    pub kind: Kind,
    pub offset: u64,
    pub len: u64,
}

fn find(h: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    h.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// Scans `data` (which starts at byte `base` of the disk). Headers are
/// looked for at every `align` bytes (files start on a cluster).
pub fn carve(data: &[u8], base: u64, align: usize, max_len: usize) -> Vec<Carved> {
    let mut out = Vec::new();
    let align = align.max(1);
    let mut i = 0;
    while i + 8 <= data.len() {
        let rest = &data[i..];
        let hit = if rest.starts_with(&[0xFF, 0xD8, 0xFF]) {
            // JPEG: up to and including the end-of-image marker.
            find(data, &[0xFF, 0xD9], i + 3).map(|e| (Kind::Jpeg, e + 2))
        } else if rest.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            // PNG: through the IEND chunk and its CRC.
            find(data, b"IEND", i + 8).map(|e| (Kind::Png, e + 8))
        } else if rest.starts_with(b"%PDF-") {
            find(data, b"%%EOF", i + 5).map(|e| (Kind::Pdf, e + 5))
        } else {
            None
        };
        match hit {
            Some((kind, end)) if end - i <= max_len => {
                out.push(Carved {
                    kind,
                    offset: base + i as u64,
                    len: (end - i) as u64,
                });
                i = end.div_ceil(align) * align;
            }
            _ => i += align,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_each_kind_on_cluster_boundaries() {
        let mut disk = vec![0u8; 64 * 1024];
        let jpeg = [&[0xFF, 0xD8, 0xFF, 0xE0][..], &[7u8; 900], &[0xFF, 0xD9]].concat();
        let png = [
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..],
            &[3u8; 300],
            b"IEND",
            &[1, 2, 3, 4],
        ]
        .concat();
        let pdf = [&b"%PDF-1.7\n"[..], &[b'x'; 2000], b"%%EOF"].concat();
        disk[4096..4096 + jpeg.len()].copy_from_slice(&jpeg);
        disk[12288..12288 + png.len()].copy_from_slice(&png);
        disk[20480..20480 + pdf.len()].copy_from_slice(&pdf);
        let c = carve(&disk, 1 << 20, 4096, 1 << 20);
        assert_eq!(
            c,
            vec![
                Carved {
                    kind: Kind::Jpeg,
                    offset: (1 << 20) + 4096,
                    len: jpeg.len() as u64
                },
                Carved {
                    kind: Kind::Png,
                    offset: (1 << 20) + 12288,
                    len: png.len() as u64
                },
                Carved {
                    kind: Kind::Pdf,
                    offset: (1 << 20) + 20480,
                    len: pdf.len() as u64
                },
            ]
        );
        // A header with no end within the limit is skipped.
        assert!(carve(&disk, 0, 4096, 100).is_empty());
    }
}
