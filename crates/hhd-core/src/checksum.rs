//! Checksums and digests over a document range (HxD's Analysis menu):
//! Checksum-8/16/32/64, custom-width checksum, CRC-16, CRC-16/CCITT-FALSE,
//! CRC-32, CRC-32C, custom CRC (8/16/24/32-bit Rocksoft model), SHA-1/256/
//! 384/512, MD-2/MD-4 (own implementations per RFC 1319/1320), MD5.
//! Streaming, chunked reads.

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
    Md2,
    Md4,
    /// HxD "custom checksum": sum of fixed-width addends, wrapped to
    /// `result_bits`.
    Custom {
        result_bits: u32,
        addend_bits: u32,
        big_endian: bool,
    },
    /// HxD "custom CRC": generic Rocksoft-model CRC. `poly` is the
    /// normal (non-reflected) truncated polynomial, `width` in
    /// {8, 16, 24, 32}; values are masked to `width` bits.
    CustomCrc {
        width: u32,
        poly: u32,
        init: u32,
        refin: bool,
        refout: bool,
        xorout: u32,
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
            ChecksumAlgo::Md5 => "MD-5".into(),
            ChecksumAlgo::Sha1 => "SHA-1".into(),
            ChecksumAlgo::Sha256 => "SHA-256".into(),
            ChecksumAlgo::Sha384 => "SHA-384".into(),
            ChecksumAlgo::Sha512 => "SHA-512".into(),
            ChecksumAlgo::Md2 => "MD-2".into(),
            ChecksumAlgo::Md4 => "MD-4".into(),
            ChecksumAlgo::Custom { .. } => "Custom checksum".into(),
            ChecksumAlgo::CustomCrc { width, .. } => format!("Custom CRC ({width}-bit)"),
        }
    }

    /// HxD's "Usage" column text in the checksums pane (empty for most
    /// algorithms; live-probed from HxD).
    pub fn usage(&self) -> &'static str {
        match self {
            ChecksumAlgo::Crc32 => "Ethernet and PKZIP",
            ChecksumAlgo::Crc32c => "VHDX hard disk images",
            _ => "",
        }
    }

    /// Fixed (non-custom) algorithms in HxD Generate-dialog order:
    /// with the two custom slots inserted this makes `dialog_list`.
    pub const ALL: [ChecksumAlgo; 15] = [
        ChecksumAlgo::Checksum8,
        ChecksumAlgo::Checksum16,
        ChecksumAlgo::Checksum32,
        ChecksumAlgo::Checksum64,
        ChecksumAlgo::Crc16,
        ChecksumAlgo::Crc16CcittFalse,
        ChecksumAlgo::Crc32,
        ChecksumAlgo::Crc32c,
        ChecksumAlgo::Sha1,
        ChecksumAlgo::Sha256,
        ChecksumAlgo::Sha384,
        ChecksumAlgo::Sha512,
        ChecksumAlgo::Md2,
        ChecksumAlgo::Md4,
        ChecksumAlgo::Md5,
    ];

    /// The 17 entries of HxD's "Generate checksums" dialog, in order:
    /// the fixed algorithms with "Custom checksum" after Checksum-64
    /// and "Custom CRC (N-bit)" after CRC-32C.
    pub fn dialog_list(custom_checksum: ChecksumAlgo, custom_crc: ChecksumAlgo) -> Vec<ChecksumAlgo> {
        let mut out = Vec::with_capacity(17);
        for a in Self::ALL {
            out.push(a);
            match a {
                ChecksumAlgo::Checksum64 => out.push(custom_checksum),
                ChecksumAlgo::Crc32c => out.push(custom_crc),
                _ => {}
            }
        }
        out
    }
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

// -- MD-2 (RFC 1319) ---------------------------------------------------------

/// MD2 permutation (digits of pi), RFC 1319 appendix.
const MD2_S: [u8; 256] = [
    41, 46, 67, 201, 162, 216, 124, 1, 61, 54, 84, 161, 236, 240, 6, 19, 98, 167, 5, 243, 192, 199, 115, 140, 152, 147, 43, 217, 188, 76, 130, 202, 30, 155, 87, 60, 253, 212, 224, 22, 103, 66, 111, 24, 138, 23, 229, 18, 190, 78, 196, 214, 218, 158, 222, 73, 160, 251, 245, 142, 187, 47, 238, 122, 169, 104, 121, 145, 21, 178, 7, 63, 148, 194, 16, 137, 11, 34, 95, 33, 128, 127, 93, 154, 90, 144, 50, 39, 53, 62, 204, 231, 191, 247, 151, 3, 255, 25, 48, 179, 72, 165, 181, 209, 215, 94, 146, 42, 172, 86, 170, 198, 79, 184, 56, 210, 150, 164, 125, 182, 118, 252, 107, 226, 156, 116, 4, 241, 69, 157, 112, 89, 100, 113, 135, 32, 134, 91, 207, 101, 230, 45, 168, 2, 27, 96, 37, 173, 174, 176, 185, 246, 28, 70, 97, 105, 52, 64, 126, 15, 85, 71, 163, 35, 221, 81, 175, 58, 195, 92, 249, 206, 186, 197, 234, 38, 44, 83, 13, 110, 133, 40, 132, 9, 211, 223, 205, 244, 65, 129, 77, 82, 106, 220, 55, 200, 108, 193, 171, 250, 36, 225, 123, 8, 12, 189, 177, 74, 120, 136, 149, 139, 227, 99, 232, 109, 233, 203, 213, 254, 59, 0, 29, 57, 242, 239, 183, 14, 102, 88, 208, 228, 166, 119, 114, 248, 235, 117, 75, 10, 49, 68, 80, 180, 143, 237, 31, 26, 219, 153, 141, 51, 159, 17, 131, 20,
];

struct Md2 {
    state: [u8; 16],
    checksum: [u8; 16],
    buf: [u8; 16],
    buflen: usize,
}

impl Md2 {
    fn new() -> Self {
        Self { state: [0; 16], checksum: [0; 16], buf: [0; 16], buflen: 0 }
    }
    fn transform(&mut self, block: &[u8; 16]) {
        let mut x = [0u8; 48];
        x[..16].copy_from_slice(&self.state);
        x[16..32].copy_from_slice(block);
        for i in 0..16 {
            x[32 + i] = self.state[i] ^ block[i];
        }
        let mut t: u8 = 0;
        for round in 0..18u8 {
            for v in &mut x {
                t = *v ^ MD2_S[t as usize];
                *v = t;
            }
            t = t.wrapping_add(round);
        }
        self.state.copy_from_slice(&x[..16]);
        let mut t = *self.checksum.last().unwrap();
        for i in 0..16 {
            t = self.checksum[i] ^ MD2_S[(block[i] ^ t) as usize];
            self.checksum[i] = t;
        }
    }
    fn update(&mut self, mut data: &[u8]) {
        if self.buflen > 0 {
            let take = (16 - self.buflen).min(data.len());
            self.buf[self.buflen..self.buflen + take].copy_from_slice(&data[..take]);
            self.buflen += take;
            data = &data[take..];
            if self.buflen == 16 {
                let block = self.buf;
                self.transform(&block);
                self.buflen = 0;
            }
        }
        while data.len() >= 16 {
            let mut block = [0u8; 16];
            block.copy_from_slice(&data[..16]);
            self.transform(&block);
            data = &data[16..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buflen = data.len();
        }
    }
    fn finalize(mut self) -> [u8; 16] {
        // Pad with `pad` bytes of value `pad` to a multiple of 16, then
        // feed the checksum block through the same update path.
        let pad = 16 - self.buflen;
        let padding = [pad as u8; 16];
        self.update(&padding[..pad]);
        let checksum = self.checksum;
        self.update(&checksum);
        self.state
    }
}

// -- MD-4 (RFC 1320) ---------------------------------------------------------

struct Md4 {
    state: [u32; 4],
    bitlen: u64,
    buf: [u8; 64],
    buflen: usize,
}

impl Md4 {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476],
            bitlen: 0,
            buf: [0; 64],
            buflen: 0,
        }
    }
    fn block(state: &mut [u32; 4], block: &[u8]) {
        let mut x = [0u32; 16];
        for i in 0..16 {
            x[i] = u32::from_le_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
        macro_rules! op {
            ($f:expr, $a:ident, $b:ident, $c:ident, $d:ident, $k:expr, $s:expr) => {{
                $a = ($a.wrapping_add($f($b, $c, $d)).wrapping_add(x[$k])).rotate_left($s);
            }};
            ($f:expr, $a:ident, $b:ident, $c:ident, $d:ident, $k:expr, $s:expr, + $round_const:expr) => {{
                $a = ($a.wrapping_add($f($b, $c, $d)).wrapping_add(x[$k]).wrapping_add($round_const)).rotate_left($s);
            }};
        }
        let f = |x: u32, y: u32, z: u32| (x & y) | (!x & z);
        let g = |x: u32, y: u32, z: u32| (x & y) | (x & z) | (y & z);
        let h = |x: u32, y: u32, z: u32| x ^ y ^ z;
        // Round 1: shifts 3,7,11,19; words 0..15 in order.
        op!(f, a, b, c, d, 0, 3); op!(f, d, a, b, c, 1, 7); op!(f, c, d, a, b, 2, 11); op!(f, b, c, d, a, 3, 19);
        op!(f, a, b, c, d, 4, 3); op!(f, d, a, b, c, 5, 7); op!(f, c, d, a, b, 6, 11); op!(f, b, c, d, a, 7, 19);
        op!(f, a, b, c, d, 8, 3); op!(f, d, a, b, c, 9, 7); op!(f, c, d, a, b, 10, 11); op!(f, b, c, d, a, 11, 19);
        op!(f, a, b, c, d, 12, 3); op!(f, d, a, b, c, 13, 7); op!(f, c, d, a, b, 14, 11); op!(f, b, c, d, a, 15, 19);
        // Round 2: shifts 3,5,9,13; word order 0,4,8,12, 1,5,9,13, ...
        // Target register cycles a,d,c,b by sequence position.
        for (i, &(k, s)) in [(0, 3), (4, 5), (8, 9), (12, 13), (1, 3), (5, 5), (9, 9), (13, 13), (2, 3), (6, 5), (10, 9), (14, 13), (3, 3), (7, 5), (11, 9), (15, 13)].iter().enumerate() {
            match i % 4 {
                0 => op!(g, a, b, c, d, k, s, + 0x5A82_7999u32),
                1 => op!(g, d, a, b, c, k, s, + 0x5A82_7999u32),
                2 => op!(g, c, d, a, b, k, s, + 0x5A82_7999u32),
                _ => op!(g, b, c, d, a, k, s, + 0x5A82_7999u32),
            }
        }
        // Round 3: shifts 3,9,11,15; word order per RFC 1320 table.
        for (i, &(k, s)) in [(0, 3), (8, 9), (4, 11), (12, 15), (2, 3), (10, 9), (6, 11), (14, 15), (1, 3), (9, 9), (5, 11), (13, 15), (3, 3), (11, 9), (7, 11), (15, 15)].iter().enumerate() {
            match i % 4 {
                0 => op!(h, a, b, c, d, k, s, + 0x6ED9_EBA1u32),
                1 => op!(h, d, a, b, c, k, s, + 0x6ED9_EBA1u32),
                2 => op!(h, c, d, a, b, k, s, + 0x6ED9_EBA1u32),
                _ => op!(h, b, c, d, a, k, s, + 0x6ED9_EBA1u32),
            }
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }
    fn update(&mut self, mut data: &[u8]) {
        self.bitlen = self.bitlen.wrapping_add((data.len() as u64) << 3);
        if self.buflen > 0 {
            let take = (64 - self.buflen).min(data.len());
            self.buf[self.buflen..self.buflen + take].copy_from_slice(&data[..take]);
            self.buflen += take;
            data = &data[take..];
            if self.buflen == 64 {
                let block = self.buf;
                Self::block(&mut self.state, &block);
                self.buflen = 0;
            }
        }
        while data.len() >= 64 {
            Self::block(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buflen = data.len();
        }
    }
    fn finalize(mut self) -> [u8; 16] {
        let bitlen = self.bitlen.to_le_bytes();
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let padlen = if self.buflen < 56 { 56 - self.buflen } else { 120 - self.buflen };
        // update() would advance bitlen again; feed padding without
        // counting by going through the raw buffer path instead:
        let saved = self.bitlen;
        self.update(&pad[..padlen]);
        self.bitlen = saved;
        self.update(&bitlen);
        let mut out = [0u8; 16];
        for (i, w) in self.state.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

// -- generic CRC (HxD Custom CRC, Rocksoft model) ----------------------------

fn reflect_bits(mut v: u32, width: u32) -> u32 {
    let mut out = 0u32;
    for _ in 0..width {
        out = (out << 1) | (v & 1);
        v >>= 1;
    }
    out
}

fn crc_generic(
    doc: &HexDocument,
    start: Offset,
    len: u64,
    width: u32,
    poly: u32,
    init: u32,
    refin: bool,
    refout: bool,
    xorout: u32,
) -> DocResult<String> {
    let width = width.clamp(8, 32);
    let mask: u32 = if width >= 32 { u32::MAX } else { (1u32 << width) - 1 };
    let poly = poly & mask;
    // Table for the chosen direction.
    let mut table = [0u32; 256];
    if refin {
        let rpoly = reflect_bits(poly, width);
        for (i, entry) in table.iter_mut().enumerate() {
            let mut crc = i as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ rpoly } else { crc >> 1 };
            }
            *entry = crc & mask;
        }
    } else {
        let top = 1u32 << (width - 1);
        for (i, entry) in table.iter_mut().enumerate() {
            let mut crc = (i as u32) << (width - 8);
            for _ in 0..8 {
                crc = if crc & top != 0 { ((crc << 1) ^ poly) & mask } else { (crc << 1) & mask };
            }
            *entry = crc & mask;
        }
    }
    let mut crc = init & mask;
    for_each_chunk(doc, start, len, |data| {
        if refin {
            for &b in data {
                crc = (crc >> 8) ^ table[((crc ^ b as u32) & 0xFF) as usize];
            }
        } else {
            for &b in data {
                let idx = (((crc >> (width - 8)) ^ b as u32) & 0xFF) as usize;
                crc = ((crc << 8) & mask) ^ table[idx];
            }
        }
    })?;
    if refin != refout {
        crc = reflect_bits(crc, width);
    }
    let digits = ((width + 3) / 4) as usize;
    Ok(format!("{:0width$X}", (crc ^ xorout) & mask, width = digits))
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
        ChecksumAlgo::Md2 => {
            let mut h = Md2::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            hex_lower(&h.finalize())
        }
        ChecksumAlgo::Md4 => {
            let mut h = Md4::new();
            for_each_chunk(doc, start, len, |d| h.update(d))?;
            hex_lower(&h.finalize())
        }
        ChecksumAlgo::CustomCrc { width, poly, init, refin, refout, xorout } => {
            crc_generic(doc, start, len, width, poly, init, refin, refout, xorout)?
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
    fn md2_rfc1319_vectors() {
        let cases: &[(&[u8], &str)] = &[
            (b"", "8350e5a3e24c153df2275c9f80692773"),
            (b"a", "32ec01ec4a6dac72c0ab96fb34c0b5d1"),
            (b"abc", "da853b0d3f88d99b30283a69e6ded6bb"),
            (b"message digest", "ab4f496bfb2a530b219ff33031fe06b0"),
            (b"abcdefghijklmnopqrstuvwxyz", "4e8ddff3650292ab5a4108c3aa47940b"),
            (
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "da33def2a42df13975352846c30338cd",
            ),
            (
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "d5976f79d83d3a0dc9806c3c66f3efd8",
            ),
        ];
        for &(data, want) in cases {
            let doc = d(data);
            assert_eq!(compute(&doc, 0, data.len() as u64, ChecksumAlgo::Md2).unwrap(), want);
        }
        // HxD-generated value for bytes 0x00..=0xFF (live probe).
        let range: Vec<u8> = (0..=255).collect();
        let doc = d(&range);
        assert_eq!(
            compute(&doc, 0, 256, ChecksumAlgo::Md2).unwrap(),
            "9415bb1a3efd63923944e97c7acc7df2"
        );
    }
    #[test]
    fn md4_rfc1320_vectors() {
        let cases: &[(&[u8], &str)] = &[
            (b"", "31d6cfe0d16ae931b73c59d7e0c089c0"),
            (b"a", "bde52cb31de33e46245e05fbdbd6fb24"),
            (b"abc", "a448017aaf21d8525fc10ae87aa6729d"),
            (b"message digest", "d9130a8164549fe818874806e1c7014b"),
            (b"abcdefghijklmnopqrstuvwxyz", "d79e1c308aa5bbcdeea8ed63df412da9"),
            (
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "043f8582f241db351ce627e153e7f0e4",
            ),
            (
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "e33b4ddc9c38f2199c3e7b164fcc0536",
            ),
        ];
        for &(data, want) in cases {
            let doc = d(data);
            assert_eq!(compute(&doc, 0, data.len() as u64, ChecksumAlgo::Md4).unwrap(), want);
        }
        let range: Vec<u8> = (0..=255).collect();
        let doc = d(&range);
        assert_eq!(
            compute(&doc, 0, 256, ChecksumAlgo::Md4).unwrap(),
            "298a05bc506e1ecd5a47fd41f874f1d2"
        );
    }
    #[test]
    fn custom_crc_catalogue() {
        // RevEng catalogue check values for "123456789".
        let doc = d(b"123456789");
        let cc = |width, poly, init, refin, refout, xorout| {
            compute(&doc, 0, 9, ChecksumAlgo::CustomCrc { width, poly, init, refin, refout, xorout }).unwrap()
        };
        // CRC-32/ISO-HDLC
        assert_eq!(cc(32, 0x04C11DB7, 0xFFFF_FFFF, true, true, 0xFFFF_FFFF), "CBF43926");
        // CRC-32/BZIP2
        assert_eq!(cc(32, 0x04C11DB7, 0xFFFF_FFFF, false, false, 0xFFFF_FFFF), "FC891918");
        // CRC-32C
        assert_eq!(cc(32, 0x1EDC6F41, 0xFFFF_FFFF, true, true, 0xFFFF_FFFF), "E3069283");
        // CRC-16/XMODEM and CRC-16/ARC
        assert_eq!(cc(16, 0x1021, 0, false, false, 0), "31C3");
        assert_eq!(cc(16, 0x8005, 0, true, true, 0), "BB3D");
        // CRC-24/OPENPGP
        assert_eq!(cc(24, 0x864CFB, 0xB704CE, false, false, 0), "21CF02");
        // CRC-8
        assert_eq!(cc(8, 0x07, 0, false, false, 0), "F4");
        // HxD Custom CRC with zero polynomial degenerates to zero.
        assert_eq!(cc(16, 0, 0, false, false, 0), "0000");
    }
    #[test]
    fn hxd_harvest_range256() {
        // Values probed live from HxD Generate-checksums on 0x00..=0xFF.
        let range: Vec<u8> = (0..=255).collect();
        let doc = d(&range);
        assert_eq!(compute(&doc, 0, 256, ChecksumAlgo::Crc16).unwrap(), "BAD3");
        assert_eq!(compute(&doc, 0, 256, ChecksumAlgo::Crc16CcittFalse).unwrap(), "3FBD");
        assert_eq!(compute(&doc, 0, 256, ChecksumAlgo::Crc32c).unwrap(), "9C44184B");
        // HxD Custom CRC (32-bit, poly 04C11DB7, init/xorout FFFFFFFF,
        // reflected in/out) must reproduce CRC-32.
        let custom = ChecksumAlgo::CustomCrc {
            width: 32,
            poly: 0x04C11DB7,
            init: 0xFFFF_FFFF,
            refin: true,
            refout: true,
            xorout: 0xFFFF_FFFF,
        };
        assert_eq!(compute(&doc, 0, 256, custom).unwrap(), "29058C73");
    }
    #[test]
    fn dialog_list_order_and_usage() {
        let list = ChecksumAlgo::dialog_list(
            ChecksumAlgo::Custom { result_bits: 32, addend_bits: 16, big_endian: false },
            ChecksumAlgo::CustomCrc { width: 16, poly: 0, init: 0, refin: false, refout: false, xorout: 0 },
        );
        assert_eq!(list.len(), 17);
        let labels: Vec<String> = list.iter().map(|a| a.label()).collect();
        assert_eq!(labels[0], "Checksum-8");
        assert_eq!(labels[3], "Checksum-64");
        assert_eq!(labels[4], "Custom checksum");
        assert_eq!(labels[5], "CRC-16");
        assert_eq!(labels[8], "CRC-32C");
        assert_eq!(labels[9], "Custom CRC (16-bit)");
        assert_eq!(labels[10], "SHA-1");
        assert_eq!(labels[16], "MD-5");
        assert_eq!(ChecksumAlgo::Crc32.usage(), "Ethernet and PKZIP");
        assert_eq!(ChecksumAlgo::Crc32c.usage(), "VHDX hard disk images");
        assert_eq!(ChecksumAlgo::Md5.usage(), "");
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
