//! Kaitai Struct `.ksy` front-end for the template engine.
//!
//! A deliberately small, hand-written YAML subset (indentation-based maps and
//! lists, `- key: value` list items, quoted scalars, integers, booleans and
//! `#` comments) is compiled into the same [`Template`] AST the line-oriented
//! DSL produces, so decoding, node names and partial-tree-on-OOB behaviour are
//! shared. No new dependencies are required.
//!
//! Supported MVP: `meta.id`, `meta.endian` (scalar or `{ default: ... }`),
//! `meta.encoding`; root and per-type `enums`; `seq` entries with `id`,
//! `type` (`u1..u8`, `s1..s8`, `f4`/`f8`, `str`, `bytes` or a user type),
//! `type: { switch-on: ..., cases: ... }`, `size`, `terminator`, `encoding`,
//! `contents` (int/string byte prefixes), `enum`, `repeat: expr ...`,
//! `repeat: eos`, `repeat: until <expr>` and `if`; nested `types` with the
//! same entry keys.
//!
//! Every repeated field binds `_index` (the 0-based element position) in the
//! element's scope, so `size:`/`if:` inside an element may use it.
//! `repeat: until` additionally binds `_` to the element's value for the
//! condition (integer, float as its truncated integer, str text) and stops
//! after the first element where it is true; if it never becomes true it
//! behaves like `repeat: eos`. `_` never leaks outside the element.
//! `valid: <value>` is an exact-match check and `valid: { min: ..., max: ... }`
//! a numeric range, evaluated after decoding integer/float/str fields; a
//! failure keeps the node and sets its error ("validity check failed: ...").
//! `valid` on user types, switches and raw `bytes` fields is ignored.
//! Text is decoded for ASCII, UTF-8, Latin-1 and UTF-16LE/BE; other
//! encodings fall back to lossy UTF-8 with the name kept on the node.
//! Expressions use the subset in [`crate::expr`].
//!
//! Deferred deliberately: `instances`/`process`; `repeat: expr` on
//! `str`/`bytes` and `repeat: until` on user types (both rejected with a
//! line-numbered error rather than silently reinterpreted); `size:` on
//! primitives (likewise rejected); `select` types, endianness switches,
//! bit-sized integer fields, anchors/tags and block scalar contents (a
//! `doc: |` body is skipped). All unknown keys are ignored rather than
//! rejected, so real-world `.ksy` files with extra metadata still decode
//! their `seq`.

use crate::expr::{parse_expr, Expr};
use crate::inspector::Endian;
use crate::template::{
    CaseKey, Count, FieldSpec, Kind, Prim, StrEnc, SwitchArm, Template, TemplateError, ValidCheck,
    ValidValue,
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

/// Strip quotes from a map key (`'IHDR': ...` yields `IHDR`).
fn unquote_key(raw: &str, line: usize) -> Result<String, TemplateError> {
    if let Some(inner) = raw.strip_prefix('"') {
        let inner = inner
            .strip_suffix('"')
            .ok_or_else(|| err(line, "unterminated double-quoted key"))?;
        unquote_double(inner, line)
    } else if let Some(inner) = raw.strip_prefix('\'') {
        let inner = inner
            .strip_suffix('\'')
            .ok_or_else(|| err(line, "unterminated single-quoted key"))?;
        Ok(inner.replace("''", "'"))
    } else {
        Ok(raw.to_string())
    }
}

fn split_kv(text: &str, line: usize) -> Result<(String, &str), TemplateError> {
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
                    return Ok((unquote_key(text[..i].trim(), line)?, value));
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

/// Split the body of an inline list on top-level commas (quotes respected).
fn split_flow_items(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut start = 0;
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
                ',' => {
                    out.push(text[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    out.push(text[start..].trim());
    out
}

fn parse_scalar(text: &str, line: usize) -> Result<YNode, TemplateError> {
    let t = text.trim();
    if t.is_empty() || t == "null" || t == "~" {
        return Ok(YNode {
            line,
            kind: YKind::Null,
        });
    }
    if t.starts_with('[') {
        // Inline list: [0x89, 'PNG', 0x0D]
        let inner = t[1..]
            .strip_suffix(']')
            .ok_or_else(|| err(line, "unterminated inline list"))?
            .trim();
        let mut items = Vec::new();
        if !inner.is_empty() {
            for part in split_flow_items(inner) {
                items.push(parse_scalar(part, line)?);
            }
        }
        return Ok(YNode {
            line,
            kind: YKind::List(items),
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
        entries.push((key, value));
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
        // Unknown names are decoded as lossy UTF-8; the node keeps the name.
        _ => Ok(StrEnc::Other(s.to_string())),
    }
}

fn parse_prim(ty: &str) -> Option<Prim> {
    if ty.is_empty() {
        return None;
    }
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

/// Value-to-label maps of one enum; keys are the numeric values.
type EnumMap = HashMap<i128, String>;

fn parse_int_literal(raw: &str) -> Option<i128> {
    let t = raw.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i128::from_str_radix(hex, 16).ok();
    }
    t.parse::<i128>().ok()
}

fn parse_enums(node: &YNode) -> Result<HashMap<String, EnumMap>, TemplateError> {
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "enums must be a map"))?;
    let mut out = HashMap::new();
    for (name, def) in map {
        let entries = def
            .as_map()
            .ok_or_else(|| err(def.line, "enum must be a map of value: label"))?;
        let mut values = EnumMap::new();
        for (key, label) in entries {
            let value = parse_int_literal(key)
                .ok_or_else(|| err(label.line, format!("invalid enum value '{key}'")))?;
            let text = label
                .scalar()
                .ok_or_else(|| err(label.line, "enum label must be a string"))?;
            values.insert(value, text.to_string());
        }
        out.insert(name.clone(), values);
    }
    Ok(out)
}

/// Encode text with the field encoding for contents: string items.
fn encode_text(text: &str, encoding: &StrEnc) -> Vec<u8> {
    match encoding {
        StrEnc::Utf8 | StrEnc::Other(_) => text.as_bytes().to_vec(),
        StrEnc::Ascii => text
            .chars()
            .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
            .collect(),
        StrEnc::Latin1 => text
            .chars()
            .map(|c| if (c as u32) <= 0xFF { c as u8 } else { b'?' })
            .collect(),
        StrEnc::Utf16Le | StrEnc::Utf16Be => {
            let mut out = Vec::new();
            for unit in text.encode_utf16() {
                match encoding {
                    StrEnc::Utf16Be => out.extend_from_slice(&unit.to_be_bytes()),
                    _ => out.extend_from_slice(&unit.to_le_bytes()),
                }
            }
            out
        }
    }
}

/// Compile contents: (a scalar or inline/nested list of ints and strings)
/// into the expected raw byte prefix.
fn parse_contents(node: &YNode, encoding: &StrEnc) -> Result<Vec<u8>, TemplateError> {
    fn add(node: &YNode, encoding: &StrEnc, out: &mut Vec<u8>) -> Result<(), TemplateError> {
        let s = node
            .scalar()
            .ok_or_else(|| err(node.line, "contents item must be an integer or string"))?;
        let t = s.trim();
        if let Some(value) = parse_int_literal(t) {
            if !(0..=255).contains(&value) {
                return Err(err(
                    node.line,
                    format!("contents byte '{t}' is out of range"),
                ));
            }
            out.push(value as u8);
        } else {
            out.extend_from_slice(&encode_text(s, encoding));
        }
        Ok(())
    }
    let mut out = Vec::new();
    match &node.kind {
        YKind::List(items) => {
            for item in items {
                add(item, encoding, &mut out)?;
            }
        }
        _ => add(node, encoding, &mut out)?,
    }
    Ok(out)
}

fn parse_float_literal(raw: &str) -> Option<f64> {
    let t = raw.trim();
    // Only spellings that look like floats; "END" must stay a string.
    if !t.contains(['.', 'e', 'E']) {
        return None;
    }
    t.parse::<f64>().ok()
}

fn parse_valid_scalar(node: &YNode) -> Result<ValidValue, TemplateError> {
    let s = node
        .scalar()
        .ok_or_else(|| err(node.line, "valid must be a value or a min/max map"))?;
    if let Some(value) = parse_int_literal(s) {
        return Ok(ValidValue::Int(value));
    }
    if let Some(value) = parse_float_literal(s) {
        return Ok(ValidValue::Float(value));
    }
    Ok(ValidValue::Str(s.to_string()))
}

fn parse_valid_bound(node: &YNode) -> Result<ValidValue, TemplateError> {
    match parse_valid_scalar(node)? {
        ValidValue::Str(s) => Err(err(node.line, format!("valid bound '{s}' is not a number"))),
        value => Ok(value),
    }
}

/// Compile a `valid:` node: a scalar is an exact-match check, a map yields a
/// numeric range from `min`/`max`. Other Kaitai validity keys (`in`,
/// `any-of`, ...) are ignored.
fn parse_valid(node: &YNode) -> Result<ValidCheck, TemplateError> {
    let Some(entries) = node.as_map() else {
        return Ok(ValidCheck::Exact(parse_valid_scalar(node)?));
    };
    let mut min = None;
    let mut max = None;
    for (key, value) in entries {
        match key.as_str() {
            "min" => min = Some(parse_valid_bound(value)?),
            "max" => max = Some(parse_valid_bound(value)?),
            _ => {}
        }
    }
    if min.is_none() && max.is_none() {
        return Err(err(
            node.line,
            "valid map requires 'min' and/or 'max'",
        ));
    }
    Ok(ValidCheck::Range { min, max })
}

fn compile_types(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    root_enums: &HashMap<String, EnumMap>,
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
        let local_enums = match def.get("enums") {
            Some(node) => parse_enums(node)?,
            None => HashMap::new(),
        };
        let fields = match def.get("seq") {
            Some(seq) => compile_seq(seq, defaults, names, &local_enums, root_enums, depth)?,
            None => Vec::new(),
        };
        out.insert(name.clone(), fields);
        if let Some(nested) = def.get("types") {
            compile_types(nested, defaults, names, root_enums, depth + 1, out)?;
        }
    }
    Ok(())
}

fn compile_seq(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    local_enums: &HashMap<String, EnumMap>,
    root_enums: &HashMap<String, EnumMap>,
    depth: usize,
) -> Result<Vec<FieldSpec>, TemplateError> {
    let items = node
        .as_list()
        .ok_or_else(|| err(node.line, "seq must be a list"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let spec = compile_field(item, defaults, names, local_enums, root_enums, depth)?;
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
    local_enums: &HashMap<String, EnumMap>,
    root_enums: &HashMap<String, EnumMap>,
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
    let is_switch = type_node.is_some_and(|n| n.get("switch-on").is_some());
    let ty = if is_switch {
        String::new()
    } else {
        type_node
            .and_then(|n| n.scalar())
            .unwrap_or("u1")
            .trim()
            .to_string()
    };
    let type_line = type_node.map_or(line, |n| n.line);
    // Nested type references use `parent::child`; the flat registry uses the
    // last segment, so both spellings resolve to the same simple name.
    let simple_type = ty.rsplit("::").next().unwrap_or(&ty).to_string();

    let (base, field_endian) = split_field_endian(&ty, defaults.endian);
    let prim = parse_prim(base);
    let is_str = matches!(base, "str" | "strz");
    let is_bytes = base == "bytes";
    if !is_switch && prim.is_none() && !is_str && !is_bytes && !names.contains(&simple_type) {
        return Err(err(type_line, format!("unknown type '{ty}'")));
    }

    let repeat_node = item.get("repeat");
    let repeat = repeat_node.and_then(|n| n.scalar()).map(str::trim);
    let repeat_line = repeat_node.map_or(line, |n| n.line);
    let mut repeat_count = None;
    let mut repeat_eos = false;
    let mut repeat_until = None;
    match repeat {
        None => {}
        Some("eos") => repeat_eos = true,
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
            repeat_count = Some(Count::Expr(expr));
        }
        Some(r) if r.starts_with("until") => {
            // Only scalar fields can bind `_` to a comparable value.
            if prim.is_none() && !is_str && !is_bytes {
                return Err(err(
                    repeat_line,
                    "repeat: until on user types is not supported yet",
                ));
            }
            let src = r.strip_prefix("until").unwrap().trim();
            if src.is_empty() {
                return Err(err(
                    repeat_line,
                    "repeat: until requires an expression",
                ));
            }
            let expr = parse_expr(src)
                .map_err(|e| err(repeat_line, format!("invalid repeat expression '{src}': {e}")))?;
            repeat_until = Some(expr);
        }
        Some(other) => {
            return Err(err(
                type_line,
                format!("unsupported repeat '{other}' (expected 'expr ...', 'until ...' or 'eos')"),
            ))
        }
    };

    let condition = match item.get("if") {
        Some(node) => Some(expression(node, "if expression")?),
        None => None,
    };

    let switch = if is_switch {
        let on_node = type_node
            .and_then(|n| n.get("switch-on"))
            .expect("is_switch checked above");
        let on = expression(on_node, "switch-on expression")?;
        let cases_node = type_node
            .and_then(|n| n.get("cases"))
            .ok_or_else(|| err(type_line, "switch type requires 'cases'"))?;
        let cases = cases_node
            .as_map()
            .ok_or_else(|| err(cases_node.line, "cases must be a map"))?;
        let mut arms = Vec::new();
        for (key, val) in cases {
            let target = val
                .scalar()
                .ok_or_else(|| err(val.line, "switch case must name a user type"))?;
            let simple = target.rsplit("::").next().unwrap_or(target);
            if !names.contains(simple) {
                return Err(err(val.line, format!("unknown type '{target}'")));
            }
            let key = if key == "_" {
                None
            } else if let Some(value) = parse_int_literal(key) {
                Some(CaseKey::Int(value))
            } else {
                Some(CaseKey::Str(key.clone()))
            };
            arms.push(SwitchArm {
                key,
                type_name: simple.to_string(),
            });
        }
        if arms.is_empty() {
            return Err(err(
                cases_node.line,
                "switch type requires at least one case",
            ));
        }
        Some(Kind::Switch { on, arms })
    } else {
        None
    };

    let terminator = match item.get("terminator") {
        Some(node) if !is_switch => Some(parse_terminator(node)?),
        _ => None,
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
        Some(node) if !is_switch => Some(Count::Expr(expression(node, "size expression")?)),
        _ => None,
    };
    if (is_str || is_bytes) && size_count.is_none() && terminator.is_none() && !repeat_eos {
        return Err(err(
            type_line,
            format!("type '{base}' requires 'size' or 'terminator'"),
        ));
    }

    let encoding = match item.get("encoding") {
        Some(node) => parse_encoding(node)?,
        None => defaults.encoding.clone(),
    };

    let contents = match item.get("contents") {
        Some(node) if !is_switch => Some(parse_contents(node, &encoding)?),
        _ => None,
    };
    let enum_labels = match (prim, item.get("enum")) {
        (Some(_), Some(node)) => {
            let enum_name = node
                .scalar()
                .ok_or_else(|| err(node.line, "enum must be a name"))?;
            let labels = local_enums
                .get(enum_name)
                .or_else(|| root_enums.get(enum_name))
                .ok_or_else(|| err(node.line, format!("unknown enum '{enum_name}'")))?;
            Some(labels.clone())
        }
        _ => None,
    };

    // Validity checks are evaluated against decoded scalar values; on user
    // types, switches and raw byte fields they are ignored.
    let valid = match item.get("valid") {
        Some(node) if prim.is_some() || is_str => Some(parse_valid(node)?),
        _ => None,
    };

    let (kind, count) = if let Some(kind) = switch {
        (kind, repeat_count)
    } else if let Some(p) = prim {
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

    let type_name = if is_switch {
        "switch".to_string()
    } else if prim.is_some() {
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
        repeat_until,
        condition,
        contents,
        enum_labels,
        valid,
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
    let root_enums = match root.get("enums") {
        Some(node) => parse_enums(node)?,
        None => HashMap::new(),
    };

    let types_node = root.get("types");
    let mut names = HashSet::new();
    if let Some(node) = types_node {
        collect_type_names(node, &mut names)?;
    }
    let root_local_enums = HashMap::new();
    let fields = match root.get("seq") {
        Some(node) => compile_seq(node, &defaults, &names, &root_local_enums, &root_enums, 0)?,
        None => Vec::new(),
    };
    let mut types = HashMap::new();
    if let Some(node) = types_node {
        compile_types(node, &defaults, &names, &root_enums, 0, &mut types)?;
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
            Some(TemplateValue::Str("BM".to_string()))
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
            Some(TemplateValue::Str("PNGD".to_string()))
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
        assert_eq!(f("tag").value, Some(TemplateValue::Str("IHDR".to_string())));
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
        assert_eq!(g("tag").value, Some(TemplateValue::Str("IEND".to_string())));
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
            Some(TemplateValue::Str("hi".to_string()))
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

    #[test]
    fn str_decoding_by_encoding() {
        let ksy = "meta:\n  id: enc\nseq:\n  - id: ascii\n    type: str\n    size: 5\n    encoding: ASCII\n  - id: utf8\n    type: str\n    size: 6\n    encoding: UTF-8\n  - id: latin1\n    type: str\n    size: 4\n    encoding: ISO-8859-1\n  - id: utf16\n    type: str\n    size: 4\n    encoding: UTF-16LE\n  - id: odd\n    type: str\n    size: 3\n    encoding: UTF-16BE\n  - id: unknown\n    type: str\n    size: 3\n    encoding: Shift_JIS\n";
        let mut data = Vec::new();
        data.extend_from_slice(b"hello");
        data.extend_from_slice("h\u{e9}llo".as_bytes());
        data.extend_from_slice(b"caf\xE9");
        data.extend_from_slice(b"h\0i\0");
        data.extend_from_slice(&[0x00, b'A', 0x42]);
        data.extend_from_slice(b"abc");
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let field = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(
            field("ascii").value,
            Some(TemplateValue::Str("hello".to_string()))
        );
        assert_eq!(
            field("utf8").value,
            Some(TemplateValue::Str("h\u{e9}llo".to_string()))
        );
        assert_eq!(
            field("latin1").value,
            Some(TemplateValue::Str("caf\u{e9}".to_string()))
        );
        assert_eq!(
            field("utf16").value,
            Some(TemplateValue::Str("hi".to_string()))
        );
        assert_eq!(
            field("odd").value,
            Some(TemplateValue::Str("A\u{FFFD}".to_string()))
        );
        assert_eq!(
            field("unknown").value,
            Some(TemplateValue::Str("abc".to_string()))
        );
        // Unknown encodings are lossy UTF-8 but keep the name visible.
        assert_eq!(field("unknown").type_name, "str (Shift_JIS)");
    }

    #[test]
    fn enum_labels_root_and_type_local() {
        let ksy = "meta:\n  endian: be\nenums:\n  kind:\n    1: header\n    0x49484452: ihdr\n  mode:\n    5: five\nseq:\n  - id: a\n    type: u1\n    enum: kind\n  - id: b\n    type: u1\n    enum: kind\n  - id: magic\n    type: u4\n    enum: kind\n  - id: local\n    type: inner\ntypes:\n  inner:\n    enums:\n      kind:\n        2: body\n    seq:\n      - id: x\n        type: u1\n        enum: kind\n      - id: y\n        type: u1\n        enum: kind\n      - id: z\n        type: u1\n        enum: mode\n";
        let data = [1, 2, 0x49, 0x48, 0x44, 0x52, 2, 7, 5];
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let field = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(field("a").enum_label.as_deref(), Some("header"));
        // 2 is not in the root enum, so no label.
        assert_eq!(field("b").enum_label, None);
        assert_eq!(field("magic").enum_label.as_deref(), Some("ihdr"));
        let inner = field("local");
        assert_eq!(inner.children[0].enum_label.as_deref(), Some("body"));
        assert_eq!(inner.children[1].enum_label, None);
        // Root enums remain visible from a type that has its own enums.
        assert_eq!(inner.children[2].enum_label.as_deref(), Some("five"));
    }

    #[test]
    fn switch_on_int_field_with_default_and_no_match() {
        let ksy = "meta:\n  endian: be\nseq:\n  - id: kind\n    type: u1\n  - id: body\n    type:\n      switch-on: kind\n      cases:\n        1: one\n        0x02: two\n        _: zero\ntypes:\n  one:\n    seq:\n      - id: value\n        type: u1\n  two:\n    seq:\n      - id: value\n        type: u2\n  zero:\n    seq:\n      - id: value\n        type: u1\n";
        let tpl = parse_ksy(ksy).unwrap();

        let one = tpl.apply(&[1, 0xAA]);
        assert!(one.errors.is_empty());
        let body = &one.fields[1];
        assert_eq!(body.type_name, "one");
        assert_eq!(body.len, 1);
        assert_eq!(body.children[0].value, Some(TemplateValue::UInt(0xAA)));

        let two = tpl.apply(&[2, 0x12, 0x34]);
        assert!(two.errors.is_empty());
        let body = &two.fields[1];
        assert_eq!(body.type_name, "two");
        assert_eq!(body.len, 2);
        assert_eq!(body.children[0].value, Some(TemplateValue::UInt(0x1234)));

        let other = tpl.apply(&[3, 0xBB]);
        assert!(other.errors.is_empty());
        assert_eq!(other.fields[1].type_name, "zero");
        assert_eq!(other.fields[1].len, 1);

        let nomatch = "seq:\n  - id: kind\n    type: u1\n  - id: body\n    type:\n      switch-on: kind\n      cases:\n        1: one\ntypes:\n  one:\n    seq:\n      - id: value\n        type: u1\n";
        let tree = parse_ksy(nomatch).unwrap().apply(&[9, 0xAA]);
        let body = &tree.fields[1];
        assert_eq!(body.len, 0);
        assert_eq!(body.value, None);
        assert_eq!(body.error.as_deref(), Some("no case matched for 9"));
        assert!(tree
            .errors
            .iter()
            .any(|e| e.contains("no case matched for 9")));
    }

    #[test]
    fn switch_on_string_field_reads_exact_case_name() {
        let ksy = "meta:\n  endian: be\nseq:\n  - id: tag\n    type: str\n    size: 4\n  - id: body\n    type:\n      switch-on: tag\n      cases:\n        'IHDR': ihdr\n        _: other\ntypes:\n  ihdr:\n    seq:\n      - id: width\n        type: u2\n  other:\n    seq:\n      - id: raw\n        type: u1\n";
        let tpl = parse_ksy(ksy).unwrap();

        let hit = tpl.apply(b"IHDR\x01\x02");
        assert!(hit.errors.is_empty());
        assert_eq!(
            hit.fields[0].value,
            Some(TemplateValue::Str("IHDR".to_string()))
        );
        let body = &hit.fields[1];
        assert_eq!(body.type_name, "ihdr");
        assert_eq!(body.children[0].value, Some(TemplateValue::UInt(0x0102)));

        let miss = tpl.apply(b"IHDX\x99");
        assert!(miss.errors.is_empty());
        assert_eq!(miss.fields[1].type_name, "other");
        assert_eq!(
            miss.fields[1].children[0].value,
            Some(TemplateValue::UInt(0x99))
        );
    }

    #[test]
    fn switch_repeat_expr_and_eos() {
        let repeat_expr = "seq:\n  - id: n\n    type: u1\n  - id: items\n    type:\n      switch-on: n\n      cases:\n        2: pair\n        _: single\n    repeat: expr 2\ntypes:\n  pair:\n    seq:\n      - id: v\n        type: u1\n  single:\n    seq:\n      - id: v\n        type: u1\n";
        let tree = parse_ksy(repeat_expr).unwrap().apply(&[2, 0x11, 0x22]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let items = &tree.fields[1];
        assert_eq!(items.len, 2);
        assert_eq!(items.children.len(), 2);
        assert_eq!(items.children[0].type_name, "pair");
        assert_eq!(items.children[1].type_name, "pair");
        assert_eq!(
            items.children[0].children[0].value,
            Some(TemplateValue::UInt(0x11))
        );
        assert_eq!(
            items.children[1].children[0].value,
            Some(TemplateValue::UInt(0x22))
        );

        let repeat_eos = "seq:\n  - id: items\n    type:\n      switch-on: 1\n      cases:\n        1: one\n    repeat: eos\ntypes:\n  one:\n    seq:\n      - id: v\n        type: u1\n";
        let tree = parse_ksy(repeat_eos).unwrap().apply(&[1, 2, 3]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 3);
        assert_eq!(tree.fields[0].children.len(), 3);
        assert_eq!(
            tree.fields[0].children[2].children[0].value,
            Some(TemplateValue::UInt(3))
        );
    }

    #[test]
    fn contents_pass_and_mismatch() {
        let ksy = "seq:\n  - id: sig\n    type: bytes\n    size: 2\n    contents: 'BM'\n  - id: png\n    type: bytes\n    size: 5\n    contents: [0x89, 'PNG', 0x0D]\n";
        let tpl = parse_ksy(ksy).unwrap();
        let ok = tpl.apply(b"BM\x89PNG\r");
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
        assert!(ok.fields.iter().all(|f| f.error.is_none()));

        let bad = tpl.apply(b"BN\x89PNG\r");
        let sig = &bad.fields[0];
        // The decoded node is kept, only its error is set.
        assert_eq!(sig.value, Some(TemplateValue::Bytes(b"BN".to_vec())));
        assert_eq!(
            sig.error.as_deref(),
            Some("contents mismatch: expected 42 4D, got 42 4E")
        );
    }

    #[test]
    fn png_with_chunk_switch_end_to_end() {
        let ksy = "meta:\n  id: png\n  endian: be\nenums:\n  color_type:\n    0: greyscale\n    2: truecolor\n    6: rgba\nseq:\n  - id: signature\n    type: bytes\n    size: 8\n    contents: [0x89, 'PNG', 0x0D, 0x0A, 0x1A, 0x0A]\n  - id: chunks\n    type: chunk\n    repeat: eos\ntypes:\n  chunk:\n    seq:\n      - id: len\n        type: u4\n      - id: chunk_type\n        type: str\n        size: 4\n      - id: body\n        type:\n          switch-on: chunk_type\n          cases:\n            'IHDR': ihdr_body\n            'IEND': iend_body\n            _: generic_body\n  ihdr_body:\n    seq:\n      - id: width\n        type: u4\n      - id: height\n        type: u4\n      - id: bit_depth\n        type: u1\n      - id: color_type\n        type: u1\n        enum: color_type\n      - id: rest\n        type: bytes\n        size: _parent.len - 10\n  iend_body:\n    seq: []\n  generic_body:\n    seq:\n      - id: data\n        type: bytes\n        size: _parent.len\n";
        let mut data = Vec::new();
        data.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        data.extend_from_slice(&13u32.to_be_bytes());
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&400u32.to_be_bytes());
        data.extend_from_slice(&300u32.to_be_bytes());
        data.extend_from_slice(&[8, 2, 0, 0, 0]);
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(b"IEND");
        assert_eq!(data.len(), 37);

        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 37);
        assert_eq!(tree.fields.len(), 2);

        let sig = &tree.fields[0];
        assert_eq!(sig.name, "signature");
        assert_eq!(sig.len, 8);
        assert!(sig.error.is_none());
        assert_eq!(sig.value, Some(TemplateValue::Bytes(data[..8].to_vec())));

        let chunks = &tree.fields[1];
        assert_eq!(chunks.offset, 8);
        assert_eq!(chunks.len, 29);
        assert_eq!(chunks.children.len(), 2);

        let ihdr = &chunks.children[0];
        assert_eq!(ihdr.offset, 8);
        assert_eq!(ihdr.len, 21);
        assert_eq!(ihdr.children.len(), 3);
        assert_eq!(ihdr.children[0].name, "len");
        assert_eq!(ihdr.children[0].value, Some(TemplateValue::UInt(13)));
        assert_eq!(ihdr.children[1].name, "chunk_type");
        assert_eq!(
            ihdr.children[1].value,
            Some(TemplateValue::Str("IHDR".to_string()))
        );
        let body = &ihdr.children[2];
        assert_eq!(body.name, "body");
        assert_eq!(body.type_name, "ihdr_body");
        assert_eq!(body.offset, 16);
        assert_eq!(body.len, 13);
        assert_eq!(body.children.len(), 5);
        assert_eq!(body.children[0].name, "width");
        assert_eq!(body.children[0].value, Some(TemplateValue::UInt(400)));
        assert_eq!(body.children[1].name, "height");
        assert_eq!(body.children[1].value, Some(TemplateValue::UInt(300)));
        assert_eq!(body.children[2].value, Some(TemplateValue::UInt(8)));
        assert_eq!(body.children[3].name, "color_type");
        assert_eq!(body.children[3].value, Some(TemplateValue::UInt(2)));
        assert_eq!(body.children[3].enum_label.as_deref(), Some("truecolor"));
        assert_eq!(body.children[4].name, "rest");
        assert_eq!(
            body.children[4].value,
            Some(TemplateValue::Bytes(vec![0, 0, 0]))
        );

        let iend = &chunks.children[1];
        assert_eq!(iend.offset, 29);
        assert_eq!(iend.len, 8);
        assert_eq!(iend.children.len(), 3);
        assert_eq!(
            iend.children[1].value,
            Some(TemplateValue::Str("IEND".to_string()))
        );
        let end_body = &iend.children[2];
        assert_eq!(end_body.type_name, "iend_body");
        assert_eq!(end_body.len, 0);
        assert!(end_body.children.is_empty());
    }

    #[test]
    fn index_binds_per_element_in_size_and_if() {
        let ksy = "meta:\n  endian: le\nseq:\n  - id: items\n    type: item\n    repeat: expr 3\ntypes:\n  item:\n    seq:\n      - id: data\n        type: bytes\n        size: _index + 1\n      - id: extra\n        type: u1\n        if: _index == 1\n";
        let data = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x11];
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 7);
        let items = &tree.fields[0];
        assert_eq!(items.children.len(), 3);
        assert_eq!(items.children[0].name, "items[0]");

        let first = &items.children[0];
        assert_eq!(first.offset, 0);
        assert_eq!(first.len, 1);
        assert_eq!(first.children.len(), 1);
        assert_eq!(first.children[0].len, 1);
        assert_eq!(
            first.children[0].value,
            Some(TemplateValue::Bytes(vec![0xAA]))
        );

        let second = &items.children[1];
        assert_eq!(second.offset, 1);
        assert_eq!(second.len, 3);
        assert_eq!(second.children.len(), 2);
        assert_eq!(
            second.children[0].value,
            Some(TemplateValue::Bytes(vec![0xBB, 0xCC]))
        );
        assert_eq!(second.children[1].name, "extra");
        assert_eq!(second.children[1].offset, 3);
        assert_eq!(second.children[1].value, Some(TemplateValue::UInt(0xDD)));

        let third = &items.children[2];
        assert_eq!(third.offset, 4);
        assert_eq!(third.len, 3);
        assert_eq!(third.children.len(), 1);
        assert_eq!(
            third.children[0].value,
            Some(TemplateValue::Bytes(vec![0xEE, 0xFF, 0x11]))
        );
    }

    #[test]
    fn repeat_until_int_includes_terminator() {
        let ksy = "seq:\n  - id: marker\n    type: u1\n  - id: values\n    type: u1\n    repeat: until _ == 0\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[0xAA, 5, 0, 9]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 3);
        let values = &tree.fields[1];
        assert_eq!(values.offset, 1);
        assert_eq!(values.children.len(), 2);
        assert_eq!(values.children[0].name, "values[0]");
        assert_eq!(values.children[0].offset, 1);
        assert_eq!(values.children[0].value, Some(TemplateValue::UInt(5)));
        assert_eq!(values.children[1].value, Some(TemplateValue::UInt(0)));
        assert_eq!(values.len, 2);
    }

    #[test]
    fn repeat_until_condition_can_use_index() {
        let ksy = "seq:\n  - id: values\n    type: u1\n    repeat: until _index == 2\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[7, 8, 9, 10]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let values = &tree.fields[0];
        assert_eq!(values.children.len(), 3);
        assert_eq!(values.children[2].name, "values[2]");
        assert_eq!(values.children[2].value, Some(TemplateValue::UInt(9)));
        assert_eq!(tree.consumed, 3);
    }

    #[test]
    fn repeat_until_value_does_not_leak_out_of_element_scope() {
        let ksy = "seq:\n  - id: values\n    type: u1\n    repeat: until _ == 0\n  - id: after\n    type: u1\n    if: _ == 0\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[0, 0x99]);
        assert!(
            tree.errors
                .iter()
                .any(|e| e.contains("unknown identifier '_'")),
            "{:?}",
            tree.errors
        );
    }

    #[test]
    fn repeat_until_never_true_stops_at_eof_with_partial_element() {
        let ksy = "seq:\n  - id: words\n    type: u2\n    repeat: until _ == 0xFFFF\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[0x01, 0x00, 0x02, 0x00, 0x03]);
        let words = &tree.fields[0];
        assert_eq!(words.children.len(), 3);
        assert_eq!(words.children[0].value, Some(TemplateValue::UInt(1)));
        assert_eq!(words.children[1].value, Some(TemplateValue::UInt(2)));
        let partial = &words.children[2];
        assert_eq!(partial.value, None);
        assert!(
            partial
                .error
                .as_deref()
                .is_some_and(|e| e.contains("out of bounds")),
            "{:?}",
            partial.error
        );
        assert_eq!(words.len, 4);
        assert!(tree.errors.iter().any(|e| e.contains("out of bounds")));
    }

    #[test]
    fn repeat_until_string_sentinel() {
        let ksy = "seq:\n  - id: tags\n    type: str\n    terminator: 0\n    repeat: until _ == \"END\"\n  - id: tail\n    type: u1\n";
        let tree = parse_ksy(ksy).unwrap().apply(b"AB\0CD\0END\0\x7F");
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let tags = &tree.fields[0];
        assert_eq!(tags.children.len(), 3);
        assert_eq!(
            tags.children[0].value,
            Some(TemplateValue::Str("AB".to_string()))
        );
        assert_eq!(
            tags.children[1].value,
            Some(TemplateValue::Str("CD".to_string()))
        );
        assert_eq!(
            tags.children[2].value,
            Some(TemplateValue::Str("END".to_string()))
        );
        assert_eq!(tags.len, 10);
        assert_eq!(tree.fields[1].name, "tail");
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(0x7F)));
        assert_eq!(tree.consumed, 11);
    }

    #[test]
    fn repeat_until_on_user_type_is_rejected() {
        let ksy = "seq:\n  - id: items\n    type: item\n    repeat: until true\ntypes:\n  item:\n    seq:\n      - id: v\n        type: u1\n";
        let err = parse_ksy(ksy).unwrap_err();
        assert_eq!(err.line, 4, "error: {err}");
        assert_eq!(
            err.message,
            "repeat: until on user types is not supported yet"
        );
    }

    #[test]
    fn valid_exact_and_range_checks() {
        let ksy = "seq:\n  - id: exact\n    type: u1\n    valid: 5\n  - id: ranged\n    type: u2\n    valid:\n      min: 1\n      max: 100\n  - id: tag\n    type: str\n    size: 3\n    valid: 'END'\n";
        let tpl = parse_ksy(ksy).unwrap();

        let ok = tpl.apply(b"\x05\x32\x00END");
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
        assert!(ok.fields.iter().all(|f| f.error.is_none()));

        let bad = tpl.apply(b"\x07\x2C\x01BAD");
        assert!(bad.errors.is_empty(), "{:?}", bad.errors);
        let exact = &bad.fields[0];
        // The decoded node is kept; only its error is set.
        assert_eq!(exact.value, Some(TemplateValue::UInt(7)));
        assert_eq!(
            exact.error.as_deref(),
            Some("validity check failed: expected 5, got 7")
        );
        let ranged = &bad.fields[1];
        assert_eq!(ranged.value, Some(TemplateValue::UInt(300)));
        assert_eq!(
            ranged.error.as_deref(),
            Some("validity check failed: expected 1..100, got 300")
        );
        let tag = &bad.fields[2];
        assert_eq!(tag.value, Some(TemplateValue::Str("BAD".to_string())));
        assert_eq!(
            tag.error.as_deref(),
            Some("validity check failed: expected \"END\", got \"BAD\"")
        );
    }

    #[test]
    fn valid_open_ranges_and_type_mismatch() {
        let open = "seq:\n  - id: low\n    type: u1\n    valid:\n      min: 10\n  - id: high\n    type: u1\n    valid:\n      max: 10\n";
        let ok = parse_ksy(open).unwrap().apply(&[10, 10]);
        assert!(ok.fields.iter().all(|f| f.error.is_none()));
        let bad = parse_ksy(open).unwrap().apply(&[9, 11]);
        assert_eq!(
            bad.fields[0].error.as_deref(),
            Some("validity check failed: expected >= 10, got 9")
        );
        assert_eq!(
            bad.fields[1].error.as_deref(),
            Some("validity check failed: expected <= 10, got 11")
        );

        // A check for the wrong type is a node error, not a panic.
        let mismatch = "seq:\n  - id: s\n    type: str\n    size: 3\n    valid: 5\n";
        let tree = parse_ksy(mismatch).unwrap().apply(b"abc");
        assert_eq!(
            tree.fields[0].error.as_deref(),
            Some("validity check failed: expected integer 5, got string \"abc\"")
        );
        assert!(tree.errors.is_empty());
    }

    #[test]
    fn malformed_valid_reports_its_line() {
        let no_bounds = "seq:\n  - id: a\n    type: u1\n    valid:\n      any-of: [1, 2]\n";
        let err = parse_ksy(no_bounds).unwrap_err();
        // The map node reports its first entry's line.
        assert_eq!(err.line, 5);
        assert!(err.message.contains("'min' and/or 'max'"), "{err}");

        let bad_bound = "seq:\n  - id: a\n    type: u1\n    valid:\n      min: low\n";
        let err = parse_ksy(bad_bound).unwrap_err();
        assert_eq!(err.line, 5);
        assert!(err.message.contains("not a number"), "{err}");
    }
}
