//! File tools (HxD Tools > File tools): split a file into numbered parts,
//! concatenate files in order, and securely wipe files (overwrite with
//! fill passes, then delete). Pure std::fs operations.

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Number of parts needed to split `len` bytes into `part_size` chunks.
pub fn split_part_count(len: u64, part_size: u64) -> usize {
    if part_size == 0 {
        return 0;
    }
    ((len + part_size - 1) / part_size) as usize
}

/// Default numbered part names: `base` + sequential number starting at 1
/// (HxD style: "split-out1", "split-out2", ...; no separator or padding).
pub fn split_part_names(base: &Path, count: usize) -> Vec<PathBuf> {
    (1..=count)
        .map(|i| {
            let mut s = base.as_os_str().to_os_string();
            s.push(i.to_string());
            PathBuf::from(s)
        })
        .collect()
}

/// Split `src` sequentially into the given part files (streaming).
/// `names` must have exactly `split_part_count(len, part_size)` entries.
pub fn split_file(src: &Path, part_size: u64, names: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if part_size == 0 {
        return Err("part size must be greater than zero".into());
    }
    let mut input = std::fs::File::open(src).map_err(|e| format!("cannot open {src:?}: {e}"))?;
    let len = input.metadata().map_err(|e| e.to_string())?.len();
    let count = split_part_count(len, part_size);
    if names.len() != count {
        return Err(format!(
            "need {count} part names for this file size, got {}",
            names.len()
        ));
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut written = Vec::new();
    for name in names {
        let mut out = std::fs::File::create(name).map_err(|e| format!("cannot create {name:?}: {e}"))?;
        let mut remaining = part_size;
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = input.read(&mut buf[..want]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            remaining -= n as u64;
        }
        written.push(name.clone());
    }
    Ok(written)
}

/// Concatenate `inputs` in order into `output`; returns total bytes written.
pub fn concatenate_files(inputs: &[PathBuf], output: &Path) -> Result<u64, String> {
    if inputs.is_empty() {
        return Err("no input files selected".into());
    }
    let mut out = std::fs::File::create(output).map_err(|e| format!("cannot create {output:?}: {e}"))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    for path in inputs {
        let mut f = std::fs::File::open(path).map_err(|e| format!("cannot open {path:?}: {e}"))?;
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            total += n as u64;
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(total)
}

/// One wipe pass: a repeating hex byte pattern, or random bytes drawn
/// uniformly from an inclusive decimal range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WipePass {
    Hex(Vec<u8>),
    Random(u8, u8),
}

/// Overwrite `path` with each pass in order (syncing after every pass),
/// then delete the file.
pub fn wipe_file(path: &Path, passes: &[WipePass]) -> Result<(), String> {
    if passes.is_empty() {
        return Err("no wipe passes configured".into());
    }
    let len = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat {path:?}: {e}"))?
        .len();
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open {path:?} for writing: {e}"))?;
    let mut rng = XorShift64::seeded();
    let mut buf = vec![0u8; 64 * 1024];
    for pass in passes {
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut remaining = len;
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            match pass {
                WipePass::Hex(pattern) => {
                    if pattern.is_empty() {
                        return Err("empty wipe pattern".into());
                    }
                    for (i, b) in buf[..want].iter_mut().enumerate() {
                        *b = pattern[i % pattern.len()];
                    }
                }
                WipePass::Random(lo, hi) => {
                    let span = (*hi as u32 - *lo as u32) + 1;
                    for b in &mut buf[..want] {
                        *b = lo + (rng.next_u64() % span as u64) as u8;
                    }
                }
            }
            file.write_all(&buf[..want]).map_err(|e| e.to_string())?;
            remaining -= want as u64;
        }
        file.sync_all().map_err(|e| e.to_string())?;
    }
    drop(file);
    std::fs::remove_file(path).map_err(|e| format!("cannot delete {path:?}: {e}"))?;
    Ok(())
}

struct XorShift64(u64);

impl XorShift64 {
    fn seeded() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        let pid = std::process::id() as u64;
        let mut s = nanos ^ (pid << 32) ^ 0x2545_F491_4F6C_DD1D;
        if s == 0 {
            s = 0x9E37_79B9_7F4A_7C15;
        }
        Self(s)
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hhd-filetools-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn split_and_concatenate_roundtrip() {
        let dir = temp_dir("split");
        let src = dir.join("src.bin");
        let data: Vec<u8> = (0..3000u32).map(|i| (i % 256) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        assert_eq!(split_part_count(3000, 1024), 3);
        let base = dir.join("part");
        let names = split_part_names(&base, 3);
        assert_eq!(names[0].file_name().unwrap(), "part1");
        assert_eq!(names[2].file_name().unwrap(), "part3");
        let written = split_file(&src, 1024, &names).unwrap();
        assert_eq!(written.len(), 3);
        assert_eq!(std::fs::metadata(&names[0]).unwrap().len(), 1024);
        assert_eq!(std::fs::metadata(&names[2]).unwrap().len(), 952);
        let out = dir.join("joined.bin");
        let total = concatenate_files(&names, &out).unwrap();
        assert_eq!(total, 3000);
        assert_eq!(std::fs::read(&out).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wipe_removes_file() {
        let dir = temp_dir("wipe");
        let f = dir.join("victim.bin");
        std::fs::write(&f, vec![0xABu8; 5000]).unwrap();
        wipe_file(&f, &[WipePass::Hex(vec![0x00]), WipePass::Random(0, 255)]).unwrap();
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
