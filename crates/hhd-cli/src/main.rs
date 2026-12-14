//! Headless front-end to `hhd-core` (proves the backend/GUI separation).
//!
//! Usage:
//!   hhd-cli info <file>                      data inspector rows at offset 0
//!   hhd-cli checksum <file> [algo]           all digests, or one named algo
//!   hhd-cli find <file> <hex-pattern>        offsets of all matches
//!   hhd-cli stats <file>                     byte histogram summary + entropy
//!   hhd-cli dump <file> [bytes-per-row]      hex dump to stdout
//!   hhd-cli template <file> <template-file>  decode a binary with a template (.ksy, .hexpat or DSL); add --json for machine-readable output

use hhd_core::checksum::{byte_frequencies, compute, compute_all, entropy, ChecksumAlgo};
use hhd_core::document::HexDocument;
use hhd_core::hexpat::parse_hexpat_from_file;
use hhd_core::inspector::{inspect, Endian};
use hhd_core::ksy::parse_ksy_from_file;
use hhd_core::search::{find_all_from, format_hex_dump, parse_hex_pattern};
use hhd_core::template::{parse_template, FieldNode, Template, TemplateTree, TemplateValue};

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

/// Minimum hex digits for a primitive value, e.g. u2 -> 4, u8 -> 16.
fn int_hex_width(type_name: &str) -> usize {
    let base = type_name.split('[').next().unwrap_or(type_name);
    let digits: String = base
        .chars()
        .skip(1)
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let size = digits.parse::<usize>().unwrap_or(8);
    // Kaitai/DSL names spell byte counts (u1..u8); .hexpat names spell bit
    // counts (u8..u64). Bit-count spellings above 8 bytes cannot be Kaitai
    // names, and u8 is overwhelmingly the 1-byte .hexpat type.
    match size {
        16 | 24 | 32 | 48 | 64 => size / 4,
        8 => 2,
        _ => (size * 2).max(2),
    }
}

fn format_value(value: &TemplateValue, type_name: &str) -> String {
    match value {
        TemplateValue::UInt(v) => {
            let w = int_hex_width(type_name);
            format!("0x{v:0w$X} ({v})")
        }
        TemplateValue::Int(v) if *v >= 0 => {
            let w = int_hex_width(type_name);
            format!("{v} (0x{v:0w$X})")
        }
        TemplateValue::Int(v) => format!("{v}"),
        TemplateValue::Float(v) => format!("{v}"),
        TemplateValue::Bytes(bytes) => {
            let mut hex = bytes
                .iter()
                .take(32)
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            if bytes.len() > 32 {
                hex.push_str(" ...");
            }
            hex
        }
        TemplateValue::Str(text) => format!("\"{}\"", escape_text(text)),
    }
}

/// Quote text for the CLI, escaping non-printables as \n/\r/\t/\0/\xNN.
fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\x{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn print_node(node: &FieldNode, depth: usize) {
    let mut line = format!(
        "{}{} {} @0x{:08X} ({} bytes)",
        "  ".repeat(depth),
        node.name,
        node.type_name,
        node.offset,
        node.len
    );
    if node.children.is_empty() {
        if let Some(value) = &node.value {
            line.push_str(" = ");
            line.push_str(&format_value(value, &node.type_name));
        }
    }
    if let Some(label) = &node.enum_label {
        line.push_str(&format!(" [{label}]"));
    }
    if let Some(error) = &node.error {
        line.push_str(" <error> ");
        line.push_str(error);
    }
    println!("{line}");
    for child in &node.children {
        print_node(child, depth + 1);
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn json_value(value: &TemplateValue) -> String {
    match value {
        TemplateValue::UInt(v) => format!("{{\"kind\":\"uint\",\"value\":{v}}}"),
        TemplateValue::Int(v) => format!("{{\"kind\":\"int\",\"value\":{v}}}"),
        TemplateValue::Float(v) if v.is_finite() => {
            format!("{{\"kind\":\"float\",\"value\":{v:?}}}")
        }
        TemplateValue::Float(_) => "{\"kind\":\"float\",\"value\":null}".to_string(),
        TemplateValue::Bytes(bytes) => {
            let hex = bytes
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{{\"kind\":\"bytes\",\"len\":{},\"hex\":\"{hex}\"}}", bytes.len())
        }
        TemplateValue::Str(text) => {
            format!("{{\"kind\":\"str\",\"value\":\"{}\"}}", json_escape(text))
        }
    }
}

fn write_node_json(out: &mut String, node: &FieldNode, depth: usize) {
    let indent = "  ".repeat(depth);
    out.push_str(&format!(
        "{indent}{{\n{indent}  \"name\": \"{}\",\n{indent}  \"type\": \"{}\",\n{indent}  \"offset\": {},\n{indent}  \"len\": {},",
        json_escape(&node.name),
        json_escape(&node.type_name),
        node.offset,
        node.len
    ));
    if let Some(value) = &node.value {
        out.push_str(&format!("\n{indent}  \"value\": {},", json_value(value)));
    }
    if let Some(label) = &node.enum_label {
        out.push_str(&format!(
            "\n{indent}  \"enum_label\": \"{}\",",
            json_escape(label)
        ));
    }
    if let Some(error) = &node.error {
        out.push_str(&format!("\n{indent}  \"error\": \"{}\",", json_escape(error)));
    }
    if node.children.is_empty() {
        out.push_str(&format!("\n{indent}  \"children\": []\n{indent}}}"));
    } else {
        out.push_str(&format!("\n{indent}  \"children\": [\n"));
        for (i, child) in node.children.iter().enumerate() {
            write_node_json(out, child, depth + 2);
            if i + 1 < node.children.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str(&format!("{indent}  ]\n{indent}}}"));
    }
}

fn tree_to_json(file: &str, template: &str, size: u64, tree: &TemplateTree) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"file\": \"{}\",\n", json_escape(file)));
    out.push_str(&format!("  \"size\": {size},\n"));
    out.push_str(&format!("  \"template\": \"{}\",\n", json_escape(template)));
    out.push_str(&format!("  \"consumed\": {},\n", tree.consumed));
    out.push_str("  \"fields\": [\n");
    for (i, field) in tree.fields.iter().enumerate() {
        write_node_json(&mut out, field, 2);
        if i + 1 < tree.fields.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ],\n");
    let view = tree
        .errors
        .iter()
        .map(|e| format!("    \"{}\"", json_escape(e)))
        .collect::<Vec<_>>()
        .join(",\n");
    out.push_str(&format!("  \"errors\": [\n{view}\n  ]\n}}"));
    out
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("");
    let usage: fn() -> ! = || {
        eprintln!("usage: hhd-cli <info|checksum|find|stats|dump|template> <file> [args...]");
        eprintln!("       hhd-cli template <file> <template.ksy|template.hexpat|template-file> [--json]");
        eprintln!(
            "       A .ksy suffix selects the Kaitai Struct front-end, a .hexpat suffix the ImHex pattern front-end; otherwise the DSL is used."
        );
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
                    println!(
                        "{:02X} '{}' {}",
                        b,
                        hhd_core::encoding::display_char(
                            b as u8,
                            hhd_core::encoding::TextCharset::WindowsAnsi
                        ),
                        c
                    );
                }
            }
            println!(
                "entropy: {:.4} bits/byte ({} bytes)",
                entropy(&f),
                doc.len()
            );
        }
        "dump" => {
            let bpr: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(16);
            let take = 4096u64.min(doc.len());
            let data = doc.read_range(0, take).unwrap();
            print!("{}", format_hex_dump(&data, 0, bpr));
        }
        "template" => {
            let template_path = args.get(3).cloned().unwrap_or_else(|| usage());
            let is_ksy = template_path
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ksy"));
            let is_hexpat = template_path
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("hexpat"));
            // .ksy templates go through the file-aware loader so
            // meta.imports resolve relative to the template's directory;
            // .hexpat templates likewise so #include "..." resolves
            // relative to the including file.
            let parsed: Result<Template, _> = if is_ksy {
                parse_ksy_from_file(std::path::Path::new(&template_path))
            } else if is_hexpat {
                parse_hexpat_from_file(std::path::Path::new(&template_path))
            } else {
                let src = match std::fs::read_to_string(&template_path) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("cannot read {template_path}: {e}");
                        std::process::exit(1);
                    }
                };
                parse_template(&src)
            };
            let tpl = match parsed {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("template error at line {}: {}", e.line, e.message);
                    std::process::exit(2);
                }
            };
            let data = match doc.read_range(0, doc.len()) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("cannot read {path}: {e}");
                    std::process::exit(1);
                }
            };
            let tree = tpl.apply(&data);
            if args.iter().any(|a| a == "--json") {
                println!(
                    "{}",
                    tree_to_json(&path, &template_path, data.len() as u64, &tree)
                );
            } else {
                println!("{} ({} bytes)", path, data.len());
                for field in &tree.fields {
                    print_node(field, 1);
                }
                println!("consumed: {} of {} bytes", tree.consumed, data.len());
            }
            for e in &tree.errors {
                eprintln!("tree error: {e}");
            }
        }
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn str_and_bytes_render_differently() {
        assert_eq!(
            format_value(&TemplateValue::Str("A\nB\u{1}".to_string()), "str"),
            "\"A\\nB\\x01\""
        );
        assert_eq!(
            format_value(&TemplateValue::Bytes(vec![0x42, 0x4D]), "bytes"),
            "42 4D"
        );
        assert_eq!(format_value(&TemplateValue::UInt(1), "u1"), "0x01 (1)");
        // .hexpat bit-count names: u8/u16/u32 are 1/2/4 bytes.
        assert_eq!(format_value(&TemplateValue::UInt(2), "u8"), "0x02 (2)");
        assert_eq!(
            format_value(&TemplateValue::UInt(0x0201), "u16"),
            "0x0201 (513)"
        );
        assert_eq!(
            format_value(&TemplateValue::UInt(0xDEADBEEF), "u32be"),
            "0xDEADBEEF (3735928559)"
        );
    }

    #[test]
    fn json_tree_escapes_and_nests() {
        let child = FieldNode {
            name: "x\"y".into(),
            type_name: "str".into(),
            offset: 1,
            len: 3,
            value: Some(TemplateValue::Str("a\nb".into())),
            children: Vec::new(),
            error: None,
            enum_label: None,
        };
        let parent = FieldNode {
            name: "hdr".into(),
            type_name: "u8[3]".into(),
            offset: 0,
            len: 3,
            value: None,
            children: vec![child],
            error: Some("boom".into()),
            enum_label: Some("PNG".into()),
        };
        let tree = TemplateTree {
            fields: vec![parent],
            consumed: 3,
            errors: vec!["hdr: boom".into()],
        };
        let json = tree_to_json("a.bin", "a.ksy", 3, &tree);
        assert!(json.contains("\"name\": \"x\\\"y\""), "{json}");
        assert!(json.contains("\"kind\":\"str\""), "{json}");
        assert!(json.contains("a\\nb"), "{json}");
        assert!(json.contains("\"enum_label\": \"PNG\""), "{json}");
        assert!(json.contains("\"error\": \"boom\""), "{json}");
        assert!(json.contains("\"consumed\": 3"), "{json}");
    }}
