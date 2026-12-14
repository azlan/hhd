//! Kaitai Struct `.ksy` front-end for the template engine.
//!
//! A deliberately small, hand-written YAML subset (indentation-based maps and
//! lists, `- key: value` list items, quoted scalars, integers, booleans and
//! `#` comments) is compiled into the same [`Template`] AST the line-oriented
//! DSL produces, so decoding, node names and partial-tree-on-OOB behaviour are
//! shared. No new dependencies are required.
//!
//! Supported MVP: `meta.id`, `meta.endian` (scalar or `{ default: ... }`),
//! `meta.encoding`; `seq` entries with `id`, `type` (`u1..u8`, `s1..s8`,
//! `f4`/`f8`, `str`, `bytes` or a user type), `size`, `terminator`, `encoding`,
//! `repeat: expr ...`, `repeat: eos` and `if`; nested `types` with the same
//! entry keys. Expressions use the subset in [`crate::expr`].
//!
//! Deferred deliberately: `enum`/`instances`/`contents`/`process`/`valid`,
//! `repeat: until`, `repeat: expr` on `str`/`bytes` and `size:` on primitives
//! (both rejected with a line-numbered error rather than silently
//! reinterpreted), `select`/`switch` types, endianness switches, bit-sized
//! integer fields, non-UTF-8 text conversion (raw bytes are kept),
//! anchors/tags and block
//! scalar contents (a `doc: |` body is skipped). All unknown keys are ignored
//! rather than rejected, so real-world `.ksy` files with extra metadata still
//! decode their `seq`.

use crate::expr::{parse_expr, Expr};
use crate::inspector::Endian;
use crate::template::{
    Count, FieldSpec, Kind, Prim, StrEnc, Template, TemplateError,
};
use std::collections::{HashMap, HashSet};

fn err(line: usize, message: impl Into<String>) -> TemplateError {
    TemplateError {
        line,
        message: message.into(),
    }
}

// -- YAML subset -----------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum YKind {
    Null,
    Scalar(String),
    Map(Vec<(String, YNode)>),
    List(Vec<YNode>),
}

#[derive(Debug, Clone, PartialEq)]
struct YNode {
    line: usize,
    kind: YKind,
}

impl YNode {
    fn as_map(&self) -> Option<&[(String, YNode)]> {
        match &self.kind {
            YKind::Map(m) => Some(m),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[YNode]> {
        match &self.kind {
            YKind::List(l) => Some(l),
            _ => None,
        }
    }

    fn scalar(&self) -> Option<&str> {
        match &self.kind {
            YKind::Scalar(s) => Some(s),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&YNode> {
        self.as_map()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }
}

#[derive(Debug, Clone)]
struct Line {
    indent: usize,
    text: String,
    no: usize,
}

fn indent_of(s: &str) -> usize {
    s.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 2 } else { 1 })
        .sum()
}

fn strip_comment(s: &str) -> &str {
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut prev_space = true;
    for (i, c) in s.char_indices() {
        if double {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                double = false;
            }
        } else if single {
            if c == '\'' {
                single = false;
            }
        } else {
            match c {
                '\'' => single = true,
                '"' => double = true,
                '#' if prev_space => return &s[..i],
                _ => {}
            }
        }
        prev_space = c.is_ascii_whitespace();
    }
    s
}

fn split_kv(text: &str, line: usize) -> Result<(&str, &str), TemplateError> {
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if double {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                double = false;
            }
        } else if single {
            if c == '\'' {
                single = false;
            }
        } else {
            match c {
                '\'' => single = true,
                '"' => double = true,
                ':' => {
                    let value = text[i + 1..].trim();
                    return Ok((text[..i].trim(), value));
                }
                _ => {}
            }
        }
    }
    Err(err(line, format!("expected 'key: value', found '{text}'")))
}

fn unquote_double(inner: &str, line: usize) -> Result<String, TemplateError> {
    let mut out = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let byte = u8::from_str_radix(&hex, 16)
                    .map_err(|_| err(line, format!("invalid hex escape '\\x{hex}'")))?;
                out.push(byte as char);
            }
            Some(other) => return Err(err(line, format!("unsupported escape '\\{other}'"))),
            None => return Err(err(line, "trailing backslash in quoted scalar")),
        }
    }
    Ok(out)
}

fn parse_scalar(text: &str, line: usize) -> Result<YNode, TemplateError> {
    let t = text.trim();
    if t.is_empty() || t == "null" || t == "~" {
        return Ok(YNode {
            line,
            kind: YKind::Null,
        });
    }
    if t.starts_with('|') || t.starts_with('>') {
        // Block scalars are not part of the subset; callers skip the body.
        return Ok(YNode {
            line,
            kind: YKind::Scalar(String::new()),
        });
    }
    let value = if let Some(inner) = t.strip_prefix('"') {
        let inner = inner
            .strip_suffix('"')
            .ok_or_else(|| err(line, "unterminated double-quoted scalar"))?;
        unquote_double(inner, line)?
    } else if let Some(inner) = t.strip_prefix('\'') {
        let inner = inner
            .strip_suffix('\'')
            .ok_or_else(|| err(line, "unterminated single-quoted scalar"))?;
        inner.replace("''", "'")
    } else {
        t.to_string()
    };
    Ok(YNode {
        line,
        kind: YKind::Scalar(value),
    })
}

fn parse_map(
    lines: &mut [Line],
    idx: &mut usize,
    indent: usize,
) -> Result<YNode, TemplateError> {
    let line = lines[*idx].no;
    let mut entries = Vec::new();
    while *idx < lines.len() {
        let (cur_indent, text, entry_line) = {
            let cur = &lines[*idx];
            (cur.indent, cur.text.clone(), cur.no)
        };
        if cur_indent != indent || text == "-" || text.starts_with("- ") {
            break;
        }
        let (key, value_text) = split_kv(&text, entry_line)?;
        *idx += 1;
        let value = if value_text.is_empty() {
            if *idx < lines.len() && lines[*idx].indent > indent {
                let child_indent = lines[*idx].indent;
                parse_block(lines, idx, child_indent)?
            } else {
                YNode {
                    line: entry_line,
                    kind: YKind::Null,
                }
            }
        } else if value_text.starts_with('|') || value_text.starts_with('>') {
            while *idx < lines.len() && lines[*idx].indent > indent {
                *idx += 1;
            }
            YNode {
                line: entry_line,
                kind: YKind::Scalar(String::new()),
            }
        } else {
            parse_scalar(value_text, entry_line)?
        };
        entries.push((key.to_string(), value));
    }
    Ok(YNode {
        line,
        kind: YKind::Map(entries),
    })
}

fn parse_list(
    lines: &mut [Line],
    idx: &mut usize,
    indent: usize,
) -> Result<YNode, TemplateError> {
    let line = lines[*idx].no;
    let mut items = Vec::new();
    while *idx < lines.len() {
        let cur = &lines[*idx];
        if cur.indent != indent || !(cur.text == "-" || cur.text.starts_with("- ")) {
            break;
        }
        let rest = cur.text.strip_prefix('-').unwrap().trim().to_string();
        let item_line = cur.no;
        if rest.is_empty() {
            *idx += 1;
            if *idx < lines.len() && lines[*idx].indent > indent {
                let child_indent = lines[*idx].indent;
                items.push(parse_block(lines, idx, child_indent)?);
            } else {
                items.push(YNode {
                    line: item_line,
                    kind: YKind::Null,
                });
            }
        } else if split_kv(&rest, item_line).is_ok() {
            // `- key: value` starts a map item; following keys sit at +2.
            lines[*idx] = Line {
                indent: indent + 2,
                text: rest,
                no: item_line,
            };
            items.push(parse_map(lines, idx, indent + 2)?);
        } else {
            *idx += 1;
            items.push(parse_scalar(&rest, item_line)?);
        }
    }
    Ok(YNode {
        line,
        kind: YKind::List(items),
    })
}

fn parse_block(
    lines: &mut [Line],
    idx: &mut usize,
    indent: usize,
) -> Result<YNode, TemplateError> {
    if *idx >= lines.len() {
        return Ok(YNode {
            line: 0,
            kind: YKind::Null,
        });
    }
    let text = &lines[*idx].text;
    if text == "-" || text.starts_with("- ") {
        parse_list(lines, idx, indent)
    } else {
        parse_map(lines, idx, indent)
    }
}

fn parse_yaml(src: &str) -> Result<YNode, TemplateError> {
    let mut lines = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let no = i + 1;
        let stripped = strip_comment(raw);
        if stripped.trim().is_empty() {
            continue;
        }
        lines.push(Line {
            indent: indent_of(stripped),
            text: stripped.trim().to_string(),
            no,
        });
    }
    if lines.is_empty() {
        return Ok(YNode {
            line: 1,
            kind: YKind::Map(Vec::new()),
        });
    }
    let mut idx = 0;
    let root_indent = lines[0].indent;
    let node = parse_block(&mut lines, &mut idx, root_indent)?;
    if idx != lines.len() {
        return Err(err(lines[idx].no, "unexpected indentation or trailing content"));
    }
    Ok(node)
}

// -- compiler --------------------------------------------------------------

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_endian(node: &YNode) -> Result<Endian, TemplateError> {
    let value = if let Some(s) = node.scalar() {
        s.to_string()
    } else if let Some(default) = node.get("default") {
        default
            .scalar()
            .ok_or_else(|| err(default.line, "endian default must be 'le' or 'be'"))?
            .to_string()
    } else {
        return Err(err(node.line, "endian must be 'le' or 'be'"));
    };
    match value.to_ascii_lowercase().as_str() {
        "le" | "little" => Ok(Endian::Little),
        "be" | "big" => Ok(Endian::Big),
        _ => Err(err(node.line, format!("invalid endian '{value}'"))),
    }
}

fn parse_encoding(node: &YNode) -> Result<StrEnc, TemplateError> {
    let s = node
        .scalar()
        .ok_or_else(|| err(node.line, "encoding must be a string"))?;
    let key = s.to_ascii_uppercase().replace('-', "").replace('_', "");
    match key.as_str() {
        "UTF8" | "UTF" => Ok(StrEnc::Utf8),
        "ASCII" | "USASCII" => Ok(StrEnc::Ascii),
        "ISO88591" | "LATIN1" | "WINDOWS1252" | "CP1252" => Ok(StrEnc::Latin1),
        "UTF16LE" => Ok(StrEnc::Utf16Le),
        "UTF16BE" => Ok(StrEnc::Utf16Be),
        _ => Err(err(node.line, format!("unsupported encoding '{s}'"))),
    }
}

fn parse_prim(ty: &str) -> Option<Prim> {
    let (letter, rest) = ty.split_at(1);
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || !rest[digits.len()..].is_empty() {
        return None;
    }
    let size = digits.parse::<usize>().ok()?;
    match letter {
        "u" if (1..=8).contains(&size) => Some(Prim::UInt(size)),
        "s" if (1..=8).contains(&size) => Some(Prim::Int(size)),
        "f" if size == 4 || size == 8 => Some(Prim::Float(size)),
        _ => None,
    }
}

fn split_field_endian(ty: &str, default: Endian) -> (&str, Endian) {
    if let Some(base) = ty.strip_suffix("le") {
        (base, Endian::Little)
    } else if let Some(base) = ty.strip_suffix("be") {
        (base, Endian::Big)
    } else {
        (ty, default)
    }
}

fn expression(node: &YNode, context: &str) -> Result<Expr, TemplateError> {
    let src = node
        .scalar()
        .ok_or_else(|| err(node.line, format!("{context} must be an expression string")))?;
    parse_expr(src).map_err(|e| err(node.line, format!("invalid {context} '{src}': {e}")))
}

fn parse_terminator(node: &YNode) -> Result<u8, TemplateError> {
    let s = node
        .scalar()
        .ok_or_else(|| err(node.line, "terminator must be a byte or character"))?;
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u8::from_str_radix(hex, 16)
            .map_err(|_| err(node.line, format!("invalid terminator '{t}'")));
    }
    if let Ok(v) = t.parse::<u8>() {
        return Ok(v);
    }
    if matches!(t, "\\0" | "\\x00" | "\\u0000") {
        return Ok(0);
    }
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"'))
            || (t.starts_with('\'') && t.ends_with('\'')))
    {
        if let Some(&b) = t.as_bytes().get(1) {
            return Ok(b);
        }
    }
    Err(err(node.line, format!("unsupported terminator '{t}'")))
}

fn collect_type_names(
    node: &YNode,
    names: &mut HashSet<String>,
) -> Result<(), TemplateError> {
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "types must be a map"))?;
    for (name, def) in map {
        if !is_ident(name) {
            return Err(err(def.line, format!("invalid type name '{name}'")));
        }
        if !names.insert(name.clone()) {
            return Err(err(def.line, format!("duplicate type name '{name}'")));
        }
        if let Some(nested) = def.get("types") {
            collect_type_names(nested, names)?;
        }
    }
    Ok(())
}

struct Defaults {
    endian: Endian,
    encoding: StrEnc,
}

fn compile_types(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    depth: usize,
    out: &mut HashMap<String, Vec<FieldSpec>>,
) -> Result<(), TemplateError> {
    if depth >= 32 {
        return Err(err(node.line, "nested types are too deeply nested"));
    }
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "types must be a map"))?;
    for (name, def) in map {
        let seq = def.get("seq");
        let fields = match seq {
            Some(s) => compile_seq(s, defaults, names, depth)?,
            None => Vec::new(),
        };
        out.insert(name.clone(), fields);
        if let Some(nested) = def.get("types") {
            compile_types(nested, defaults, names, depth + 1, out)?;
        }
    }
    Ok(())
}

fn compile_seq(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    depth: usize,
) -> Result<Vec<FieldSpec>, TemplateError> {
    let items = node
        .as_list()
        .ok_or_else(|| err(node.line, "seq must be a list"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let spec = compile_field(item, defaults, names, depth)?;
        if !seen.insert(spec.name.clone()) {
            return Err(err(spec.line, format!("duplicate field name '{}'", spec.name)));
        }
        out.push(spec);
    }
    Ok(out)
}

fn compile_field(
    item: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    _depth: usize,
) -> Result<FieldSpec, TemplateError> {
    let line = item.line;
    if item.as_map().is_none() {
        return Err(err(line, "seq entry must be a map with an 'id'"));
    }
    let id_node = item
        .get("id")
        .ok_or_else(|| err(line, "seq entry is missing 'id'"))?;
    let name = id_node
        .scalar()
        .ok_or_else(|| err(id_node.line, "field id must be a string"))?;
    if !is_ident(name) {
        return Err(err(id_node.line, format!("invalid field name '{name}'")));
    }

    let type_node = item.get("type");
    let ty = type_node
        .and_then(|n| n.scalar())
        .unwrap_or("u1")
        .trim()
        .to_string();
    let type_line = type_node.map_or(line, |n| n.line);
    // Nested type references use `parent::child`; the flat registry uses the
    // last segment, so both spellings resolve to the same simple name.
    let simple_type = ty.rsplit("::").next().unwrap_or(&ty).to_string();

    let (base, field_endian) = split_field_endian(&ty, defaults.endian);
    let prim = parse_prim(base);
    let is_str = matches!(base, "str" | "strz");
    let is_bytes = base == "bytes";
    if prim.is_none() && !is_str && !is_bytes && !names.contains(&simple_type) {
        return Err(err(type_line, format!("unknown type '{ty}'")));
    }

    let repeat_node = item.get("repeat");
    let repeat = repeat_node.and_then(|n| n.scalar()).map(str::trim);
    let repeat_line = repeat_node.map_or(line, |n| n.line);
    let (repeat_count, repeat_eos) = match repeat {
        None => (None, false),
        Some("eos") => (None, true),
        Some(r) if r.starts_with("expr") => {
            if is_str || is_bytes {
                return Err(err(
                    repeat_line,
                    "repeat on str/bytes is not supported yet",
                ));
            }
            let src = r.strip_prefix("expr").unwrap().trim();
            let expr = parse_expr(src)
                .map_err(|e| err(repeat_line, format!("invalid repeat expression '{src}': {e}")))?;
            (Some(Count::Expr(expr)), false)
        }
        Some(other) => {
            return Err(err(
                type_line,
                format!("unsupported repeat '{other}' (expected 'expr ...' or 'eos')"),
            ))
        }
    };

    let condition = match item.get("if") {
        Some(node) => Some(expression(node, "if expression")?),
        None => None,
    };

    let terminator = match item.get("terminator") {
        Some(node) => Some(parse_terminator(node)?),
        None => None,
    };
    let size_node = item.get("size");
    if prim.is_some() {
        if let Some(node) = size_node {
            return Err(err(
                node.line,
                format!("size is not supported on primitive type '{base}'"),
            ));
        }
    }
    let size_count = match size_node {
        Some(node) => Some(Count::Expr(expression(node, "size expression")?)),
        None => None,
    };
    if (is_str || is_bytes) && size_count.is_none() && terminator.is_none() && !repeat_eos {
        return Err(err(
            type_line,
            format!("type '{base}' requires 'size' or 'terminator'"),
        ));
    }

    let encoding = match item.get("encoding") {
        Some(node) => parse_encoding(node)?,
        None => defaults.encoding,
    };

    let (kind, count) = if let Some(p) = prim {
        (Kind::Prim(p, field_endian), repeat_count)
    } else if is_str {
        (
            Kind::Str {
                size: size_count,
                terminator,
                encoding,
            },
            None,
        )
    } else if is_bytes {
        (
            Kind::Bytes {
                count: size_count,
                terminator,
            },
            None,
        )
    } else {
        (Kind::User(simple_type.clone()), repeat_count)
    };

    let type_name = if prim.is_some() {
        match &kind {
            Kind::Prim(_, e) if *e == defaults.endian => base.to_string(),
            Kind::Prim(_, Endian::Little) => format!("{base}le"),
            Kind::Prim(_, Endian::Big) => format!("{base}be"),
            _ => unreachable!(),
        }
    } else {
        ty.clone()
    };

    Ok(FieldSpec {
        name: name.to_string(),
        type_name,
        kind,
        count,
        repeat_eos,
        condition,
        line,
    })
}

/// Compile a Kaitai Struct `.ksy` source into a template. Unknown top-level
/// and per-field keys are ignored, so extra Kaitai metadata does not break a
/// decode. Errors carry the 1-based line of the offending YAML entry.
pub fn parse_ksy(src: &str) -> Result<Template, TemplateError> {
    let root = parse_yaml(src)?;
    if root.as_map().is_none() {
        return Err(err(root.line, "top level of .ksy must be a map"));
    }
    let meta = root.get("meta");
    let id = meta
        .and_then(|m| m.get("id"))
        .and_then(|n| n.scalar())
        .map(str::to_string);
    let endian = match meta.and_then(|m| m.get("endian")) {
        Some(node) => parse_endian(node)?,
        None => Endian::Little,
    };
    let encoding = match meta.and_then(|m| m.get("encoding")) {
        Some(node) => parse_encoding(node)?,
        None => StrEnc::Utf8,
    };
    let defaults = Defaults { endian, encoding };

    let types_node = root.get("types");
    let mut names = HashSet::new();
    if let Some(node) = types_node {
        collect_type_names(node, &mut names)?;
    }
    let fields = match root.get("seq") {
        Some(node) => compile_seq(node, &defaults, &names, 0)?,
        None => Vec::new(),
    };
    let mut types = HashMap::new();
    if let Some(node) = types_node {
        compile_types(node, &defaults, &names, 0, &mut types)?;
    }
    Ok(Template::from_parts(id, endian, fields, types))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::TemplateValue;

    #[test]
    fn yaml_subset_nested_maps_lists_and_quotes() {
        let src = "# leading comment\nmeta:\n  id: demo   # trailing\n  endian:\n    default: be\nseq:\n  - id: a\n    type: u2\n  - id: b\n    type: \"str\"\n    size: 0x4\ntypes:\n  chunk:\n    seq:\n      - id: x\n        type: 'u1'\ndoc: |\n  ignored line one\n  ignored line two\n";
        let root = parse_yaml(src).unwrap();
        assert_eq!(
            root.get("meta").unwrap().get("id").unwrap().scalar(),
            Some("demo")
        );
        assert_eq!(
            root.get("meta")
                .unwrap()
                .get("endian")
                .unwrap()
                .get("default")
                .unwrap()
                .scalar(),
            Some("be")
        );
        let seq = root.get("seq").unwrap().as_list().unwrap();
        assert_eq!(seq.len(), 2);
        assert_eq!(seq[0].get("id").unwrap().scalar(), Some("a"));
        assert_eq!(seq[0].get("type").unwrap().scalar(), Some("u2"));
        assert_eq!(seq[1].get("type").unwrap().scalar(), Some("str"));
        assert_eq!(seq[1].get("size").unwrap().scalar(), Some("0x4"));
        let chunk = root
            .get("types")
            .unwrap()
            .get("chunk")
            .unwrap()
            .get("seq")
            .unwrap()
            .as_list()
            .unwrap();
        assert_eq!(chunk[0].get("type").unwrap().scalar(), Some("u1"));
        assert_eq!(root.get("doc").unwrap().scalar(), Some(""));
    }

    #[test]
    fn bmp_header() {
        let ksy = "meta:\n  id: bmp\n  endian: le\nseq:\n  - id: signature\n    type: str\n    size: 2\n  - id: file_size\n    type: u4\n  - id: reserved1\n    type: u2\n  - id: reserved2\n    type: u2\n  - id: pixel_offset\n    type: u4\n  - id: header_size\n    type: u4\n  - id: width\n    type: s4\n  - id: height\n    type: s4\n  - id: planes\n    type: u2\n  - id: bits_per_pixel\n    type: u2\n  - id: compression\n    type: u4\n  - id: image_size\n    type: u4\n  - id: x_ppm\n    type: s4\n  - id: y_ppm\n    type: s4\n  - id: colors_used\n    type: u4\n  - id: colors_important\n    type: u4\n";
        let mut data = Vec::new();
        data.extend_from_slice(b"BM");
        data.extend_from_slice(&54u32.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&54u32.to_le_bytes());
        data.extend_from_slice(&40u32.to_le_bytes());
        data.extend_from_slice(&640i32.to_le_bytes());
        data.extend_from_slice(&(-480i32).to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&24u16.to_le_bytes());
        for v in [0u32, 0, 2835, 2835, 0, 0] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(data.len(), 54);
        let tpl = parse_ksy(ksy).unwrap();
        assert_eq!(tpl.id(), Some("bmp"));
        assert_eq!(tpl.endian(), Endian::Little);
        let tree = tpl.apply(&data);
        assert!(tree.errors.is_empty());
        assert_eq!(tree.consumed, 54);
        let field = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(
            field("signature").value,
            Some(TemplateValue::Bytes(b"BM".to_vec()))
        );
        assert_eq!(field("signature").type_name, "str");
        assert_eq!(field("file_size").value, Some(TemplateValue::UInt(54)));
        assert_eq!(field("pixel_offset").value, Some(TemplateValue::UInt(54)));
        assert_eq!(field("header_size").value, Some(TemplateValue::UInt(40)));
        assert_eq!(field("width").value, Some(TemplateValue::Int(640)));
        assert_eq!(field("height").value, Some(TemplateValue::Int(-480)));
        assert_eq!(field("bits_per_pixel").value, Some(TemplateValue::UInt(24)));
        assert_eq!(field("x_ppm").value, Some(TemplateValue::Int(2835)));
    }

    #[test]
    fn png_like_eos_user_type_str_bytes_root_and_if() {
        let ksy = "meta:\n  id: png_like\n  endian: be\nseq:\n  - id: magic\n    type: str\n    size: 4\n  - id: width\n    type: u4\n  - id: chunks\n    type: chunk\n    repeat: eos\ntypes:\n  chunk:\n    seq:\n      - id: tag\n        type: str\n        size: 4\n      - id: len\n        type: u4\n      - id: data\n        type: bytes\n        size: len\n      - id: extra\n        type: bytes\n        size: _root.width\n      - id: present\n        type: u1\n        if: len > 0\n";
        let mut data = Vec::new();
        data.extend_from_slice(b"PNGD");
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&2u32.to_be_bytes());
        data.extend_from_slice(&[0xAA, 0xBB]);
        data.extend_from_slice(&[0x77]);
        data.push(1);
        data.extend_from_slice(b"IEND");
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&[0x88]);
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty());
        assert_eq!(tree.consumed, data.len() as u64);
        assert_eq!(tree.fields.len(), 3);
        assert_eq!(
            tree.fields[0].value,
            Some(TemplateValue::Bytes(b"PNGD".to_vec()))
        );
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(1)));
        let chunks = &tree.fields[2];
        assert_eq!(chunks.name, "chunks");
        assert_eq!(chunks.children.len(), 2);
        assert_eq!(chunks.children[0].name, "chunks[0]");
        assert_eq!(chunks.children[1].name, "chunks[1]");
        let first = &chunks.children[0];
        assert_eq!(first.len, 12);
        let f = |n: &str| first.children.iter().find(|c| c.name == n).unwrap();
        assert_eq!(f("tag").value, Some(TemplateValue::Bytes(b"IHDR".to_vec())));
        assert_eq!(f("len").value, Some(TemplateValue::UInt(2)));
        assert_eq!(
            f("data").value,
            Some(TemplateValue::Bytes(vec![0xAA, 0xBB]))
        );
        assert_eq!(
            f("extra").value,
            Some(TemplateValue::Bytes(vec![0x77]))
        );
        assert_eq!(f("present").value, Some(TemplateValue::UInt(1)));
        let second = &chunks.children[1];
        assert_eq!(second.len, 9);
        assert_eq!(second.children.len(), 4);
        assert!(!second.children.iter().any(|c| c.name == "present"));
        let g = |n: &str| second.children.iter().find(|c| c.name == n).unwrap();
        assert_eq!(g("tag").value, Some(TemplateValue::Bytes(b"IEND".to_vec())));
        assert_eq!(g("len").value, Some(TemplateValue::UInt(0)));
        assert_eq!(g("data").value, Some(TemplateValue::Bytes(vec![])));
        assert_eq!(g("extra").value, Some(TemplateValue::Bytes(vec![0x88])));
    }

    #[test]
    fn terminator_and_expression_size() {
        let ksy = "meta:\n  id: text\nseq:\n  - id: label\n    type: str\n    terminator: 0\n  - id: tail\n    type: bytes\n    size: _io.size - 3\n";
        let data = b"hi\0abcde";
        let tree = parse_ksy(ksy).unwrap().apply(data);
        assert!(tree.errors.is_empty());
        assert_eq!(tree.consumed, data.len() as u64);
        assert_eq!(
            tree.fields[0].value,
            Some(TemplateValue::Bytes(b"hi".to_vec()))
        );
        assert_eq!(tree.fields[0].len, 3);
        assert_eq!(
            tree.fields[1].value,
            Some(TemplateValue::Bytes(b"abcde".to_vec()))
        );
    }

    #[test]
    fn if_field_present_and_absent_at_root() {
        let ksy = "seq:\n  - id: n\n    type: u1\n  - id: flag\n    type: u2\n    if: n == 1\n";
        let one = parse_ksy(ksy).unwrap().apply(&[1, 0x34, 0x12]);
        assert_eq!(one.fields.len(), 2);
        assert_eq!(one.fields[1].value, Some(TemplateValue::UInt(0x1234)));
        let two = parse_ksy(ksy).unwrap().apply(&[2]);
        assert_eq!(two.fields.len(), 1);
    }

    #[test]
    fn parse_errors_carry_line_numbers() {
        let src = "meta:\n  id: bad\nseq:\n  - id: a\n    type: u1\n  - id: b\n    type: mystery\n";
        let err = parse_ksy(src).unwrap_err();
        assert_eq!(err.line, 7);
        assert!(err.message.contains("unknown type"));
        let missing_size = "seq:\n  - id: s\n    type: str\n";
        let err = parse_ksy(missing_size).unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.message.contains("requires 'size'"));
    }
    #[test]
    fn repeat_expr_on_str_and_bytes_is_rejected() {
        for ty in ["str", "bytes"] {
            let src = format!("seq:\n  - id: s\n    type: {ty}\n    repeat: expr 3\n");
            let err = parse_ksy(&src).unwrap_err();
            assert_eq!(err.line, 4, "source: {src:?}, error: {err}");
            assert_eq!(err.message, "repeat on str/bytes is not supported yet");
        }
    }

    #[test]
    fn size_on_primitive_is_rejected() {
        let src = "seq:\n  - id: a\n    type: u1\n    size: 2\n";
        let err = parse_ksy(src).unwrap_err();
        assert_eq!(err.line, 4);
        assert_eq!(err.message, "size is not supported on primitive type 'u1'");
    }
}
