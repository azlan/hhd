//! Headless front-end to `hhd-core` (proves the backend/GUI separation).
//!
//! Usage:
//!   hhd-cli info <file>                      data inspector rows at offset 0
//!   hhd-cli checksum <file> [algo]           all digests, or one named algo
//!   hhd-cli find <file> <hex-pattern>        offsets of all matches
//!   hhd-cli stats <file>                     byte histogram summary + entropy
//!   hhd-cli dump <file> [bytes-per-row]      hex dump to stdout

use hhd_core::checksum::{byte_frequencies, compute, compute_all, entropy, ChecksumAlgo};
use hhd_core::document::HexDocument;
use hhd_core::inspector::{inspect, Endian};
use hhd_core::search::{find_all_from, format_hex_dump, parse_hex_pattern};

fn algo_by_name(name: &str) -> Option<ChecksumAlgo> {
    let n = name.to_ascii_lowercase().replace('-', "").replace('_', "");
    Some(match n.as_str() {
        "checksum8" => ChecksumAlgo::Checksum8,
        "checksum16" => ChecksumAlgo::Checksum16,
        "checksum32" => ChecksumAlgo::Checksum32,
        "checksum64" => ChecksumAlgo::Checksum64,
        "crc16" => ChecksumAlgo::Crc16,
        "crc16ccittfalse" => ChecksumAlgo::Crc16CcittFalse,
        "crc32" => ChecksumAlgo::Crc32,
        "crc32c" => ChecksumAlgo::Crc32c,
        "md2" => ChecksumAlgo::Md2,
        "md4" => ChecksumAlgo::Md4,
        "md5" => ChecksumAlgo::Md5,
        "sha1" => ChecksumAlgo::Sha1,
        "sha256" => ChecksumAlgo::Sha256,
        "sha384" => ChecksumAlgo::Sha384,
        "sha512" => ChecksumAlgo::Sha512,
        _ => return None,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("");
    let usage: fn() -> ! = || {
        eprintln!("usage: hhd-cli <info|checksum|find|stats|dump> <file> [args...]");
        std::process::exit(2);
    };
    let path = match args.get(2) {
        Some(p) => p.clone(),
        None => usage(),
    };
    let doc = match HexDocument::open_path(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot open {path}: {e}");
            std::process::exit(1);
        }
    };
    match cmd {
        "info" => {
            println!("{} ({} bytes)", path, doc.len());
            for row in inspect(&doc, 0, Endian::Little, false) {
                println!("{:<24} {}", row.label, row.display);
            }
        }
        "checksum" => {
            let len = doc.len();
            match args.get(3).and_then(|a| algo_by_name(a)) {
                Some(algo) => println!("{}", compute(&doc, 0, len, algo).unwrap()),
                None => {
                    if args.len() > 3 {
                        eprintln!("unknown algorithm: {}", args[3]);
                        std::process::exit(2);
                    }
                    for (label, value) in compute_all(&doc, 0, len).unwrap() {
                        println!("{label:<22} {value}");
                    }
                }
            }
        }
        "find" => {
            let pat_src = args.get(3).cloned().unwrap_or_else(|| usage());
            let pat = parse_hex_pattern(&pat_src).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            });
            for off in find_all_from(&doc, &pat, 0, false, None).unwrap() {
                println!("{off:#010X}");
            }
        }
        "stats" => {
            let f = byte_frequencies(&doc, 0, doc.len()).unwrap();
            for (b, c) in f.iter().enumerate() {
                if *c > 0 {
                    println!("{:02X} '{}' {}", b, hhd_core::encoding::display_char(b as u8, hhd_core::encoding::TextCharset::WindowsAnsi), c);
                }
            }
            println!("entropy: {:.4} bits/byte ({} bytes)", entropy(&f), doc.len());
        }
        "dump" => {
            let bpr: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(16);
            let take = 4096u64.min(doc.len());
            let data = doc.read_range(0, take).unwrap();
            print!("{}", format_hex_dump(&data, 0, bpr));
        }
        _ => usage(),
    }
}
