//! Kaitai Struct `.ksy` front-end for the template engine.
//!
//! A deliberately small, hand-written YAML subset (indentation-based maps and
//! lists, `- key: value` list items, flow lists/maps, quoted and plain
//! multi-line scalars, block scalars, integers, booleans and `#` comments) is
//! compiled into the same [`Template`] AST the line-oriented DSL produces, so
//! decoding, node names and partial-tree-on-OOB behaviour are shared. No new
//! dependencies are required.
//!
//! Supported: `meta.id`, `meta.endian` (scalar or `{ default: ... }`),
//! `meta.encoding`, `meta.bit-endian`; root and per-type `enums` (scalar or
//! `{ id: ... }` labels); `seq` entries with `id`, `type` (`u1..u8`,
//! `s1..s8`, `f4`/`f8`, `b1..b64`, `str`, `strz`, `bytes` or a user type),
//! `type: { switch-on: ..., cases: ... }`, `size`, `size-eos`, `terminator`,
//! `encoding`, `contents` (int/string byte prefixes), `enum`,
//! `repeat: expr|eos|until` with both inline expressions and the separate
//! `repeat-expr`/`repeat-until` keys, and `if`; nested `types` with the same
//! entry keys; `instances` with `value`, `pos`, `io`, `type`, `size`,
//! `repeat` and `if` (lazy Kaitai semantics: stored unevaluated in the
//! declaring scope, resolved on first reference or when decoded
//! dependencies unblock them, cached thereafter, cycles reported as
//! errors; appended as nodes once resolved). `pos:` is relative to the
//! instance's stream: its
//! `io:` handle (`chunk.data_slot._io`, `_root._io`) when given, otherwise
//! the current substream `_io`. Nested types may reuse a simple name
//! under different parents (`chunk::slot` vs `other::slot`).
//!
//! A field without a `type` is `bytes` when it has `size`/`contents`, `str`
//! when it only has a `terminator`, and `u1` otherwise. `size:` on a user type
//! (and `size-eos: true`) decodes it as a bounded substream: `_io.size`,
//! `_io.pos` and `_io.eof` inside are relative to that substream, and a
//! repeated `eos` type stops at its limit.
//!
//! Bit fields (`b1..b64`) share one byte cursor per scope; bit order follows
//! `meta.bit-endian` (Kaitai defaults to big-endian bits). `repeat: expr` on
//! `str`/`bytes` yields one child node per element, and `repeat: until` works
//! on user types too, binding `_` to a struct so `_.field` conditions work.
//! Switch cases may target primitive, bit, `str`/`strz` and `bytes` types.
//! `valid: <value>` is an exact-match check and `valid: { min: ..., max: ... }`
//! a numeric range (non-literal bounds and other keys such as `any-of` or
//! `expr` are ignored). `enum_name::member` references in expressions and
//! switch case keys are resolved to their numeric values.
//!
//! Expressions use the subset in [`crate::expr`] (`_root`/`_parent`/`this`,
//! `_io.size/pos/eof`, member access, `to_s`/`to_i`/`length`, list literals
//! and indexing; float literals (`0.0001`, `1.0e-5`) with int/float
//! promotion, and string concatenation with `+`). Text is decoded for ASCII, UTF-8, Latin-1 and UTF-16LE/BE;
//! other encodings fall back to lossy UTF-8 with the name kept on the node.
//!
//! `meta.imports` are merged with [`parse_ksy_with_imports`] /
//! [`parse_ksy_from_file`] (plain [`parse_ksy`] keeps the old deferral:
//! unresolved imported names become decode-time errors). User types may
//! declare positional `params:` passed as `type: foo(bar)` arguments,
//! evaluated in the caller scope; `_sizeof(x)` and `x._sizeof` give the
//! decoded byte length of a previously decoded field. Switch cases may
//! target primitive types (`true: u2`).
//!
//! Deferred deliberately: `process` (no decompression available); `meta.endian`
//! switches; `select` types; anchors/tags; `io:` handles using casts
//! (`as<T>`) — those instances are skipped. Unknown
//! keys are ignored rather than rejected, and an instance whose `value`
//! expression cannot be compiled becomes an error node without failing the
//! template.

use crate::expr::{parse_expr, Expr};
use crate::inspector::Endian;
use crate::template::{
    CaseKey, Count, FieldSpec, Kind, ParamDef, Prim, StrEnc, SwitchArm, Template, TemplateError,
    TypeDef, ValidCheck, ValidValue,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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
    let mut depth = 0i32;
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
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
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
    if t.starts_with('{') {
        // Flow map: {switch-on: x, cases: {1: a}}
        let inner = t[1..]
            .strip_suffix('}')
            .ok_or_else(|| err(line, "unterminated inline map"))?
            .trim();
        let mut entries = Vec::new();
        if !inner.is_empty() {
            for part in split_flow_items(inner) {
                if part.is_empty() {
                    continue;
                }
                let (key, value_text) = split_kv(part, line)?;
                entries.push((key, parse_scalar(value_text, line)?));
            }
        }
        return Ok(YNode {
            line,
            kind: YKind::Map(entries),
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
                // A YAML plain multi-line scalar (`doc:` without `|`) has
                // indented text that is not a key and not a list item.
                if !looks_like_entry(&lines[*idx].text, lines[*idx].no) {
                    let mut text = String::new();
                    while *idx < lines.len() && lines[*idx].indent >= child_indent {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(&lines[*idx].text);
                        *idx += 1;
                    }
                    YNode {
                        line: entry_line,
                        kind: YKind::Scalar(text),
                    }
                } else {
                    parse_block(lines, idx, child_indent)?
                }
            } else {
                YNode {
                    line: entry_line,
                    kind: YKind::Null,
                }
            }
        } else if value_text.starts_with('|') || value_text.starts_with('>') {
            // Block scalar: keep the body so multi-line `if:` / `value:`
            // expressions work; `doc:` simply ignores the captured text.
            let literal = value_text.starts_with('|');
            let mut body = String::new();
            while *idx < lines.len() && lines[*idx].indent > indent {
                if !body.is_empty() {
                    body.push(if literal { '\n' } else { ' ' });
                }
                body.push_str(&lines[*idx].text);
                *idx += 1;
            }
            YNode {
                line: entry_line,
                kind: YKind::Scalar(body),
            }
        } else {
            let mut node = parse_scalar(value_text, entry_line)?;
            // Fold a plain scalar continued on more-indented lines (common for
            // long `value:` expressions and `if:` conditions).
            if !value_text.starts_with(['"', '\'', '[', '{']) {
                if let YKind::Scalar(text) = &mut node.kind {
                    while *idx < lines.len()
                        && lines[*idx].indent > indent
                        && !looks_like_entry(&lines[*idx].text, lines[*idx].no)
                    {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(&lines[*idx].text);
                        *idx += 1;
                    }
                }
            }
            node
        };
        entries.push((key, value));
    }
    Ok(YNode {
        line,
        kind: YKind::Map(entries),
    })
}

fn looks_like_entry(text: &str, _line: usize) -> bool {
    if text == "-" || text.starts_with("- ") {
        return true;
    }
    // Quoted keys may contain spaces or colons ('fmt ', 'a:b').
    if text.starts_with('\'') || text.starts_with('"') {
        let quote = text.chars().next().unwrap();
        let rest = &text[1..];
        let mut escaped = false;
        for (i, c) in rest.char_indices() {
            if quote == '"' && escaped {
                escaped = false;
                continue;
            }
            if quote == '"' && c == '\\' {
                escaped = true;
                continue;
            }
            if c == quote {
                return rest[i + 1..].trim_start().starts_with(':');
            }
        }
        return false;
    }
    match text.split_once(':') {
        // A map key cannot contain whitespace or another colon; this keeps
        // continuation lines like "or foo == bar::baz" out of the key path.
        Some((key, _)) => {
            let key = key.trim();
            !key.is_empty() && !key.contains([' ', '\t', ':'])
        }
        None => false,
    }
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
    if ty == "bool" {
        return Some(Prim::Bool);
    }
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

/// Kaitai bit-sized unsigned integers: b1..b64.
fn parse_bits(ty: &str) -> Option<usize> {
    let rest = ty.strip_prefix('b')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = rest.parse::<usize>().ok()?;
    (1..=64).contains(&n).then_some(n)
}

/// Look up an `enum_name::member` reference in the type-local enum first and
/// then in the root enums.
fn enum_member(
    local: &HashMap<String, EnumMap>,
    root: &HashMap<String, EnumMap>,
    name: &str,
    member: &str,
) -> Option<i128> {
    let map = local.get(name).or_else(|| root.get(name))?;
    map.iter()
        .find(|(_, label)| label.as_str() == member)
        .map(|(value, _)| *value)
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Replace `enum_name::member` references with their numeric value so the
/// plain expression parser can handle `.ksy` expressions such as
/// `block_type == block_type::end_of_file`.
fn resolve_enum_refs(
    src: &str,
    local: &HashMap<String, EnumMap>,
    root: &HashMap<String, EnumMap>,
) -> String {
    let mut out = String::with_capacity(src.len());
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && is_word_char(chars[i]) {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j + 1 < chars.len() && chars[j] == ':' && chars[j + 1] == ':' {
                let mut k = j + 2;
                while k < chars.len() && chars[k].is_whitespace() {
                    k += 1;
                }
                let astart = k;
                while k < chars.len() && is_word_char(chars[k]) {
                    k += 1;
                }
                if k > astart {
                    let member: String = chars[astart..k].iter().collect();
                    if let Some(value) = enum_member(local, root, &name, &member) {
                        out.push_str(&value.to_string());
                        i = k;
                        continue;
                    }
                }
            }
            out.push_str(&name);
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Compile an expression after resolving `enum::member` references.
fn expression_enums(
    node: &YNode,
    context: &str,
    local: &HashMap<String, EnumMap>,
    root: &HashMap<String, EnumMap>,
) -> Result<Expr, TemplateError> {
    let src = node
        .scalar()
        .ok_or_else(|| err(node.line, format!("{context} must be an expression string")))?;
    let resolved = resolve_enum_refs(src, local, root);
    parse_expr(&resolved).map_err(|e| err(node.line, format!("invalid {context} '{src}': {e}")))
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
    prefix: &str,
    names: &mut HashSet<String>,
) -> Result<(), TemplateError> {
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "types must be a map"))?;
    for (name, def) in map {
        if !is_ident(name) {
            return Err(err(def.line, format!("invalid type name '{name}'")));
        }
        // Nested types live in their parent's namespace (`chunk::slot`);
        // only a duplicate within the same namespace is an error. The
        // simple name is also registered as a first-wins alias.
        let qualified = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}::{name}")
        };
        if !names.insert(qualified.clone()) {
            return Err(err(def.line, format!("duplicate type name '{qualified}'")));
        }
        names.insert(name.clone());
        if let Some(nested) = def.get("types") {
            collect_type_names(nested, &qualified, names)?;
        }
    }
    Ok(())
}

/// Resolve a type reference as written (`slot`, `riff::chunk`) to a
/// registry key: a scope-local nested type (`chunk::slot`) wins, then the
/// reference as written, then its last segment (imported top-level types).
fn resolve_type_key(scope: &str, ty_base: &str, names: &HashSet<String>) -> String {
    resolve_key(scope, ty_base, |k| names.contains(k))
}

fn resolve_key(scope: &str, ty_base: &str, contains: impl Fn(&str) -> bool) -> String {
    let last = ty_base.rsplit("::").next().unwrap_or(ty_base);
    if ty_base.contains("::") {
        if contains(ty_base) {
            return ty_base.to_string();
        }
        if !scope.is_empty() {
            let qualified = format!("{scope}::{ty_base}");
            if contains(&qualified) {
                return qualified;
            }
            let nested = format!("{scope}::{last}");
            if contains(&nested) {
                return nested;
            }
        }
        last.to_string()
    } else {
        if !scope.is_empty() {
            let qualified = format!("{scope}::{ty_base}");
            if contains(&qualified) {
                return qualified;
            }
        }
        ty_base.to_string()
    }
}

fn prim_byte_size(ty: &str) -> Option<u64> {
    let (base, _) = split_field_endian(ty, Endian::Little);
    match parse_prim(base) {
        Some(Prim::UInt(n) | Prim::Int(n) | Prim::Float(n)) => Some(n as u64),
        Some(Prim::Bool) => Some(1),
        None => None,
    }
}

/// Collect the declared params: of every type (including nested ones),
/// keyed by qualified type name (with a first-wins simple-name alias).
fn collect_params(
    node: &YNode,
    prefix: &str,
    out: &mut HashMap<String, Vec<ParamDef>>,
) -> Result<(), TemplateError> {
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "types must be a map"))?;
    for (name, def) in map {
        let mut params = Vec::new();
        if let Some(pnode) = def.get("params") {
            let items = pnode.as_list().ok_or_else(|| {
                err(pnode.line, format!("params of type '{name}' must be a list"))
            })?;
            let mut seen = HashSet::new();
            for item in items {
                let id_node = item
                    .get("id")
                    .ok_or_else(|| err(item.line, format!("param of type '{name}' is missing 'id'")))?;
                let id = id_node
                    .scalar()
                    .ok_or_else(|| err(id_node.line, "param id must be a string"))?;
                if !is_ident(id) {
                    return Err(err(id_node.line, format!("invalid param name '{id}'")));
                }
                if !seen.insert(id.to_string()) {
                    return Err(err(
                        id_node.line,
                        format!("duplicate param name '{id}' in type '{name}'"),
                    ));
                }
                let size = item.get("type").and_then(|t| t.scalar()).and_then(prim_byte_size);
                params.push(ParamDef {
                    name: id.to_string(),
                    size,
                });
            }
        }
        let qualified = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}::{name}")
        };
        out.entry(name.clone()).or_insert_with(|| params.clone());
        out.insert(qualified.clone(), params);
        if let Some(nested) = def.get("types") {
            collect_params(nested, &qualified, out)?;
        }
    }
    Ok(())
}

/// Split a type-argument list body on top-level commas (nesting and quotes
/// respected), e.g. `a, f(b, c), [1, 2]`.
fn split_top_level_args(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0;
    for (i, c) in inner.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(inner[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(inner[start..].trim().to_string());
    out
}

/// Split a KS type reference `foo::bar(arg1, arg2)` into its base name and
/// raw argument sources. Plain names return no arguments.
fn split_type_args(ty: &str, line: usize) -> Result<(String, Vec<String>), TemplateError> {
    let ty = ty.trim();
    let Some(open) = ty.find('(') else {
        return Ok((ty.to_string(), Vec::new()));
    };
    if !ty.ends_with(')') {
        return Err(err(line, format!("malformed type arguments in '{ty}'")));
    }
    let base = ty[..open].trim();
    if base.is_empty() {
        return Err(err(line, format!("malformed type arguments in '{ty}'")));
    }
    let inner = &ty[open + 1..ty.len() - 1];
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in inner.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 {
                    return Err(err(line, format!("malformed type arguments in '{ty}'")));
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(err(line, format!("malformed type arguments in '{ty}'")));
    }
    let args = if inner.trim().is_empty() {
        Vec::new()
    } else {
        split_top_level_args(inner)
    };
    Ok((base.to_string(), args))
}

/// Reject positional arguments whose count differs from the callee's
/// declared params:. Types not in the map are unknown or come from
/// unresolved imports, where the arity check is deferred/skipped.
fn check_type_arity(
    defaults: &Defaults,
    scope: &str,
    ty_base: &str,
    argc: usize,
    line: usize,
    whole: &str,
) -> Result<(), TemplateError> {
    let simple = resolve_key(scope, ty_base, |k| defaults.type_params.contains_key(k));
    if let Some(params) = defaults.type_params.get(&simple) {
        if params.len() != argc {
            return Err(err(
                line,
                format!(
                    "type '{whole}' expects {} type argument{}, got {}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    argc
                ),
            ));
        }
    }
    Ok(())
}

/// Compile type-argument sources (enum refs resolved) into expressions.
fn compile_type_arg_exprs(
    srcs: &[String],
    line: usize,
    local: &HashMap<String, EnumMap>,
    root: &HashMap<String, EnumMap>,
) -> Result<Vec<Expr>, TemplateError> {
    let mut out = Vec::with_capacity(srcs.len());
    for src in srcs {
        let resolved = resolve_enum_refs(src, local, root);
        out.push(parse_expr(&resolved).map_err(|e| {
            err(line, format!("invalid type argument '{src}': {e}"))
        })?);
    }
    Ok(out)
}
struct Defaults {
    endian: Endian,
    bit_endian: Endian,
    encoding: StrEnc,
    /// True when meta.imports declares external types: unresolved type names
    /// may come from those imports, so defer the error to decode time.
    imports: bool,
    /// Declared params: of every known type (own + imported), by simple name.
    type_params: HashMap<String, Vec<ParamDef>>,
}

/// Value-to-label maps of one enum; keys are the numeric values.
type EnumMap = HashMap<i128, String>;

fn parse_int_literal(raw: &str) -> Option<i128> {
    let t = raw.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i128::from_str_radix(&hex.replace('_', ""), 16).ok();
    }
    t.replace('_', "").parse::<i128>().ok()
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
            // Kaitai allows either a bare label or a map with an `id:` key
            // (and docs); only the id is needed for a label.
            let text = match &label.kind {
                YKind::Scalar(s) => s.clone(),
                YKind::Map(_) => match label.get("id").and_then(|n| n.scalar()) {
                    Some(id) => id.to_string(),
                    None => continue,
                },
                _ => return Err(err(label.line, "enum label must be a string or map")),
            };
            values.insert(value, text);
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

/// A bound that is an expression rather than a literal is not evaluated here;
/// returning None drops that side of the range instead of rejecting the file.
fn parse_valid_bound(node: &YNode) -> Result<Option<ValidValue>, TemplateError> {
    match parse_valid_scalar(node)? {
        ValidValue::Str(_) => Ok(None),
        value => Ok(Some(value)),
    }
}

/// Compile a `valid:` node: a scalar is an exact-match check, a map yields a
/// numeric range from `min`/`max`. Other Kaitai validity keys (`in`,
/// `any-of`, ...) are ignored.
fn parse_valid(node: &YNode) -> Result<Option<ValidCheck>, TemplateError> {
    let Some(entries) = node.as_map() else {
        return Ok(Some(ValidCheck::Exact(parse_valid_scalar(node)?)));
    };
    let mut min = None;
    let mut max = None;
    for (key, value) in entries {
        match key.as_str() {
            "min" => min = parse_valid_bound(value)?,
            "max" => max = parse_valid_bound(value)?,
            // any-of, in-enum, expr and friends are not implemented; ignore
            // the check instead of rejecting a real-world template.
            _ => {}
        }
    }
    if min.is_none() && max.is_none() {
        return Ok(None);
    }
    Ok(Some(ValidCheck::Range { min, max }))
}

fn compile_types(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    root_enums: &HashMap<String, EnumMap>,
    depth: usize,
    prefix: &str,
    out: &mut HashMap<String, TypeDef>,
) -> Result<(), TemplateError> {
    if depth >= 32 {
        return Err(err(node.line, "nested types are too deeply nested"));
    }
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "types must be a map"))?;
    for (name, def) in map {
        let qualified = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}::{name}")
        };
        let local_enums = match def.get("enums") {
            Some(node) => parse_enums(node)?,
            None => HashMap::new(),
        };
        let fields = match def.get("seq") {
            Some(seq) => compile_seq(seq, defaults, names, &local_enums, root_enums, depth, &qualified)?,
            None => Vec::new(),
        };
        let instances = match def.get("instances") {
            Some(node) => {
                compile_instances(node, defaults, names, &local_enums, root_enums, depth, &qualified)?
            }
            None => Vec::new(),
        };
        let params = defaults
            .type_params
            .get(&qualified)
            .or_else(|| defaults.type_params.get(name))
            .cloned()
            .unwrap_or_default();
        let defn = TypeDef {
            fields,
            instances,
            params,
            is_union: false,
        };
        out.entry(name.clone()).or_insert_with(|| defn.clone());
        out.insert(qualified.clone(), defn);
        if let Some(nested) = def.get("types") {
            compile_types(nested, defaults, names, root_enums, depth + 1, &qualified, out)?;
        }
    }
    Ok(())
}

/// Compile a scope's `instances:` map. Instances whose `io:` handle uses
/// syntax this engine cannot resolve (casts like `as<T>`, computed handles)
/// are skipped so the rest of the template still decodes.
fn compile_instances(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    local_enums: &HashMap<String, EnumMap>,
    root_enums: &HashMap<String, EnumMap>,
    depth: usize,
    scope: &str,
) -> Result<Vec<FieldSpec>, TemplateError> {
    let map = node
        .as_map()
        .ok_or_else(|| err(node.line, "instances must be a map"))?;
    let mut out = Vec::new();
    for (name, def) in map {
        if let Some(io_node) = def.get("io") {
            let ok = io_node
                .scalar()
                .is_some_and(|src| io_source_parseable(src));
            if !ok {
                continue;
            }
        }
        if !is_ident(name) {
            continue;
        }
        out.push(compile_instance(
            name,
            def,
            defaults,
            names,
            local_enums,
            root_enums,
            depth,
            scope,
        )?);
    }
    Ok(out)
}

/// Whether an instance `io:` source is a handle this engine resolves at
/// eval time: a plain member path ending in `._io` (or `_io` itself).
/// Casts/computed handles are rejected (the instance is skipped).
fn io_source_parseable(src: &str) -> bool {
    let s = src.trim();
    if s.contains('<') {
        return false;
    }
    if s == "_io" {
        return true;
    }
    match s.strip_suffix("._io") {
        Some(prefix) => parse_expr(prefix.trim()).is_ok(),
        None => false,
    }
}

fn compile_instance(
    name: &str,
    item: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    local_enums: &HashMap<String, EnumMap>,
    root_enums: &HashMap<String, EnumMap>,
    depth: usize,
    scope: &str,
) -> Result<FieldSpec, TemplateError> {
    let line = item.line;
    let io_src = item
        .get("io")
        .and_then(|n| n.scalar())
        .map(|s| s.trim().to_string());
    if let Some(value_node) = item.get("value") {
        let expr = match expression_enums(value_node, "instance value", local_enums, root_enums) {
            Ok(expr) => expr,
            Err(error) => {
                return Ok(FieldSpec {
                    name: name.to_string(),
                    type_name: "instance".to_string(),
                    kind: Kind::Unsupported(error.to_string()),
                    count: None,
                    repeat_count: None,
                    repeat_eos: false,
                    repeat_until: None,
                    repeat_while: None,
                    condition: None,
                    size: None,
                    pos: None,
                    io: io_src.clone(),
                    type_params: Vec::new(),
                    contents: None,
                    enum_labels: None,
                    valid: None,
                    place: None,
            overlay: false,
                    transform: None,
                    pointer: None,
                    line,
                });
            }
        };
        let condition = match item.get("if") {
            Some(node) => Some(expression_enums(node, "if expression", local_enums, root_enums)?),
            None => None,
        };
        let enum_labels = match item.get("enum") {
            Some(node) => {
                let enum_name = node
                    .scalar()
                    .ok_or_else(|| err(node.line, "enum must be a name"))?;
                local_enums
                    .get(enum_name)
                    .or_else(|| root_enums.get(enum_name))
                    .cloned()
            }
            None => None,
        };
        return Ok(FieldSpec {
            name: name.to_string(),
            type_name: "instance".to_string(),
            kind: Kind::Value(expr),
            count: None,
            repeat_count: None,
            repeat_eos: false,
            repeat_until: None,
            repeat_while: None,
            condition,
            size: None,
            pos: None,
            io: io_src.clone(),
            type_params: Vec::new(),
            contents: None,
            enum_labels,
            valid: None,
            place: None,
            overlay: false,
            transform: None,
            pointer: None,
            line,
        });
    }
    // Typed instance: reuse the seq compiler with a synthesized `id:` and drop
    // instance-only keys. `pos:` is applied afterwards.
    let mut entries = vec![(
        String::from("id"),
        YNode {
            line,
            kind: YKind::Scalar(name.to_string()),
        },
    )];
    if let Some(map) = item.as_map() {
        for (key, value) in map {
            if matches!(key.as_str(), "pos" | "io" | "value") {
                continue;
            }
            entries.push((key.clone(), value.clone()));
        }
    }
    let synthetic = YNode {
        line,
        kind: YKind::Map(entries),
    };
    let mut spec = compile_field(&synthetic, defaults, names, local_enums, root_enums, depth, scope)?;
    if let Some(pos) = item.get("pos") {
        spec.pos = Some(expression_enums(pos, "instance pos", local_enums, root_enums)?);
    }
    spec.io = io_src;
    Ok(spec)
}

fn compile_seq(
    node: &YNode,
    defaults: &Defaults,
    names: &HashSet<String>,
    local_enums: &HashMap<String, EnumMap>,
    root_enums: &HashMap<String, EnumMap>,
    depth: usize,
    scope: &str,
) -> Result<Vec<FieldSpec>, TemplateError> {
    let items = node
        .as_list()
        .ok_or_else(|| err(node.line, "seq must be a list"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let spec = compile_field(item, defaults, names, local_enums, root_enums, depth, scope)?;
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
    scope: &str,
) -> Result<FieldSpec, TemplateError> {
    let line = item.line;
    if item.as_map().is_none() {
        return Err(err(line, "seq entry must be a map with an 'id'"));
    }
    // Kaitai allows id-less seq entries (e.g. a zero-size placeholder);
    // give them a synthesized unique name so the entry still decodes.
    let name: String = match item.get("id") {
        Some(id_node) => {
            let name = id_node
                .scalar()
                .ok_or_else(|| err(id_node.line, "field id must be a string"))?;
            if !is_ident(name) {
                return Err(err(id_node.line, format!("invalid field name '{name}'")));
            }
            name.to_string()
        }
        None => format!("_unnamed_{line}"),
    };
    let name = name.as_str();

    let type_node = item.get("type");
    let is_switch = type_node.is_some_and(|n| n.get("switch-on").is_some());
    let explicit_ty = type_node
        .and_then(|n| n.scalar())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_size = item.get("size").is_some() || item.get("size-eos").is_some();
    // Kaitai infers bytes for a sized field without a type (and for contents
    // magic), and a terminated field without a type is text.
    let ty = if is_switch {
        String::new()
    } else if let Some(ty) = explicit_ty {
        ty.to_string()
    } else if has_size || item.get("contents").is_some() {
        "bytes".to_string()
    } else if item.get("terminator").is_some() {
        "str".to_string()
    } else {
        "u1".to_string()
    };
    let type_line = type_node.map_or(line, |n| n.line);
    // Positional type arguments: `type: foo(bar)` splits into base + args.
    let (ty_base, type_arg_srcs) = split_type_args(&ty, type_line)?;
    // Nested/imported references resolve scope-locally first
    // (`slot` inside `chunk` -> `chunk::slot`), else by last segment.
    let simple_type = resolve_type_key(scope, &ty_base, names);

    let (base, field_endian) = split_field_endian(&ty_base, defaults.endian);
    let prim = parse_prim(base);
    let bits = if is_switch { None } else { parse_bits(&ty_base) };
    let is_str = matches!(base, "str" | "strz");
    let is_bytes = base == "bytes";
    if !is_switch
        && bits.is_none()
        && prim.is_none()
        && !is_str
        && !is_bytes
        && !names.contains(&simple_type)
        && !defaults.imports
    {
        return Err(err(type_line, format!("unknown type '{ty_base}'")));
    }
    if !is_switch && !type_arg_srcs.is_empty() && (prim.is_some() || bits.is_some() || is_str || is_bytes) {
        return Err(err(
            type_line,
            format!("type '{ty_base}' does not take type arguments"),
        ));
    }
    if !is_switch {
        check_type_arity(defaults, scope, &ty_base, type_arg_srcs.len(), type_line, &ty)?;
    }
    let type_params = if is_switch {
        Vec::new()
    } else {
        compile_type_arg_exprs(&type_arg_srcs, type_line, local_enums, root_enums)?
    };

    let repeat_node = item.get("repeat");
    let repeat = repeat_node.and_then(|n| n.scalar()).map(str::trim);
    let mut repeat_eos = false;
    let mut repeat_count = None;
    let mut repeat_until = None;
    match repeat {
        None => {}
        Some("eos") => repeat_eos = true,
        Some(r) if r.starts_with("expr") => {
            let inline = r.strip_prefix("expr").unwrap().trim();
            let expr = if inline.is_empty() {
                let node = item.get("repeat-expr").ok_or_else(|| {
                    err(
                        repeat_node.map_or(line, |n| n.line),
                        "repeat: expr requires 'repeat-expr'",
                    )
                })?;
                expression_enums(node, "repeat expression", local_enums, root_enums)?
            } else {
                let src = resolve_enum_refs(inline, local_enums, root_enums);
                parse_expr(&src).map_err(|e| {
                    err(
                        repeat_node.map_or(line, |n| n.line),
                        format!("invalid repeat expression '{inline}': {e}"),
                    )
                })?
            };
            repeat_count = Some(Count::Expr(expr));
        }
        Some(r) if r.starts_with("until") => {
            let inline = r.strip_prefix("until").unwrap().trim();
            let expr = if inline.is_empty() {
                let node = item.get("repeat-until").ok_or_else(|| {
                    err(
                        repeat_node.map_or(line, |n| n.line),
                        "repeat: until requires 'repeat-until'",
                    )
                })?;
                expression_enums(node, "repeat expression", local_enums, root_enums)?
            } else {
                let src = resolve_enum_refs(inline, local_enums, root_enums);
                parse_expr(&src).map_err(|e| {
                    err(
                        repeat_node.map_or(line, |n| n.line),
                        format!("invalid repeat expression '{inline}': {e}"),
                    )
                })?
            };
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
        Some(node) => Some(expression_enums(node, "if expression", local_enums, root_enums)?),
        None => None,
    };

    let switch = if is_switch {
        let on_node = type_node
            .and_then(|n| n.get("switch-on"))
            .expect("is_switch checked above");
        let on = expression_enums(on_node, "switch-on expression", local_enums, root_enums)?;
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
                .ok_or_else(|| err(val.line, "switch case must name a type"))?;
            let (target_base, target_arg_srcs) = split_type_args(target, val.line)?;
            let last_seg = target_base
                .rsplit("::")
                .next()
                .unwrap_or(&target_base)
                .to_string();
            let resolved = resolve_type_key(scope, &target_base, names);
            let (prim_base, prim_endian) = split_field_endian(&last_seg, defaults.endian);
            let prim_arm = parse_prim(prim_base);
            let bits_arm = parse_bits(&last_seg);
            let key = if key == "_" {
                None
            } else if key == "true" {
                Some(CaseKey::Int(1))
            } else if key == "false" {
                Some(CaseKey::Int(0))
            } else if let Some(value) = parse_int_literal(key) {
                Some(CaseKey::Int(value))
            } else if let Some((enum_name, member)) = key.split_once("::") {
                match enum_member(local_enums, root_enums, enum_name.trim(), member.trim()) {
                    Some(value) => Some(CaseKey::Int(value)),
                    None => Some(CaseKey::Str(key.clone())),
                }
            } else {
                Some(CaseKey::Str(key.clone()))
            };
            if let Some(prim) = prim_arm {
                if !target_arg_srcs.is_empty() {
                    return Err(err(
                        val.line,
                        format!("type '{target_base}' does not take type arguments"),
                    ));
                }
                arms.push(SwitchArm {
                    key,
                    type_name: target_base.clone(),
                    params: Vec::new(),
                    prim: Some((prim, prim_endian)),
                    str_target: None,
                    bytes_target: false,
                    bits_target: None,
                });
                continue;
            }
            if let Some(nbits) = bits_arm {
                if !target_arg_srcs.is_empty() {
                    return Err(err(
                        val.line,
                        format!("type '{target_base}' does not take type arguments"),
                    ));
                }
                arms.push(SwitchArm {
                    key,
                    type_name: target_base.clone(),
                    params: Vec::new(),
                    prim: None,
                    str_target: None,
                    bytes_target: false,
                    bits_target: Some((nbits, defaults.bit_endian)),
                });
                continue;
            }
            if matches!(last_seg.as_str(), "str" | "strz") {
                if !target_arg_srcs.is_empty() {
                    return Err(err(
                        val.line,
                        format!("type '{target_base}' does not take type arguments"),
                    ));
                }
                arms.push(SwitchArm {
                    key,
                    type_name: target_base.clone(),
                    params: Vec::new(),
                    prim: None,
                    str_target: Some((
                        defaults.encoding.clone(),
                        (last_seg == "strz").then_some(0),
                    )),
                    bytes_target: false,
                    bits_target: None,
                });
                continue;
            }
            if last_seg == "bytes" {
                if !target_arg_srcs.is_empty() {
                    return Err(err(
                        val.line,
                        format!("type '{target_base}' does not take type arguments"),
                    ));
                }
                arms.push(SwitchArm {
                    key,
                    type_name: target_base.clone(),
                    params: Vec::new(),
                    prim: None,
                    str_target: None,
                    bytes_target: true,
                    bits_target: None,
                });
                continue;
            }
            if !names.contains(&resolved) && !defaults.imports {
                return Err(err(val.line, format!("unknown type '{target_base}'")));
            }
            check_type_arity(defaults, scope, &target_base, target_arg_srcs.len(), val.line, target)?;
            let params = compile_type_arg_exprs(
                &target_arg_srcs,
                val.line,
                local_enums,
                root_enums,
            )?;
            arms.push(SwitchArm {
                key,
                type_name: resolved.clone(),
                params,
                prim: None,
                str_target: None,
                bytes_target: false,
                bits_target: None,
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

    let terminator = if is_switch {
        None
    } else if base == "strz" {
        match item.get("terminator") {
            Some(node) => Some(parse_terminator(node)?),
            None => Some(0),
        }
    } else {
        match item.get("terminator") {
            Some(node) => Some(parse_terminator(node)?),
            None => None,
        }
    };
    let size_eos = item
        .get("size-eos")
        .and_then(|n| n.scalar())
        .is_some_and(|s| s.trim() == "true");
    let size_node = item.get("size");
    if (prim.is_some() || bits.is_some()) && (size_node.is_some() || size_eos) {
        let at = size_node.map_or(line, |n| n.line);
        return Err(err(
            at,
            format!("size is not supported on primitive type '{base}'"),
        ));
    }
    let size_count = if size_eos {
        Some(Count::Expr(
            parse_expr("_io.size - _io.pos").expect("built-in expression parses"),
        ))
    } else {
        match size_node {
            Some(node) if prim.is_none() && bits.is_none() => Some(Count::Expr(
                expression_enums(node, "size expression", local_enums, root_enums)?,
            )),
            _ => None,
        }
    };
    if (is_str || is_bytes)
        && size_count.is_none()
        && terminator.is_none()
        && !repeat_eos
        && item.get("contents").is_none()
    {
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
    // A `contents:` magic without a type or size implies a bytes field of the
    // magic's own length (GIF/PNG/ELF signatures).
    let size_count = if is_bytes && size_count.is_none() {
        match &contents {
            Some(expected) => Some(Count::Literal(expected.len() as u64)),
            None => None,
        }
    } else {
        size_count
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
    // A valid: {expr: ...} byte predicate is not supported; ignore that check
    // rather than failing the whole template.
    let valid = match item.get("valid") {
        Some(node) if node.get("expr").is_some() => None,
        Some(node) if prim.is_some() || is_str || bits.is_some() => parse_valid(node)?,
        _ => None,
    };

    // `size:` on a user type bounds the substream; on str/bytes it is already
    // part of Kind.
    let user_size = if prim.is_none() && bits.is_none() && !is_str && !is_bytes {
        size_count.clone()
    } else {
        None
    };
    let (kind, count, repeat_count) = if let Some(kind) = switch {
        (kind, repeat_count, None)
    } else if let Some(n) = bits {
        (Kind::Bits(n, defaults.bit_endian, false), None, None)
    } else if let Some(p) = prim {
        (Kind::Prim(p, field_endian), repeat_count, None)
    } else if is_str {
        (
            Kind::Str {
                size: size_count,
                terminator,
                encoding,
            },
            None,
            repeat_count,
        )
    } else if is_bytes {
        (
            Kind::Bytes {
                count: size_count,
                terminator,
            },
            None,
            repeat_count,
        )
    } else {
        (Kind::User(simple_type.clone()), repeat_count, None)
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
        repeat_count,
        repeat_eos,
        repeat_until,
        repeat_while: None,
        condition,
        size: user_size,
        pos: None,
        io: None,
        type_params,
        contents,
        enum_labels,
        valid,
        place: None,
                    overlay: false,
        transform: None,
        pointer: None,
        line,
    })
}

/// Types and enums contributed by resolved meta.imports, merged into the
/// importing document's root namespace (own definitions win on conflict).
#[derive(Default)]
struct ImportCtx {
    types: HashMap<String, TypeDef>,
    enums: HashMap<String, EnumMap>,
}

/// The meta.imports entries of a parsed document, with their source lines.
fn imports_of(root: &YNode) -> Vec<(String, usize)> {
    let Some(node) = root.get("meta").and_then(|m| m.get("imports")) else {
        return Vec::new();
    };
    match &node.kind {
        YKind::List(items) => items
            .iter()
            .filter_map(|i| i.scalar().map(|s| (s.trim().to_string(), i.line)))
            .collect(),
        _ => node
            .scalar()
            .map(|s| vec![(s.trim().to_string(), node.line)])
            .unwrap_or_default(),
    }
}

/// Compile one document, seeding the root namespace with imported types and
/// enums. When defer_unknown is set (plain parse_ksy), unresolved type
/// names from meta.imports are left to fail at decode time; after imports
/// were resolved they are compile errors instead. Returns the template
/// plus the merged root enums (for transitive import resolution).
fn compile_ksy(
    src: &str,
    imported: ImportCtx,
    defer_unknown: bool,
) -> Result<(Template, HashMap<String, EnumMap>), TemplateError> {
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
    // Kaitai bit fields default to big-endian bit order.
    let bit_endian = match meta.and_then(|m| m.get("bit-endian")) {
        Some(node) => parse_endian(node)?,
        None => Endian::Big,
    };
    let types_node = root.get("types");
    let mut own_names = HashSet::new();
    if let Some(node) = types_node {
        collect_type_names(node, "", &mut own_names)?;
    }
    let mut names: HashSet<String> = imported.types.keys().cloned().collect();
    names.extend(own_names);
    let mut type_params: HashMap<String, Vec<ParamDef>> = imported
        .types
        .iter()
        .map(|(n, d)| (n.clone(), d.params.clone()))
        .collect();
    if let Some(node) = types_node {
        collect_params(node, "", &mut type_params)?;
    }
    let defaults = Defaults {
        endian,
        bit_endian,
        encoding,
        imports: defer_unknown && meta.and_then(|m| m.get("imports")).is_some(),
        type_params,
    };
    let mut root_enums = imported.enums;
    if let Some(node) = root.get("enums") {
        root_enums.extend(parse_enums(node)?);
    }
    let root_local_enums = HashMap::new();
    let fields = match root.get("seq") {
        Some(node) => compile_seq(node, &defaults, &names, &root_local_enums, &root_enums, 0, "")?,
        None => Vec::new(),
    };
    let instances = match root.get("instances") {
        Some(node) => {
            compile_instances(node, &defaults, &names, &root_local_enums, &root_enums, 0, "")?
        }
        None => Vec::new(),
    };
    let mut types = imported.types;
    if let Some(node) = types_node {
        compile_types(node, &defaults, &names, &root_enums, 0, "", &mut types)?;
    }
    let template = Template::from_parts(id, endian, fields, instances, types, HashMap::new());
    Ok((template, root_enums))
}

/// Compile a Kaitai Struct .ksy source into a template. Unknown top-level
/// and per-field keys are ignored, so extra Kaitai metadata does not break a
/// decode. Errors carry the 1-based line of the offending YAML entry.
///
/// meta.imports are not resolved by this entry point: references to
/// imported types stay unresolved and fail at decode time (the previous
/// behaviour for pure strings). Use parse_ksy_with_imports or
/// parse_ksy_from_file to merge imports.
pub fn parse_ksy(src: &str) -> Result<Template, TemplateError> {
    compile_ksy(src, ImportCtx::default(), true).map(|(t, _)| t)
}

/// Compile a .ksy source, resolving meta.imports through lookup: each
/// import spec (as written, e.g. /common/riff) is passed to lookup, which
/// returns the imported document source. Imported types and enums are
/// merged into the root namespace, so import::type references resolve by
/// their last segment. Import cycles and unresolvable specs are errors.
pub fn parse_ksy_with_imports(
    src: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Template, TemplateError> {
    let mut visited = Vec::new();
    resolve_ksy(src, &lookup, &mut visited, true).map(|(t, _)| t)
}

fn resolve_ksy(
    src: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    visited: &mut Vec<String>,
    strict: bool,
) -> Result<(Template, HashMap<String, EnumMap>), TemplateError> {
    let root = parse_yaml(src)?;
    let mut ctx = ImportCtx::default();
    let mut unresolved = false;
    for (spec, line) in imports_of(&root) {
        if visited.len() >= 32 {
            return Err(err(line, "import nesting is too deep"));
        }
        if visited.iter().any(|v| v == &spec) {
            return Err(err(
                line,
                format!(
                    "import cycle detected: {} -> '{spec}'",
                    visited.join(" -> ")
                ),
            ));
        }
        let Some(isrc) = lookup(&spec) else {
            if strict {
                return Err(err(line, format!("cannot resolve import '{spec}'")));
            }
            // File loader only: keep the old deferral for imports whose
            // file is simply absent (their types fail at decode time).
            unresolved = true;
            continue;
        };
        visited.push(spec.clone());
        let (itpl, ienums) = resolve_ksy(&isrc, lookup, visited, strict)?;
        visited.pop();
        for (n, d) in itpl.type_defs() {
            ctx.types.entry(n).or_insert(d);
        }
        // The imported document itself is usable as a type under its
        // meta.id (e.g. `type: dos_datetime` after importing it).
        if let Some(id) = itpl.id() {
            let root_type = itpl.root_def();
            ctx.types.entry(id.to_string()).or_insert(root_type);
        }
        for (n, e) in ienums {
            ctx.enums.entry(n).or_insert(e);
        }
    }
    compile_ksy(src, ctx, unresolved)
}

/// Read a .ksy file and resolve its meta.imports on disk: for an import
/// spec S (a leading / is stripped), try S.ksy in the template's directory
/// and up to three parent directories; a spec already ending in .ksy is
/// also tried as-is. The search is anchored at the top-level template's
/// directory for nested imports as well.
pub fn parse_ksy_from_file(path: &Path) -> Result<Template, TemplateError> {
    let src = std::fs::read_to_string(path).map_err(|e| TemplateError {
        line: 0,
        message: format!("cannot read '{}': {e}", path.display()),
    })?;
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut visited = Vec::new();
    resolve_ksy(&src, &|spec| resolve_import_file(&dir, spec), &mut visited, false)
        .map(|(t, _)| t)
}

fn resolve_import_file(dir: &Path, spec: &str) -> Option<String> {
    let cleaned = spec.trim().trim_start_matches('/');
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cleaned.ends_with(".ksy") {
        candidates.push(PathBuf::from(cleaned));
    }
    for anc in dir.ancestors().take(4) {
        if cleaned.ends_with(".ksy") {
            candidates.push(anc.join(cleaned));
        } else {
            candidates.push(anc.join(format!("{cleaned}.ksy")));
        }
    }
    for cand in candidates {
        if let Ok(s) = std::fs::read_to_string(&cand) {
            return Some(s);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::{FieldNode, TemplateValue};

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
        // Block scalars are captured (doc text is otherwise ignored).
        assert_eq!(
            root.get("doc").unwrap().scalar(),
            Some("ignored line one\nignored line two")
        );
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
    fn repeat_expr_on_str_and_bytes_decodes_elements() {
        let ksy = "seq:\n  - id: names\n    type: str\n    size: 2\n    repeat: expr 2\n  - id: chunks\n    type: bytes\n    size: 1\n    repeat: expr\n    repeat-expr: 3\n";
        let tree = parse_ksy(ksy).unwrap().apply(b"ABCDXYZ");
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 7);
        let names = &tree.fields[0];
        assert_eq!(names.children.len(), 2);
        assert_eq!(names.children[0].name, "names[0]");
        assert_eq!(
            names.children[1].value,
            Some(TemplateValue::Str("CD".to_string()))
        );
        let chunks = &tree.fields[1];
        assert_eq!(chunks.children.len(), 3);
        assert_eq!(
            chunks.children[2].value,
            Some(TemplateValue::Bytes(vec![b'Z']))
        );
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
        // Kaitai leaves an unmatched switch without a default as null and
        // reads nothing; it is not a decode error.
        assert_eq!(body.len, 0);
        assert_eq!(body.value, None);
        assert_eq!(body.error, None);
        assert!(tree.errors.is_empty());
        assert_eq!(tree.consumed, 1);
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
    fn repeat_until_on_user_type_uses_member_access() {
        let ksy = "seq:\n  - id: items\n    type: item\n    repeat: until _.kind == 0\n  - id: tail\n    type: u1\ntypes:\n  item:\n    seq:\n      - id: kind\n        type: u1\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[1, 2, 0, 9]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let items = &tree.fields[0];
        assert_eq!(items.children.len(), 3);
        assert_eq!(items.children[2].children[0].value, Some(TemplateValue::UInt(0)));
        assert_eq!(tree.fields[1].name, "tail");
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(9)));
        assert_eq!(tree.consumed, 4);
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
    fn valid_checks_apply_to_bit_fields() {
        let ksy = "seq:\n  - id: sync\n    type: b11\n    valid: 0x7FF\n  - id: tail\n    type: b5\n";
        let ok = parse_ksy(ksy).unwrap().apply(&[0xFF, 0xE0]);
        assert!(ok.fields[0].error.is_none(), "{:?}", ok.fields[0].error);
        let bad = parse_ksy(ksy).unwrap().apply(&[0x7E, 0x90]);
        assert_eq!(
            bad.fields[0].error.as_deref(),
            Some("validity check failed: expected 2047, got 1012")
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
    fn malformed_valid_is_ignored_or_reports_its_line() {
        // Kaitai supports validity keys beyond min/max (any-of, in-enum, ...).
        // Those checks are ignored so the rest of a real template decodes.
        let unsupported = "seq:\n  - id: a\n    type: u1\n    valid:\n      any-of: [1, 2]\n";
        let tree = parse_ksy(unsupported).unwrap().apply(&[7]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].error, None);

        // A non-literal bound (an expression) is ignored as well.
        let expr_bound = "seq:\n  - id: a\n    type: u1\n    valid:\n      min: other_value\n";
        let tree = parse_ksy(expr_bound).unwrap().apply(&[0]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].error, None);
    }

    #[test]
    fn quoted_switch_case_keys_with_spaces_parse_as_map() {
        let ksy = "meta:\n  id: t\n  endian: le\n  encoding: ASCII\nseq:\n  - id: a\n    type: str\n    size: 4\n  - id: b\n    type:\n      switch-on: a\n      cases:\n        'fmt ': u1\n        _: u2\n";
        let tree = parse_ksy(ksy).unwrap().apply(b"fmt \x01\x02");
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(1)));
    }

    #[test]
    fn yaml_flow_map_and_plain_multiline_scalar() {
        let src = "meta: {id: flow}\ndoc:\n  first line\n  second line\nseq:\n  - id: kind\n    type: u1\n  - id: body\n    type: {switch-on: kind, cases: {1: one}}\ntypes:\n  one:\n    seq:\n      - id: v\n        type: u1\n";
        let tree = parse_ksy(src).unwrap().apply(&[1, 0xAA]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[1].type_name, "one");
        assert_eq!(tree.fields[1].children[0].value, Some(TemplateValue::UInt(0xAA)));
        assert_eq!(parse_ksy(src).unwrap().id(), Some("flow"));
    }

    #[test]
    fn implicit_bytes_and_terminated_str_types() {
        let ksy = "seq:\n  - id: sig\n    contents: 'BM'\n  - id: raw\n    size: 2\n  - id: name\n    terminator: 0\n";
        let tree = parse_ksy(ksy).unwrap().apply(b"BMxyhi\0");
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].type_name, "bytes");
        assert_eq!(tree.fields[0].len, 2);
        assert_eq!(tree.fields[0].value, Some(TemplateValue::Bytes(b"BM".to_vec())));
        assert_eq!(tree.fields[1].value, Some(TemplateValue::Bytes(b"xy".to_vec())));
        assert_eq!(tree.fields[2].type_name, "str");
        assert_eq!(tree.fields[2].value, Some(TemplateValue::Str("hi".to_string())));
        assert_eq!(tree.fields[2].len, 3);
    }

    #[test]
    fn instances_value_and_pos_append_nodes() {
        let ksy = "seq:\n  - id: off\n    type: u4\n  - id: n\n    type: u1\ninstances:\n  doubled:\n    value: n * 2\n  at_off:\n    pos: off\n    type: u1\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[6, 0, 0, 0, 3, 0xAA, 0x77]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 5);
        let inst = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(inst("doubled").value, Some(TemplateValue::UInt(6)));
        assert_eq!(inst("at_off").offset, 6);
        assert_eq!(inst("at_off").value, Some(TemplateValue::UInt(0x77)));
    }

    #[test]
    fn lazy_instance_bounds_a_sized_user_type() {
        let ksy = "seq:\n  - id: rec\n    type: item\n  - id: table\n    type: blob\n    size: rec.doubled\ntypes:\n  item:\n    seq:\n      - id: n\n        type: u1\n    instances:\n      doubled:\n        value: n * 2\n  blob:\n    seq:\n      - id: data\n        type: bytes\n        size-eos: true\n";
        let data = [2, 0xAA, 0xBB, 0xCC, 0xDD];
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let table = &tree.fields[1];
        assert_eq!(table.len, 4);
        assert_eq!(
            table.children[0].value,
            Some(TemplateValue::Bytes(vec![0xAA, 0xBB, 0xCC, 0xDD]))
        );
        assert_eq!(tree.consumed, 5);
    }

    #[test]
    fn bit_fields_honour_bit_endian() {
        let be = "seq:\n  - id: a\n    type: b3\n  - id: b\n    type: b2\n  - id: c\n    type: b3\n  - id: next\n    type: u1\n";
        let tree = parse_ksy(be).unwrap().apply(&[0b1011_1001, 0x42]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let val = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap().value.clone();
        assert_eq!(val("a"), Some(TemplateValue::UInt(5)));
        assert_eq!(val("b"), Some(TemplateValue::UInt(3)));
        assert_eq!(val("c"), Some(TemplateValue::UInt(1)));
        assert_eq!(val("next"), Some(TemplateValue::UInt(0x42)));
        assert_eq!(tree.fields[2].len, 1);

        let le = "meta:\n  bit-endian: le\nseq:\n  - id: a\n    type: b3\n  - id: b\n    type: b5\n";
        let tree = parse_ksy(le).unwrap().apply(&[0xE5]);
        let val = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap().value.clone();
        assert_eq!(val("a"), Some(TemplateValue::UInt(5)));
        assert_eq!(val("b"), Some(TemplateValue::UInt(28)));
    }

    #[test]
    fn enum_refs_in_conditions_and_case_keys() {
        let ksy = "meta:\n  endian: be\nenums:\n  kind:\n    1: one\n    2: two\nseq:\n  - id: k\n    type: u1\n    enum: kind\n  - id: body\n    type:\n      switch-on: k\n      cases:\n        'kind::one': one_t\n        'kind::two': two_t\n  - id: flag\n    type: u1\n    if: k == kind::two\ntypes:\n  one_t:\n    seq:\n      - id: v\n        type: u1\n  two_t:\n    seq:\n      - id: v\n        type: u2\n";
        let one = parse_ksy(ksy).unwrap().apply(&[1, 0xAA, 0x99]);
        assert!(one.errors.is_empty(), "{:?}", one.errors);
        assert_eq!(one.fields[1].type_name, "one_t");
        assert_eq!(one.fields.len(), 2);
        assert_eq!(one.consumed, 2);

        let two = parse_ksy(ksy).unwrap().apply(&[2, 0x12, 0x34, 0x07]);
        assert!(two.errors.is_empty(), "{:?}", two.errors);
        assert_eq!(two.fields[1].type_name, "two_t");
        assert_eq!(two.fields[2].value, Some(TemplateValue::UInt(7)));
    }

    #[test]
    fn list_literal_compares_byte_arrays() {
        let ksy = "seq:\n  - id: magic\n    type: bytes\n    size: 3\ninstances:\n  is_tga:\n    value: magic == [0x54, 0x47, 0x41]\n";
        let hit = parse_ksy(ksy).unwrap().apply(b"TGA");
        assert!(hit.errors.is_empty(), "{:?}", hit.errors);
        let inst = |tree: &crate::template::TemplateTree, name: &str| {
            tree.fields.iter().find(|f| f.name == name).unwrap().value.clone()
        };
        assert_eq!(inst(&hit, "is_tga"), Some(TemplateValue::UInt(1)));
        let miss = parse_ksy(ksy).unwrap().apply(b"TGB");
        assert_eq!(inst(&miss, "is_tga"), Some(TemplateValue::UInt(0)));
    }

    #[test]
    fn strz_with_size_stops_at_terminator() {
        let ksy = "seq:\n  - id: s\n    type: strz\n    size: 6\n  - id: tail\n    type: u1\n";
        let tree = parse_ksy(ksy).unwrap().apply(b"hi\0xxx\x7f");
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].value, Some(TemplateValue::Str("hi".to_string())));
        assert_eq!(tree.fields[0].len, 6);
        assert_eq!(tree.fields[1].offset, 6);
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(0x7F)));
    }

    #[test]
    fn repeat_until_io_eof_and_unsupported_instance() {
        let ksy = "seq:\n  - id: values\n    type: u1\n    repeat: until _io.eof\ninstances:\n  odd:\n    value: undefined_method()\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[1, 2, 3]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].children.len(), 3);
        assert_eq!(tree.consumed, 3);
        let odd = tree.fields.iter().find(|f| f.name == "odd").unwrap();
        assert!(odd.error.is_some(), "unsupported instance keeps an error node");
    }

    #[test]
    fn typed_instance_waits_for_its_value_condition() {
        let ksy = "seq:\n  - id: magic\n    type: bytes\n    size: 2\ninstances:\n  valid:\n    value: magic == [0x4F, 0x4B]\n  tail:\n    pos: 0\n    type: u1\n    if: valid\n";
        let ok = parse_ksy(ksy).unwrap().apply(b"OK");
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
        let tail = ok.fields.iter().find(|f| f.name == "tail");
        assert_eq!(tail.and_then(|t| t.value.clone()), Some(TemplateValue::UInt(u64::from(b'O'))));
        let bad = parse_ksy(ksy).unwrap().apply(b"NO");
        assert!(bad.fields.iter().all(|f| f.name != "tail"));
        let valid = bad.fields.iter().find(|f| f.name == "valid").unwrap();
        assert_eq!(valid.value, Some(TemplateValue::UInt(0)));
    }

    #[test]
    fn repeat_eos_on_terminated_str_collects_elements() {
        let ksy = "seq:\n  - id: words\n    type: strz\n    repeat: eos\n";
        let tree = parse_ksy(ksy).unwrap().apply(b"a\0bb\0");
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let words = &tree.fields[0];
        assert_eq!(words.children.len(), 2);
        assert_eq!(words.children[0].value, Some(TemplateValue::Str("a".to_string())));
        assert_eq!(words.children[1].value, Some(TemplateValue::Str("bb".to_string())));
        assert_eq!(tree.consumed, 5);
    }

    #[test]
    fn block_scalar_condition_expression() {
        let ksy = "seq:\n  - id: a\n    type: u1\n  - id: b\n    type: u1\n    if: |\n      a == 1\n      or a == 2\n";
        let two = parse_ksy(ksy).unwrap().apply(&[2, 0x55]);
        assert!(two.errors.is_empty(), "{:?}", two.errors);
        assert_eq!(two.fields.len(), 2);
        assert_eq!(two.fields[1].value, Some(TemplateValue::UInt(0x55)));
        let three = parse_ksy(ksy).unwrap().apply(&[3, 0x55]);
        assert_eq!(three.fields.len(), 1);
    }

    #[test]
    fn imports_merged_via_resolver_types_and_enums() {
        let imported = "meta:\n  id: sub\ntypes:\n  thing:\n    seq:\n      - id: x\n        type: u1\n        enum: kind\nenums:\n  kind:\n    7: seven\n";
        let root = "meta:\n  imports:\n    - sub\nseq:\n  - id: item\n    type: 'sub::thing'\n  - id: flag\n    type: u1\n    if: item.x == kind::seven\n";
        let tpl = parse_ksy_with_imports(root, |spec| {
            if spec == "sub" { Some(imported.to_string()) } else { None }
        })
        .unwrap();
        let tree = tpl.apply(&[7, 0xAB]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let item = &tree.fields[0];
        assert_eq!(item.children[0].value, Some(TemplateValue::UInt(7)));
        // Enum merged from the import labels the imported type's field.
        assert_eq!(item.children[0].enum_label.as_deref(), Some("seven"));
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(0xAB)));
        let miss = tpl.apply(&[3, 0xAB]);
        assert_eq!(miss.fields.len(), 1);
        assert_eq!(miss.consumed, 1);
    }

    #[test]
    fn imports_cycle_and_unresolved_are_errors() {
        let a = "meta:\n  imports:\n    - b\nseq:\n  - id: x\n    type: u1\n";
        let b = "meta:\n  imports:\n    - a\nseq:\n  - id: y\n    type: u1\n";
        let err = parse_ksy_with_imports(a, |s| match s {
            "a" => Some(a.to_string()),
            "b" => Some(b.to_string()),
            _ => None,
        })
        .unwrap_err();
        assert!(err.message.contains("import cycle"), "{err}");
        assert_eq!(err.line, 3);

        let missing = "meta:\n  imports:\n    - nope\nseq:\n  - id: x\n    type: u1\n";
        let err = parse_ksy_with_imports(missing, |_| None).unwrap_err();
        assert!(err.message.contains("cannot resolve import 'nope'"), "{err}");
        assert_eq!(err.line, 3);
    }

    #[test]
    fn imports_from_file_sibling_parent_and_missing() {
        let base = std::env::temp_dir().join(format!("hhd-ksy-import-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("common")).unwrap();
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(
            base.join("common/shared.ksy"),
            "types:\n  shared_t:\n    seq:\n      - id: v\n        type: u1\n",
        )
        .unwrap();
        std::fs::write(
            base.join("sub/helper.ksy"),
            "types:\n  helper_t:\n    seq:\n      - id: v\n        type: u2\n",
        )
        .unwrap();
        let root_path = base.join("sub/root.ksy");
        std::fs::write(
            &root_path,
            "meta:\n  imports:\n    - /common/shared\n    - helper\nseq:\n  - id: a\n    type: 'shared::shared_t'\n  - id: b\n    type: 'helper::helper_t'\n",
        )
        .unwrap();
        let tree = parse_ksy_from_file(&root_path).unwrap().apply(&[1, 0x34, 0x12]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].children[0].value, Some(TemplateValue::UInt(1)));
        assert_eq!(tree.fields[1].children[0].value, Some(TemplateValue::UInt(0x1234)));

        // An absent import file defers through the file loader (the type
        // would fail at decode time if actually used).
        let lone_path = base.join("sub/lone.ksy");
        std::fs::write(&lone_path, "meta:\n  imports:\n    - absent_xyz\nseq:\n  - id: x\n    type: u1\n").unwrap();
        let lone = parse_ksy_from_file(&lone_path).unwrap().apply(&[9]);
        assert!(lone.errors.is_empty(), "{:?}", lone.errors);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parameterized_type_used_twice_with_different_args() {
        let ksy = "seq:\n  - id: a\n    type: element(2)\n  - id: n\n    type: u1\n  - id: b\n    type: element(n)\ntypes:\n  element:\n    params:\n      - id: n\n        type: u4\n    seq:\n      - id: data\n        type: bytes\n        size: n\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[0xAA, 0xBB, 3, 1, 2, 3]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 6);
        let a = &tree.fields[0];
        assert_eq!(a.type_name, "element(2)");
        assert_eq!(a.len, 2);
        assert_eq!(a.children[0].value, Some(TemplateValue::Bytes(vec![0xAA, 0xBB])));
        let b = &tree.fields[2];
        assert_eq!(b.len, 3);
        assert_eq!(b.children[0].value, Some(TemplateValue::Bytes(vec![1, 2, 3])));
    }

    #[test]
    fn parameterized_bool_arg_controls_field() {
        let ksy = "seq:\n  - id: n\n    type: u1\n  - id: x\n    type: rec(n > 1)\n  - id: y\n    type: rec(false)\ntypes:\n  rec:\n    params:\n      - id: flag\n        type: bool\n    seq:\n      - id: payload\n        type: u1\n      - id: extra\n        type: u1\n        if: flag\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[2, 10, 20, 30]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 4);
        let x = &tree.fields[1];
        assert_eq!(x.children.len(), 2);
        assert_eq!(x.children[1].value, Some(TemplateValue::UInt(20)));
        let y = &tree.fields[2];
        assert_eq!(y.children.len(), 1);
        assert_eq!(y.children[0].value, Some(TemplateValue::UInt(30)));
    }

    #[test]
    fn type_argument_errors_carry_lines() {
        let tail = "types:\n  element:\n    params:\n      - id: n\n        type: u4\n    seq:\n      - id: data\n        type: bytes\n        size: n\n";
        let too_many = format!("seq:\n  - id: a\n    type: element(1, 2)\n{tail}");
        let err = parse_ksy(&too_many).unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.message.contains("expects 1 type argument, got 2"), "{err}");

        let none_given = format!("seq:\n  - id: a\n    type: element\n{tail}");
        let err = parse_ksy(&none_given).unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.message.contains("got 0"), "{err}");

        let prim_args = "seq:\n  - id: a\n    type: u2(3)\n";
        let err = parse_ksy(prim_args).unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.message.contains("does not take type arguments"), "{err}");

        let unknown = "seq:\n  - id: a\n    type: mystery(1)\n";
        let err = parse_ksy(unknown).unwrap_err();
        assert!(err.message.contains("unknown type 'mystery'"), "{err}");
    }

    #[test]
    fn sizeof_function_and_member_forms() {
        let ksy = "seq:\n  - id: header\n    type: hdr\n  - id: rest\n    type: bytes\n    size: _sizeof(header)\n  - id: m\n    type: u1\n  - id: one\n    type: bytes\n    size: m._sizeof\n  - id: two\n    type: bytes\n    size: _sizeof(m) + 1\ntypes:\n  hdr:\n    seq:\n      - id: magic\n        type: str\n        size: 2\n      - id: n\n        type: u2\n";
        let mut data = Vec::new();
        data.extend_from_slice(b"BM");
        data.extend_from_slice(&[0x34, 0x12]);
        data.extend_from_slice(&[1, 2, 3, 4]);
        data.push(0xEE);
        data.push(0x99);
        data.extend_from_slice(&[0x77, 0x88]);
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let f = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(f("header").len, 4);
        assert_eq!(f("rest").value, Some(TemplateValue::Bytes(vec![1, 2, 3, 4])));
        assert_eq!(f("one").value, Some(TemplateValue::Bytes(vec![0x99])));
        assert_eq!(f("two").value, Some(TemplateValue::Bytes(vec![0x77, 0x88])));
        assert_eq!(tree.consumed, data.len() as u64);

        let bad = "seq:\n  - id: x\n    type: bytes\n    size: _sizeof(nope)\n";
        let tree = parse_ksy(bad).unwrap().apply(&[1]);
        assert!(
            tree.errors.iter().any(|e| e.contains("unknown identifier 'nope' in _sizeof")),
            "{:?}",
            tree.errors
        );
    }

    #[test]
    fn prim_switch_bool_field_and_param_instance_bmp_like() {
        let ksy = "seq:\n  - id: len_header\n    type: u4\n  - id: header\n    type: inner(len_header)\ntypes:\n  inner:\n    params:\n      - id: len_header\n        type: u4\n    seq:\n      - id: w\n        type:\n          switch-on: is_core\n          cases:\n            true: u2\n            false: u4\n      - id: flag\n        type: bool\n    instances:\n      is_core:\n        value: len_header == 12\n";
        let data = [12, 0, 0, 0, 0x44, 0x33, 1];
        let tree = parse_ksy(ksy).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let header = &tree.fields[1];
        let w = header.children.iter().find(|c| c.name == "w").unwrap();
        assert_eq!(w.type_name, "u2");
        assert_eq!(w.value, Some(TemplateValue::UInt(0x3344)));
        let flag = header.children.iter().find(|c| c.name == "flag").unwrap();
        assert_eq!(flag.value, Some(TemplateValue::UInt(1)));
        let is_core = header.children.iter().find(|c| c.name == "is_core").unwrap();
        assert_eq!(is_core.value, Some(TemplateValue::UInt(1)));
        assert_eq!(tree.consumed, 7);
    }

    #[test]
    fn instance_pos_is_relative_to_bounded_substream() {
        // `pos:` inside a `size:`-bounded user type is relative to that
        // substream's `_io`, not to the start of the file (ELF semantics).
        let ksy = "seq:\n  - id: marker\n    type: u1\n  - id: body\n    type: inner\n    size: 4\n  - id: tail\n    type: u1\ntypes:\n  inner:\n    seq:\n      - id: a\n        type: u1\n      - id: b\n        type: u1\n    instances:\n      here:\n        value: _io.pos\n      at_two:\n        pos: 2\n        type: u1\n";
        let tpl = parse_ksy(ksy).unwrap();
        let data = [0xAA, 1, 2, 3, 4, 0xBB];
        let tree = tpl.apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let body = tree.fields.iter().find(|f| f.name == "body").unwrap();
        let inst = |name: &str| body.children.iter().find(|f| f.name == name).unwrap();
        // _io.pos is substream-relative (0), at_two reads body byte 2
        // (file offset 3), not file offset 2.
        assert_eq!(inst("here").value, Some(TemplateValue::UInt(0)));
        assert_eq!(inst("at_two").value, Some(TemplateValue::UInt(3)));
        assert_eq!(inst("at_two").offset, 3);
    }

    #[test]
    fn instance_io_handle_reads_named_substream() {
        // RIFF-style: two parents each nest a type named `slot`; the
        // `io:` handle resolves to the concrete field's substream.
        let ksy = "seq:\n  - id: chunk\n    type: chunk\ninstances:\n  payload_view:\n    io: chunk.data_slot._io\n    pos: 1\n    type: u1\ntypes:\n  chunk:\n    seq:\n      - id: len\n        type: u1\n      - id: data_slot\n        type: slot\n        size: len\n    types:\n      slot: {}\n  other:\n    seq:\n      - id: data_slot\n        type: slot\n        size: 2\n      - id: x\n        type: u1\n    types:\n      slot: {}\n";
        let tpl = parse_ksy(ksy).unwrap();
        let tree = tpl.apply(&[2, 0xAA, 0xBB]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let view = tree.fields.iter().find(|f| f.name == "payload_view").unwrap();
        assert_eq!(view.value, Some(TemplateValue::UInt(0xBB)));
        assert_eq!(view.offset, 2);
    }

    #[test]
    fn float_instances_like_png_gamma() {
        let ksy = "seq:\n  - id: gamma_int\n    type: u4\ninstances:\n  gamma:\n    value: gamma_int / 100000.0\n  inv_gamma:\n    value: 100000.0 / gamma_int\n  scaled:\n    value: gamma_int * 0.0001\n";
        let tpl = parse_ksy(ksy).unwrap();
        let tree = tpl.apply(&45455u32.to_le_bytes());
        let inst = |name: &str| tree.fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(
            inst("gamma").value,
            Some(TemplateValue::Float(45455.0 / 100000.0))
        );
        assert_eq!(
            inst("inv_gamma").value,
            Some(TemplateValue::Float(100000.0 / 45455.0))
        );
        assert_eq!(
            inst("scaled").value,
            Some(TemplateValue::Float(45455.0 * 0.0001))
        );
    }

    #[test]
    fn switch_strz_target_decodes_to_terminator() {
        let ksy = "seq:\n  - id: kind\n    type: u1\n  - id: body\n    type:\n      switch-on: kind\n      cases:\n        0: strz\n        1: u2\n";
        let tpl = parse_ksy(ksy).unwrap();
        let tree = tpl.apply(&[0, b'h', b'i', 0, 0xFF]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let body = tree.fields.iter().find(|f| f.name == "body").unwrap();
        assert_eq!(body.value, Some(TemplateValue::Str("hi".to_string())));
        assert_eq!(body.len, 3);
    }

    #[test]
    fn lazy_instance_resolves_after_later_parent_field_decodes() {
        // ZIP gp_flags shape: the instance condition reads a parent seq
        // field decoded after the child type; a sibling field then
        // references the instance itself.
        let ksy = "seq:\n  - id: child\n    type: c\n  - id: mode\n    type: u1\n  - id: extra\n    type: u1\n    if: child.enabled\ntypes:\n  c:\n    seq:\n      - id: raw\n        type: u1\n    instances:\n      enabled:\n        value: _parent.mode == 1\n      gated:\n        value: raw + 1\n        if: _parent.mode == 1\n";
        let tpl = parse_ksy(ksy).unwrap();
        fn error_nodes(fields: &[FieldNode]) -> usize {
            fields
                .iter()
                .map(|f| usize::from(f.error.is_some()) + error_nodes(&f.children))
                .sum()
        }
        let on = tpl.apply(&[10, 1, 99]);
        assert!(on.errors.is_empty(), "{:?}", on.errors);
        assert_eq!(error_nodes(&on.fields), 0);
        let child = on.fields.iter().find(|f| f.name == "child").unwrap();
        let inst = |name: &str| child.children.iter().find(|f| f.name == name).unwrap();
        assert_eq!(inst("enabled").value, Some(TemplateValue::UInt(1)));
        assert_eq!(inst("gated").value, Some(TemplateValue::UInt(11)));
        assert!(on.fields.iter().any(|f| f.name == "extra"));
        let off = tpl.apply(&[10, 0]);
        assert!(off.errors.is_empty(), "{:?}", off.errors);
        assert_eq!(error_nodes(&off.fields), 0);
        let child = off.fields.iter().find(|f| f.name == "child").unwrap();
        let inst = |name: &str| child.children.iter().find(|f| f.name == name).unwrap();
        assert_eq!(inst("enabled").value, Some(TemplateValue::UInt(0)));
        assert!(child.children.iter().all(|f| f.name != "gated"));
        assert!(off.fields.iter().all(|f| f.name != "extra"));
    }

    #[test]
    fn lazy_instance_cycle_fails_the_referencing_field() {
        let ksy = "seq:\n  - id: x\n    type: u1\n    if: a == 0\ninstances:\n  a:\n    value: b + 1\n  b:\n    value: a + 1\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[7]);
        assert_eq!(tree.errors.len(), 1, "{:?}", tree.errors);
        assert!(tree.errors[0].contains("instance cycle detected: a -> b -> a"), "{:?}", tree.errors);
    }

    #[test]
    fn unreferenced_broken_instance_has_no_node() {
        let ksy = "seq:\n  - id: v\n    type: u1\ninstances:\n  bad:\n    value: nope_undefined + 1\n  good:\n    value: v * 3\n";
        let tree = parse_ksy(ksy).unwrap().apply(&[5]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let names: Vec<&str> = tree.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["v", "good"]);
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(15)));
    }

}
