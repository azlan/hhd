//! Checksums and digests over a document range (HxD's Analysis menu):
//! Checksum-8/16/32/64, custom-width checksum, CRC-16, CRC-16/CCITT-FALSE,
//! CRC-32, CRC-32C, MD5, SHA-1/256/384/512. Streaming, chunked reads.

use crate::document::{DocResult, HexDocument, Offset};
use digest::Digest as _;

const CHUNK: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksumAlgo {
    Checksum8,
    Checksum16,
    Checksum32,
    Checksum64,
    Crc16,
    Crc16CcittFalse,
    Crc32,
    Crc32c,
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    /// HxD "custom checksum": sum of fixed-width addends, wrapped to
    /// `result_bits`.
    Custom {
        result_bits: u32,
        addend_bits: u32,
        big_endian: bool,
    },
}

impl ChecksumAlgo {
    pub fn label(&self) -> String {
        match self {
            ChecksumAlgo::Checksum8 => "Checksum-8".into(),
            ChecksumAlgo::Checksum16 => "Checksum-16".into(),
            ChecksumAlgo::Checksum32 => "Checksum-32".into(),
            ChecksumAlgo::Checksum64 => "Checksum-64".into(),
            ChecksumAlgo::Crc16 => "CRC-16".into(),
            ChecksumAlgo::Crc16CcittFalse => "CRC-16/CCITT-FALSE".into(),
            ChecksumAlgo::Crc32 => "CRC-32".into(),
            ChecksumAlgo::Crc32c => "CRC-32C".into(),
            ChecksumAlgo::Md5 => "MD5".into(),
            ChecksumAlgo::Sha1 => "SHA-1".into(),
            ChecksumAlgo::Sha256 => "SHA-256".into(),
            ChecksumAlgo::Sha384 => "SHA-384".into(),
            ChecksumAlgo::Sha512 => "SHA-512".into(),
            ChecksumAlgo::Custom {
                result_bits,
                addend_bits,
                big_endian,
            } => format!(
                "Custom checksum ({result_bits}-bit, {addend_bits}-bit addends, {})",
                if *big_endian { "big-endian" } else { "little-endian" }
            ),
        }
    }

    pub const ALL: [ChecksumAlgo; 13] = [
        ChecksumAlgo::Checksum8,
        ChecksumAlgo::Checksum16,
        ChecksumAlgo::Checksum32,
        ChecksumAlgo::Checksum64,
        ChecksumAlgo::Crc16,
        ChecksumAlgo::Crc16CcittFalse,
        ChecksumAlgo::Crc32,
        ChecksumAlgo::Crc32c,
        ChecksumAlgo::Md5,
        ChecksumAlgo::Sha1,
        ChecksumAlgo::Sha256,
        ChecksumAlgo::Sha384,
        ChecksumAlgo::Sha512,
    ];
}

fn for_each_chunk(
    doc: &HexDocument,
    start: Offset,
    len: u64,
    mut f: impl FnMut(&[u8]),
) -> DocResult<()> {
    let mut pos = start;
    let end = start.saturating_add(len).min(doc.len());
    while pos < end {
        let want = CHUNK.min(end - pos);
        let data = doc.read_range(pos, want)?;
        if data.is_empty() {
            break;
        }
        f(&data);
        pos += data.len() as u64;
    }
    Ok(())
}

fn crc32_table(poly: u32) -> &'static [u32; 256] {
    use std::sync::OnceLock;
    fn build(poly: u32) -> [u32; 256] {
        let mut table = [0u32; 256];
        for i in 0..256u32 {
            let mut c = i;
            for _ in 0..8 {
                c = if c & 1 != 0 { poly ^ (c >> 1) } else { c >> 1 };
            }
            table[i as usize] = c;
        }
        table
    }
    static IEEE: OnceLock<[u32; 256]> = OnceLock::new();
    static CASTAGNOLI: OnceLock<[u32; 256]> = OnceLock::new();
    if poly == 0x82F6_3B78 {
        CASTAGNOLI.get_or_init(|| build(poly))
    } else {
        IEEE.get_or_init(|| build(poly))
    }
}

fn crc32_update(mut crc: u32, data: &[u8], poly: u32) -> u32 {
    let table = crc32_table(poly);
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

struct Crc16Params {
    poly: u16, // normal (non-reflected) polynomial
    init: u16,
    refin: bool,
    xorout: u16,
}

fn crc16_update(state: u16, data: &[u8], p: &Crc16Params) -> u16 {
    let mut crc = state;
    if p.refin {
        // reflected polynomial
        let mut rpoly = 0u16;
        for i in 0..16 {
            if p.poly & (1 << i) != 0 {
                rpoly |= 1 << (15 - i);
            }
        }
        for &b in data {
            crc ^= b as u16;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { rpoly ^ (crc >> 1) } else { crc >> 1 };
            }
        }
    } else {
        for &b in data {
            crc ^= (b as u16) << 8;
            for _ in 0..8 {
                crc = if crc & 0x8000 != 0 { (crc << 1) ^ p.poly } else { crc << 1 };
            }
        }
    }
    crc
}

/// doc range ->list of (label, hex string, ...) compute one algorithm.
pub fn compute(doc: &HexDocument, start: Offset, len: u64, algo: ChecksumAlgo) -> DocResult<String> {
    Ok(match algo {
        ChecksumAlgo::Md5 => {
            let mut h = md5::Md5::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            format!("{:x}", h.finalize())
        }
        ChecksumAlgo::Sha1 => {
            let mut h = sha1::Sha1::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            format!("{:x}", h.finalize())
        }
        ChecksumAlgo::Sha256 => {
            let mut h = sha2::Sha256::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            format!("{:x}", h.finalize())
        }
        ChecksumAlgo::Sha384 => {
            let mut h = sha2::Sha384::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            format!("{:x}", h.finalize())
        }
        ChecksumAlgo::Sha512 => {
            let mut h = sha2::Sha512::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            format!("{:x}", h.finalize())
        }
        ChecksumAlgo::Checksum8
        | ChecksumAlgo::Checksum16
        | ChecksumAlgo::Checksum32
        | ChecksumAlgo::Checksum64 => {
            let bits = match algo {
                ChecksumAlgo::Checksum8 => 8,
                ChecksumAlgo::Checksum16 => 16,
                ChecksumAlgo::Checksum32 => 32,
                _ => 64,
            };
            let mask: u64 = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
            let mut sum: u64 = 0;
            for_each_chunk(doc, start, len, |d| {
                for &b in d {
                    sum = sum.wrapping_add(b as u64) & mask;
                }
            })?;
            format!("{:0width$X}", sum, width = (bits / 4) as usize)
        }
        ChecksumAlgo::Crc32 => {
            let mut crc = 0xFFFF_FFFFu32;
            for_each_chunk(doc, start, len, |d| crc = crc32_update(crc, d, 0xEDB8_8320))?;
            format!("{:08X}", crc ^ 0xFFFF_FFFF)
        }
        ChecksumAlgo::Crc32c => {
            let mut crc = 0xFFFF_FFFFu32;
            for_each_chunk(doc, start, len, |d| crc = crc32_update(crc, d, 0x82F6_3B78))?;
            format!("{:08X}", crc ^ 0xFFFF_FFFF)
        }
        ChecksumAlgo::Crc16 | ChecksumAlgo::Crc16CcittFalse => {
            let p = if matches!(algo, ChecksumAlgo::Crc16) {
                // CRC-16/ARC (IBM): poly 0x8005, init 0, reflected, xorout 0
                Crc16Params {
                    poly: 0x8005,
                    init: 0,
                    refin: true,
                    xorout: 0,
                }
            } else {
                // CCITT-FALSE: poly 0x1021, init 0xFFFF, no reflection
                Crc16Params {
                    poly: 0x1021,
                    init: 0xFFFF,
                    refin: false,
                    xorout: 0,
                }
            };
            let mut crc = p.init;
            for_each_chunk(doc, start, len, |d| crc = crc16_update(crc, d, &p))?;
            format!("{:04X}", crc ^ p.xorout)
        }
        ChecksumAlgo::Custom {
            result_bits,
            addend_bits,
            big_endian,
        } => {
            let step = (addend_bits / 8).max(1) as usize;
            let mask: u128 = if result_bits >= 128 {
                u128::MAX
            } else {
                (1u128 << result_bits) - 1
            };
            let mut sum: u128 = 0;
            let mut carry: Vec<u8> = Vec::new();
            for_each_chunk(doc, start, len, |d| {
                let mut buf = std::mem::take(&mut carry);
                buf.extend_from_slice(d);
                let full = buf.len() - (buf.len() % step);
                for word in buf[..full].chunks_exact(step) {
                    let mut v: u128 = 0;
                    if big_endian {
                        for &b in word {
                            v = (v << 8) | b as u128;
                        }
                    } else {
                        for (i, &b) in word.iter().enumerate() {
                            v |= (b as u128) << (8 * i);
                        }
                    }
                    sum = (sum + v) & mask;
                }
                carry = buf[full..].to_vec();
            })?;
            let digits = ((result_bits + 3) / 4) as usize;
            format!("{:0width$X}", sum, width = digits)
        }
    })
}

/// Compute every standard algorithm (the Analysis > Checksums list).
pub fn compute_all(doc: &HexDocument, start: Offset, len: u64) -> DocResult<Vec<(String, String)>> {
    let mut out = Vec::new();
    for a in ChecksumAlgo::ALL {
        out.push((a.label(), compute(doc, start, len, a)?));
    }
    Ok(out)
}

/// Byte-frequency histogram over a range (HxD Statistics view data).
pub fn byte_frequencies(doc: &HexDocument, start: Offset, len: u64) -> DocResult<[u64; 256]> {
    let mut freq = [0u64; 256];
    for_each_chunk(doc, start, len, |d| {
        for &b in d {
            freq[b as usize] += 1;
        }
    })?;
    Ok(freq)
}

/// Shannon entropy (bits/byte, 0..=8) of a histogram.
pub fn entropy(freq: &[u64; 256]) -> f64 {
    let total: f64 = freq.iter().sum::<u64>() as f64;
    if total == 0.0 {
        return 0.0;
    }
    freq.iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / total;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(data: &[u8]) -> HexDocument {
        HexDocument::from_memory(data.to_vec())
    }
    #[test]
    fn known_vectors() {
        // CRC catalogue check values for ASCII "123456789"
        let doc = d(b"123456789");
        assert_eq!(compute(&doc, 0, 9, ChecksumAlgo::Crc32).unwrap(), "CBF43926");
        assert_eq!(compute(&doc, 0, 9, ChecksumAlgo::Crc32c).unwrap(), "E3069283");
        assert_eq!(
            compute(&doc, 0, 9, ChecksumAlgo::Crc16CcittFalse).unwrap(),
            "29B1"
        );
        assert_eq!(compute(&doc, 0, 9, ChecksumAlgo::Crc16).unwrap(), "BB3D");
        assert_eq!(
            compute(&doc, 0, 9, ChecksumAlgo::Md5).unwrap(),
            "25f9e794323b453885f5181f1b624d0b"
        );
        assert_eq!(
            compute(&doc, 0, 9, ChecksumAlgo::Sha256).unwrap(),
            "15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225"
        );
        // checksum-8: sum of ASCII codes '1'..='9' = 477, mod 256 = 0xDD
        assert_eq!(compute(&doc, 0, 9, ChecksumAlgo::Checksum8).unwrap(), "DD");
        // empty input digests still work
        let empty = d(b"");
        assert_eq!(
            compute(&empty, 0, 0, ChecksumAlgo::Sha1).unwrap(),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
    }
    #[test]
    fn custom_checksum_words() {
        // bytes 01 00 02 00 as LE u16 addends: 1 + 2 = 3
        let doc = d(&[1, 0, 2, 0]);
        let v = compute(
            &doc,
            0,
            4,
            ChecksumAlgo::Custom {
                result_bits: 16,
                addend_bits: 16,
                big_endian: false,
            },
        )
        .unwrap();
        assert_eq!(v, "0003");
    }
    #[test]
    fn frequencies_and_entropy() {
        let doc = d(&[0u8, 0, 0, 255]);
        let f = byte_frequencies(&doc, 0, 4).unwrap();
        assert_eq!(f[0], 3);
        assert_eq!(f[255], 1);
        assert!((entropy(&f) - 0.811278).abs() < 1e-5);
    }
}
