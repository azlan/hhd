//! ImHex Pattern Language (`.hexpat`) front-end for the template engine.
//!
//! Clean-room implementation written from the documented syntax of the
//! language only; no ImHex code or pattern files were copied (ImHex core
//! and its pattern database are GPL-2.0). Users supply their own `.hexpat`
//! files at runtime. Like the `.ksy` front-end in [`crate::ksy`], this
//! compiler targets the shared [`Template`] AST, so decoding behaviour,
//! partial trees on out-of-bounds data and node shapes are identical.
//!
//! Supported subset:
//! - Lexer: identifiers, decimal/hex (`0x`)/binary (`0b`)/octal (`0o`)
//!   integer literals with `_` separators and `u`/`l` suffixes, float
//!   literals (optional `f`/`d` suffix), string and character literals,
//!   `//` and `/* */` comments, and `#pragma endian little|big`
//!   (`le`/`be` spellings also accepted). Other `#pragma` directives are
//!   ignored; a pragma changes the default endianness for the declarations
//!   that follow it.
//! - Per-declaration endianness prefixes, which are real .hexpat syntax:
//!   'be u32 x;' / 'le u16 y;' override the pragma default for that field.
//! - Unions: 'union Name { ... };' (and arrays of unions, unions nested
//!   in structs and vice versa). Every member decodes at the union's
//!   start offset; the union's size is the maximum member size and each
//!   member keeps its own offset/length in the tree.
//! - Bitfields: 'bitfield Name { a : 3; b : 5; };' used as 'Name x;',
//!   anonymous inline 'bitfield { a : 3; } x;', typed members
//!   ('unsigned a : 3;', 'signed b : 4;', 'bool c : 1;',
//!   'SomeEnum d : 8;', regular interleaved fields), and 'Type name :
//!   bits;' bit slices in struct/union bodies. Packing is contiguous
//!   (a following non-bit field aligns to the next byte boundary).
//!   Order is set by the real '#pragma bitfield_order right_to_left'
//!   (default) / 'left_to_right' directive (there is no 'bit-endian'
//!   directive): right_to_left packs the first field into the least
//!   significant bits, left_to_right into the most significant bits.
//! - '#include "other.hexpat"' resolved relative to the including
//!   file (via parse_hexpat_from_file); include cycles are an error
//!   and nesting is capped. Angle-bracket system includes are deferred.
//! - Tiny std subset in expressions: 'std::mem::size_of(x)' (same as
//!   'sizeof(x)'; a built-in type name gives its byte size),
//!   'std::mem::size()' (data size), 'std::endian::little'/'big'
//!   (= 1/0) and 'std::mem::Endian::Little'/'Big'/'Native' (= 1/0/2,
//!   the std enum order). All other 'std::...' names are deferred.
//! - The top level is an implicit struct body: declarations decode
//!   sequentially from offset 0, so both plain top-level fields and a
//!   single placed-type declaration such as `Header header;` work.
//! - Type definitions: `struct Name { ... };` and
//!   `enum Name : u8 { A = 1, B = 0x10 };` (the colon and base may be
//!   dropped, in which case the underlying type defaults to `u8`).
//!   Enum members without a value continue from the previous member
//!   (the first member is 0). Enum-typed fields decode their underlying
//!   integer and carry the member label on the node (`enum_label`).
//! - Fields: `u8`/`s8`/`u16`/`s16`/`u24`/`s24`/`u32`/`s32`/`u48`/`s48`/
//!   `u64`/`s64`, `float`, `double` (also `f32`/`f64` spellings), `bool`,
//!   `char` (1-byte text) and `char16` (2-byte UTF-16 text in the field
//!   endianness), user struct/enum types, comma-separated declarators
//!   (`u32 x, y;`) and arrays `Type name[expr];` whose size is a literal
//!   or any expression over earlier fields. Multi-dimensional arrays
//!   (`u16 grid[rows][cols];`) are flattened to one element list with
//!   the written type name preserved. Anonymous `padding[N];` decodes
//!   as raw bytes under a generated name (`_pad_1`, `_pad_2`, ...).
//! - Placement: `Type name @ expr;` (also on arrays, structs, pointers
//!   and `padding[N] @ expr;`) seeks before decoding. The expression
//!   is absolute within the current stream (stream base + value; base 0
//!   at the top level), and after decoding the cursor continues right
//!   after the decoded bytes - this engine's documented choice, which
//!   differs from ImHex calculated pointers inside a struct (those do
//!   not contribute to the struct's size there). An out-of-bounds
//!   placement is a field error node, like other out-of-bounds reads.
//! - Pointers (real ImHex syntax `Type *name : PtrType @ expr;`, plus
//!   the shorthands `Type *name @ expr;` and `Type *name;` with a
//!   default `u32` storage type): the integer storage (the `: PtrType`
//!   type, in the current endianness unless prefixed `le`/`be`) is
//!   decoded at the field's own (possibly placed) offset and its value
//!   is a stream-relative target offset. The node carries that stored
//!   address as its value (expressions see the address) and one child
//!   '*name' decoded at the target; the cursor advances past the
//!   storage only. A bad target (past the end, negative) errors the
//!   child, not the pointer. Pointer-to-pointer and expression
//!   dereference (`*p`, `p->field`) are deferred.
//! - Type aliases: `using Alias = [le|be] Type;` (chains allowed;
//!   alias targets may be built-ins, enums or structs) and the forward
//!   declaration `using Name;`. Aliases are file-global wherever the
//!   statement appears and are usable as any field type, enum base,
//!   bitfield member type, pointer (pointee or storage) type and in
//!   `sizeof(...)` for built-in targets.
//! - `$` in expressions is the current stream-relative offset
//!   (`_io.pos` here), evaluated at the field/seek point; `$[n]`
//!   byte reads are deferred.
//! - Conditionals: `if (expr) { ... }` blocks, single-statement forms
//!   (`if (expr) u8 x;`), `else if` chains and `else`, at the top level
//!   and inside structs. Branch fields get the branch condition (with
//!   earlier conditions negated for `else` branches); a field whose
//!   condition is false produces no node.
//! - Expressions are translated token-wise into the shared expression
//!   subset ([`crate::expr`]): `&&` -> `and`, `||` -> `or`, prefix `!`
//!   -> `not`, `true`/`false` -> `1`/`0`, `Enum::Member` -> its numeric
//!   value, `parent.field` -> `_parent.field`, `sizeof(x)` ->
//!   `_sizeof(x)`, and prefix `~x` -> `(-(x) - 1)`. Member access,
//!   indexing, arithmetic, comparison, bitwise/shift operators,
//!   parentheses and the ternary operator are supported.
//!
//! Type-name rendering follows the template DSL convention: a field
//! whose endianness was forced with a `le`/`be` prefix that differs
//! from the pragma default is spelled e.g. `u16le`/`u32be`; arrays keep
//! their written dimensions (`u8[4]`, `Point[count]`).
//!
//! Deliberately deferred (each produces a clear parse error naming the
//! construct and its line): 'match' statements, other preprocessor
//! directives besides '#pragma endian' / '#pragma bitfield_order' /
//! '#include "..."', angle-bracket system includes, the rest of the
//! standard library ('std::...' names and functions beyond the tiny
//! subset above), user functions ('fn'/'auto'), loops and other
//! statements, namespaces and scoped type names, templates/generics
//! ('Type<...>'), attributes ('[[...]]', including
//! '[[left_to_right]]'), field initializers/assignments, unsized
//! arrays ('Type x[];'), enum ranges ('A = 0x00 ... 0x7F'), 96/128-bit
//! integers and 'sizeof(UserType)' (the engine's integer primitives
//! are at most 8 bytes; 'sizeof(builtin)' and alias-to-built-in are
//! supported). Bitfield approximations: nested bitfields and regular
//! interleaved fields start at the next byte boundary, a bitfield's
//! size rounds up to whole bytes, and bit slices cannot be placed.

use crate::expr::{parse_expr, Env, Value as ExprValue};
use crate::inspector::Endian;
use crate::template::{Count, FieldSpec, Kind, Prim, StrEnc, Template, TemplateError, TypeDef};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Maximum nested #include depth (cycles are caught earlier).
const MAX_INCLUDE_DEPTH: usize = 16;

fn err(line: usize, message: impl Into<String>) -> TemplateError {
    TemplateError {
        line,
        message: message.into(),
    }
}

// -- lexer -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum TokKind {
    Ident(String),
    Int(i128),
    /// Cleaned literal text (suffixes and `_` separators removed).
    Float(String),
    Str(String),
    Sym(String),
    PragmaEndian(Endian),
    /// '#pragma bitfield_order right_to_left' (Little) / 'left_to_right' (Big).
    PragmaBitfieldOrder(Endian),
    /// '#include': path plus system (angle-bracket) flag.
    Include(String, bool),
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    line: usize,
}

impl Token {
    fn text(&self) -> String {
        match &self.kind {
            TokKind::Ident(s) | TokKind::Sym(s) => s.clone(),
            TokKind::Int(v) => v.to_string(),
            TokKind::Float(s) => s.clone(),
            TokKind::Str(s) => format!("\"{s}\""),
            TokKind::PragmaEndian(e) => match e {
                Endian::Little => "#pragma endian little".to_string(),
                Endian::Big => "#pragma endian big".to_string(),
            },
            TokKind::PragmaBitfieldOrder(e) => match e {
                Endian::Little => "#pragma bitfield_order right_to_left".to_string(),
                Endian::Big => "#pragma bitfield_order left_to_right".to_string(),
            },
            TokKind::Include(path, system) => {
                if *system {
                    format!("#include <{path}>")
                } else {
                    format!("#include \"{path}\"")
                }
            }
            TokKind::Eof => "end of input".to_string(),
        }
    }

    fn is_sym(&self, s: &str) -> bool {
        matches!(&self.kind, TokKind::Sym(x) if x == s)
    }

    fn ident(&self) -> Option<&str> {
        match &self.kind {
            TokKind::Ident(s) => Some(s),
            _ => None,
        }
    }
}

/// Read one escape sequence (the backslash is at `*i`); advances past it.
fn read_escape(src: &str, i: &mut usize, line: usize) -> Result<char, TemplateError> {
    let bytes = src.as_bytes();
    *i += 1; // backslash
    if *i >= bytes.len() {
        return Err(err(line, "trailing backslash in literal"));
    }
    let esc = bytes[*i] as char;
    *i += 1;
    let read_hex = |i: &mut usize, n: usize| -> Result<u32, TemplateError> {
        let mut value = 0u32;
        for _ in 0..n {
            if *i >= bytes.len() {
                return Err(err(line, "unterminated hex escape in literal"));
            }
            let d = (bytes[*i] as char)
                .to_digit(16)
                .ok_or_else(|| err(line, "invalid hex escape in literal"))?;
            value = value * 16 + d;
            *i += 1;
        }
        Ok(value)
    };
    match esc {
        'n' => Ok('\n'),
        't' => Ok('\t'),
        'r' => Ok('\r'),
        '0' => Ok('\0'),
        '\\' => Ok('\\'),
        '"' => Ok('"'),
        '\'' => Ok('\''),
        'x' => Ok(read_hex(i, 2)? as u8 as char),
        'u' => {
            let value = if *i < bytes.len() && bytes[*i] == b'{' {
                *i += 1;
                let mut value = 0u32;
                let mut any = false;
                while *i < bytes.len() && bytes[*i] != b'}' {
                    let d = (bytes[*i] as char)
                        .to_digit(16)
                        .ok_or_else(|| err(line, "invalid \\u escape in literal"))?;
                    value = value * 16 + d;
                    any = true;
                    *i += 1;
                }
                if *i >= bytes.len() || !any {
                    return Err(err(line, "invalid \\u escape in literal"));
                }
                *i += 1; // }
                value
            } else {
                read_hex(i, 4)?
            };
            char::from_u32(value).ok_or_else(|| err(line, "invalid \\u escape in literal"))
        }
        other => Err(err(
            line,
            format!("unsupported escape '\\{other}' in literal"),
        )),
    }
}

fn lex_number(src: &str, i: &mut usize, line: usize) -> Result<TokKind, TemplateError> {
    let bytes = src.as_bytes();
    let start = *i;
    let byte_at = |i: usize| -> u8 {
        if i < bytes.len() {
            bytes[i]
        } else {
            0
        }
    };
    // Radix-prefixed integers: 0x.., 0b.., 0o...
    if bytes[start] == b'0'
        && start + 1 < bytes.len()
        && matches!(bytes[start + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
    {
        let (radix, kind) = match bytes[start + 1] {
            b'x' | b'X' => (16, "hexadecimal"),
            b'b' | b'B' => (2, "binary"),
            _ => (8, "octal"),
        };
        *i += 2;
        let digits_start = *i;
        while *i < bytes.len() {
            let c = bytes[*i] as char;
            if c == '_' || c.is_digit(radix) {
                *i += 1;
            } else {
                break;
            }
        }
        if *i == digits_start {
            return Err(err(
                line,
                format!("invalid {kind} literal '0{}'", bytes[start + 1] as char),
            ));
        }
        while *i < bytes.len() && matches!(bytes[*i], b'u' | b'U' | b'l' | b'L') {
            *i += 1;
        }
        if *i < bytes.len() && (bytes[*i].is_ascii_alphanumeric() || bytes[*i] == b'_') {
            return Err(err(
                line,
                format!("invalid {kind} literal '{}'", &src[start..=*i]),
            ));
        }
        let digits = src[digits_start..*i]
            .trim_end_matches(|c| matches!(c, 'u' | 'U' | 'l' | 'L'))
            .replace('_', "");
        let value = i128::from_str_radix(&digits, radix).map_err(|_| {
            err(
                line,
                format!("{kind} literal '{}' is too large", &src[start..*i]),
            )
        })?;
        return Ok(TokKind::Int(value));
    }
    // Decimal integers and floats (including `.5` forms).
    let mut is_float = false;
    if bytes[start] == b'.' {
        is_float = true;
        *i += 1;
        while byte_at(*i).is_ascii_digit() || byte_at(*i) == b'_' {
            *i += 1;
        }
    } else {
        while byte_at(*i).is_ascii_digit() || byte_at(*i) == b'_' {
            *i += 1;
        }
        // Fraction: '.' followed by a digit (so `1.to_i` stays a call).
        if byte_at(*i) == b'.' && byte_at(*i + 1).is_ascii_digit() {
            is_float = true;
            *i += 1;
            while byte_at(*i).is_ascii_digit() || byte_at(*i) == b'_' {
                *i += 1;
            }
        }
    }
    if matches!(byte_at(*i), b'e' | b'E') {
        let mut j = *i + 1;
        if matches!(byte_at(j), b'+' | b'-') {
            j += 1;
        }
        if byte_at(j).is_ascii_digit() {
            is_float = true;
            *i = j;
            while byte_at(*i).is_ascii_digit() || byte_at(*i) == b'_' {
                *i += 1;
            }
        }
    }
    let suffix_start = *i;
    if is_float {
        if matches!(byte_at(*i), b'f' | b'F' | b'd' | b'D') {
            *i += 1;
        }
    } else if matches!(byte_at(*i), b'f' | b'F' | b'd' | b'D')
        && !(byte_at(*i + 1).is_ascii_alphanumeric() || byte_at(*i + 1) == b'_')
    {
        is_float = true;
        *i += 1;
    } else {
        while matches!(byte_at(*i), b'u' | b'U' | b'l' | b'L') {
            *i += 1;
        }
    }
    if *i < bytes.len() && (bytes[*i].is_ascii_alphanumeric() || bytes[*i] == b'_') {
        return Err(err(
            line,
            format!("invalid numeric literal '{}'", &src[start..=*i]),
        ));
    }
    let text = src[start..suffix_start].replace('_', "");
    if is_float {
        if text.parse::<f64>().is_err() {
            return Err(err(line, format!("invalid float literal '{text}'")));
        }
        Ok(TokKind::Float(text))
    } else {
        text.parse::<i128>()
            .map(TokKind::Int)
            .map_err(|_| err(line, format!("integer literal '{text}' is too large")))
    }
}

fn handle_directive(text: &str, line: usize, out: &mut Vec<Token>) -> Result<(), TemplateError> {
    let body = text[1..].trim(); // strip '#'
    let mut words = body.split_whitespace();
    match words.next() {
        Some("pragma") => match words.next() {
            Some("endian") => {
                let value = words
                    .next()
                    .ok_or_else(|| err(line, "#pragma endian requires 'little' or 'big'"))?;
                let endian = match value.to_ascii_lowercase().as_str() {
                    "little" | "le" => Endian::Little,
                    "big" | "be" => Endian::Big,
                    _ => {
                        return Err(err(
                            line,
                            format!("invalid endian '{value}' in #pragma endian (expected 'little' or 'big')"),
                        ))
                    }
                };
                out.push(Token {
                    kind: TokKind::PragmaEndian(endian),
                    line,
                });
                Ok(())
            }
            Some("bitfield_order") => {
                // The real directive (there is no '#pragma bit-endian'):
                // right_to_left packs the first field least-significant,
                // left_to_right most-significant.
                let value = words.next().ok_or_else(|| {
                    err(
                        line,
                        "#pragma bitfield_order requires 'right_to_left' or 'left_to_right'",
                    )
                })?;
                let order = match value.to_ascii_lowercase().as_str() {
                    "right_to_left" | "least_to_most_significant" => Endian::Little,
                    "left_to_right" | "most_to_least_significant" => Endian::Big,
                    _ => {
                        return Err(err(
                            line,
                            format!("invalid bitfield_order '{value}' in #pragma bitfield_order (expected 'right_to_left' or 'left_to_right')"),
                        ))
                    }
                };
                out.push(Token {
                    kind: TokKind::PragmaBitfieldOrder(order),
                    line,
                });
                Ok(())
            }
            // Other pragmas are ignored.
            _ => Ok(()),
        },
        Some("include") => {
            // body starts with the word 'include'; the rest is the operand.
            let rest = body["include".len()..].trim();
            let (path, system) = if let Some(quoted) = rest.strip_prefix('"') {
                let end = quoted.find('"').ok_or_else(|| {
                    err(line, "unterminated quoted path in #include (expected #include \"file\")")
                })?;
                (
                    quoted[..end].replace("\\\"", "\"").replace("\\\\", "\\"),
                    false,
                )
            } else if let Some(angle) = rest.strip_prefix('<') {
                let end = angle.find('>').ok_or_else(|| {
                    err(line, "unterminated '<...>' path in #include (expected #include <file>)")
                })?;
                (angle[..end].trim().to_string(), true)
            } else {
                return Err(err(
                    line,
                    format!("malformed #include '{rest}' (expected #include \"file\" or #include <file>)"),
                ));
            };
            if path.is_empty() {
                return Err(err(line, "empty path in #include"));
            }
            out.push(Token {
                kind: TokKind::Include(path, system),
                line,
            });
            Ok(())
        }
        Some(other) => Err(err(
            line,
            format!("unsupported preprocessor directive '#{other}' (only '#pragma endian', '#pragma bitfield_order' and '#include' are supported)"),
        )),
        None => Err(err(line, "unsupported preprocessor directive '#'")),
    }
}

fn lex(src: &str) -> Result<Vec<Token>, TemplateError> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && bytes.get(i + 1) == Some(&b'*') {
            let start_line = line;
            i += 2;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    closed = true;
                    break;
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err(err(start_line, "unterminated /* */ comment"));
            }
            continue;
        }
        if c == '#' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            handle_directive(&src[start..i], line, &mut out)?;
            continue;
        }
        if c == '"' {
            let start_line = line;
            i += 1;
            let mut value = String::new();
            loop {
                if i >= bytes.len() || bytes[i] == b'\n' {
                    return Err(err(start_line, "unterminated string literal"));
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\\' {
                    value.push(read_escape(src, &mut i, start_line)?);
                } else {
                    let ch = src[i..].chars().next().unwrap();
                    value.push(ch);
                    i += ch.len_utf8();
                }
            }
            out.push(Token {
                kind: TokKind::Str(value),
                line: start_line,
            });
            continue;
        }
        if c == '\'' {
            let start_line = line;
            i += 1;
            if i >= bytes.len() || bytes[i] == b'\n' {
                return Err(err(start_line, "unterminated character literal"));
            }
            if bytes[i] == b'\'' {
                return Err(err(start_line, "empty character literal ''"));
            }
            let value = if bytes[i] == b'\\' {
                read_escape(src, &mut i, start_line)?
            } else {
                let ch = src[i..].chars().next().unwrap();
                i += ch.len_utf8();
                ch
            };
            if i >= bytes.len() || bytes[i] != b'\'' {
                return Err(err(
                    start_line,
                    "character literal must contain exactly one character",
                ));
            }
            i += 1;
            out.push(Token {
                kind: TokKind::Int(value as i128),
                line: start_line,
            });
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()))
        {
            let kind = lex_number(src, &mut i, line)?;
            out.push(Token { kind, line });
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token {
                kind: TokKind::Ident(src[start..i].to_string()),
                line,
            });
            continue;
        }
        // Punctuation, longest match first.
        let three = src.get(i..i + 3).unwrap_or("");
        let two = src.get(i..i + 2).unwrap_or("");
        if matches!(three, "..." | "<<=" | ">>=") {
            out.push(Token {
                kind: TokKind::Sym(three.to_string()),
                line,
            });
            i += 3;
            continue;
        }
        if matches!(
            two,
            "::" | "=="
                | "!="
                | "<="
                | ">="
                | "<<"
                | ">>"
                | "&&"
                | "||"
                | "->"
                | "++"
                | "--"
                | "+="
                | "-="
                | "*="
                | "/="
                | "%="
                | "&="
                | "|="
                | "^="
        ) {
            out.push(Token {
                kind: TokKind::Sym(two.to_string()),
                line,
            });
            i += 2;
            continue;
        }
        if "+-*/%&|^~!<>=?:;,.()[]{}@$".contains(c) {
            out.push(Token {
                kind: TokKind::Sym(c.to_string()),
                line,
            });
            i += 1;
            continue;
        }
        return Err(err(line, format!("unexpected character '{c}'")));
    }
    out.push(Token {
        kind: TokKind::Eof,
        line,
    });
    Ok(out)
}

// -- parser ------------------------------------------------------------------

const RESERVED_NAMES: &[&str] = &[
    "struct",
    "enum",
    "union",
    "bitfield",
    "namespace",
    "using",
    "fn",
    "auto",
    "if",
    "else",
    "match",
    "while",
    "for",
    "do",
    "return",
    "break",
    "continue",
    "const",
    "static",
    "let",
    "typedef",
    "template",
    "le",
    "be",
    "true",
    "false",
    "and",
    "or",
    "not",
    "padding",
    "sizeof",
    "u8",
    "u16",
    "u24",
    "u32",
    "u48",
    "u64",
    "u96",
    "u128",
    "s8",
    "s16",
    "s24",
    "s32",
    "s48",
    "s64",
    "s96",
    "s128",
    "f32",
    "f64",
    "float",
    "double",
    "bool",
    "char",
    "char16",
];

/// Whether `name` spells a built-in integer/float type (also used to tell a
/// bare enum base `enum E u8 { ... }` from the member list).
fn is_builtin_type_name(name: &str) -> bool {
    if matches!(
        name,
        "float" | "double" | "f32" | "f64" | "bool" | "char" | "char16" | "padding"
    ) {
        return true;
    }
    let digits = name
        .strip_prefix(['u', 's'])
        .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    digits.is_some()
}

#[derive(Debug, Clone)]
struct EnumDef {
    prim: Prim,
    endian: Endian,
    /// Value -> member name.
    labels: HashMap<i128, String>,
}

/// A `using` alias: `using Name = [le|be] Target;`, or the forward
/// declaration `using Name;` (target `None`) fulfilled by a later
/// struct/union/bitfield/enum definition of that name.
#[derive(Debug, Clone)]
struct AliasDef {
    target: Option<String>,
    endian: Option<Endian>,
}

/// Classification of a written type name.
#[derive(Debug, Clone)]
enum TyInfo {
    Prim(Prim),
    Bool,
    /// Element size in bytes (1 for `char`, 2 for `char16`).
    Char(u64),
    /// A struct or enum name; enums are converted in the fix-up pass.
    User(String),
}

fn classify_type(name: &str, line: usize) -> Result<TyInfo, TemplateError> {
    match name {
        "bool" => return Ok(TyInfo::Bool),
        "char" => return Ok(TyInfo::Char(1)),
        "char16" => return Ok(TyInfo::Char(2)),
        "float" | "f32" => return Ok(TyInfo::Prim(Prim::Float(4))),
        "double" | "f64" => return Ok(TyInfo::Prim(Prim::Float(8))),
        _ => {}
    }
    let (signed, rest) = if let Some(rest) = name.strip_prefix('u') {
        (false, rest)
    } else if let Some(rest) = name.strip_prefix('s') {
        (true, rest)
    } else {
        return Ok(TyInfo::User(name.to_string()));
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(TyInfo::User(name.to_string()));
    }
    let bits: u32 = rest.parse().unwrap_or(0);
    let size = match bits {
        8 => 1,
        16 => 2,
        24 => 3,
        32 => 4,
        48 => 6,
        64 => 8,
        96 | 128 => {
            return Err(err(
                line,
                format!(
                    "{bits}-bit integers are not supported by the template engine yet (deferred)"
                ),
            ))
        }
        _ => return Ok(TyInfo::User(name.to_string())),
    };
    let prim = if signed {
        Prim::Int(size)
    } else {
        Prim::UInt(size)
    };
    Ok(TyInfo::Prim(prim))
}

/// Byte size of a built-in type name, for sizeof(type) with built-ins.
fn builtin_type_size(name: &str) -> Option<i128> {
    let size = match name {
        "bool" | "char" => 1,
        "char16" => 2,
        "float" | "f32" => 4,
        "double" | "f64" => 8,
        _ => {
            let rest = name.strip_prefix(['u', 's'])?;
            match rest {
                "8" => 1,
                "16" => 2,
                "24" => 3,
                "32" => 4,
                "48" => 6,
                "64" => 8,
                _ => return None,
            }
        }
    };
    Some(size)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockEnd {
    Eof,
    Brace,
}

#[derive(Debug, Clone)]
struct Dim {
    count: Count,
    /// Translated expression source (for type names and char sizing).
    src: String,
    line: usize,
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    /// Current `#pragma endian` default for following declarations.
    endian: Endian,
    /// Current '#pragma bitfield_order' (Little = right_to_left, the
    /// default; Big = left_to_right) for following bitfield/slice fields.
    bitfield_order: Endian,
    /// The first pragma seen (the template-level endianness).
    template_endian: Option<Endian>,
    types: HashMap<String, TypeDef>,
    type_order: Vec<String>,
    enums: HashMap<String, EnumDef>,
    /// `using` type aliases (pre-scanned plus registered as parsed, for
    /// aliases contributed by included files).
    aliases: HashMap<String, AliasDef>,
    /// Enum names from a pre-scan, for forward references in messages.
    enum_names: HashSet<String>,
    pad_counter: usize,
    anon_counter: usize,
    depth: usize,
    /// Directory of the root file, for resolving quoted #includes.
    /// None for parse_hexpat (source string), where includes error.
    base_dir: Option<PathBuf>,
    /// Canonical paths already included (include-once, like '#pragma once').
    include_seen: HashSet<PathBuf>,
    /// Canonical paths of files currently being expanded (cycle guard);
    /// index 0 is the root file when parsing from a file.
    include_ancestors: Vec<PathBuf>,
    /// Open included ranges: (canonical path, exclusive end token index,
    /// directory of that file for its own nested quoted includes).
    include_frames: Vec<(PathBuf, usize, PathBuf)>,
    /// (bitfield def, field, enum, line) for enum-typed bitfield members
    /// whose enum is defined later; resolved in the fix-up pass.
    pending_enum_bits: Vec<(String, String, String, usize)>,
    /// Bitfield definition currently being parsed, for pending_enum_bits.
    bitfield_enum_context: Option<String>,
}

impl Parser {
    fn new(toks: Vec<Token>) -> Self {
        Self {
            toks,
            pos: 0,
            endian: Endian::Little,
            bitfield_order: Endian::Little,
            template_endian: None,
            types: HashMap::new(),
            type_order: Vec::new(),
            enums: HashMap::new(),
            aliases: HashMap::new(),
            enum_names: HashSet::new(),
            pad_counter: 0,
            anon_counter: 0,
            depth: 0,
            base_dir: None,
            include_seen: HashSet::new(),
            include_ancestors: Vec::new(),
            include_frames: Vec::new(),
            pending_enum_bits: Vec::new(),
            bitfield_enum_context: None,
        }
    }

    fn prescan(&mut self) -> Result<(), TemplateError> {
        for w in self.toks.windows(2) {
            if let (Some(name), Some(next)) = (w[0].ident(), w[1].ident()) {
                if name == "enum" {
                    self.enum_names.insert(next.to_string());
                }
            }
        }
        // Pre-scan 'using' aliases so they are usable before their
        // definition point as well (aliases spliced in later by
        // #include are registered when their statement is parsed).
        let mut i = 0usize;
        while i < self.toks.len() {
            if self.toks[i].ident() == Some("using") {
                let line = self.toks[i].line;
                let name_at = |j: usize| {
                    self.toks.get(j).and_then(|t| t.ident()).map(|s| s.to_string())
                };
                // Forward declaration: using Name ;
                if let (Some(name), true) = (
                    name_at(i + 1),
                    self.toks.get(i + 2).is_some_and(|t| t.is_sym(";")),
                ) {
                    self.register_alias(name, None, None, line)?;
                    i += 3;
                    continue;
                }
                // Definition: using Name = [le|be] Target ;
                if let Some(name) = name_at(i + 1) {
                    if self.toks.get(i + 2).is_some_and(|t| t.is_sym("=")) {
                        let mut j = i + 3;
                        let mut endian = None;
                        if let Some(word) = name_at(j).filter(|w| w == "le" || w == "be") {
                            endian = Some(if word == "le" {
                                Endian::Little
                            } else {
                                Endian::Big
                            });
                            j += 1;
                        }
                        if let (Some(target), true) = (
                            name_at(j),
                            self.toks.get(j + 1).is_some_and(|t| t.is_sym(";")),
                        ) {
                            self.register_alias(name, Some(target), endian, line)?;
                            i = j + 2;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
        Ok(())
    }

    /// Register a 'using' alias. Re-registering the same alias (the
    /// pre-scan plus the parsed statement) is fine; a forward
    /// declaration may be upgraded by its definition (or vice versa).
    fn register_alias(
        &mut self,
        name: String,
        target: Option<String>,
        endian: Option<Endian>,
        line: usize,
    ) -> Result<(), TemplateError> {
        if let Some(existing) = self.aliases.get(&name) {
            let same = existing.target == target && existing.endian == endian;
            let upgrade = existing.target.is_none() && target.is_some();
            let redundant_forward = existing.target.is_some() && target.is_none();
            if same || upgrade || redundant_forward {
                if upgrade {
                    self.aliases
                        .insert(name, AliasDef { target, endian });
                }
                return Ok(());
            }
            return Err(err(line, format!("duplicate 'using' alias '{name}'")));
        }
        self.aliases.insert(name, AliasDef { target, endian });
        Ok(())
    }

    /// Resolve a name through the 'using' alias chain to (ultimate
    /// type name, forced endianness from the chain), or None when the
    /// name is not an alias. A chain ending at a forward-declared name
    /// resolves to that name itself.
    fn resolve_alias(
        &self,
        name: &str,
        line: usize,
    ) -> Result<Option<(String, Option<Endian>)>, TemplateError> {
        if !self.aliases.contains_key(name) {
            return Ok(None);
        }
        let mut visited: Vec<String> = Vec::new();
        let mut current = name.to_string();
        let mut endian: Option<Endian> = None;
        loop {
            if visited.contains(&current) {
                return Err(err(
                    line,
                    format!(
                        "type alias cycle detected at '{current}' (chain: {})",
                        visited.join(" -> ")
                    ),
                ));
            }
            visited.push(current.clone());
            let Some(def) = self.aliases.get(&current) else {
                return Ok(Some((current, endian)));
            };
            if endian.is_none() {
                endian = def.endian;
            }
            match &def.target {
                Some(target) => current = target.clone(),
                None => return Ok(Some((current, endian))),
            }
        }
    }

    fn alias_ultimate(&self, name: &str) -> Option<String> {
        self.resolve_alias(name, 0).ok().flatten().map(|(ult, _)| ult)
    }

    /// Classify a written type name, resolving 'using' aliases first.
    /// Returns the classification plus any alias-forced endianness.
    fn classify_named(
        &self,
        name: &str,
        line: usize,
    ) -> Result<(TyInfo, Option<Endian>), TemplateError> {
        match self.resolve_alias(name, line)? {
            Some((ultimate, endian)) => Ok((classify_type(&ultimate, line)?, endian)),
            None => Ok((classify_type(name, line)?, None)),
        }
    }

    /// Byte size of an alias whose ultimate target is a built-in type.
    fn alias_builtin_size(&self, name: &str) -> Option<i128> {
        builtin_type_size(&self.alias_ultimate(name)?)
    }

    /// Reject a type definition whose name collides with a completed
    /// 'using' alias; a forward-declared alias is fulfilled by it.
    fn claim_type_name(&mut self, name: &str, line: usize) -> Result<(), TemplateError> {
        if let Some(def) = self.aliases.get(name) {
            if def.target.is_some() {
                return Err(err(
                    line,
                    format!("duplicate type name '{name}': already defined by a 'using' alias"),
                ));
            }
            self.aliases.remove(name);
        }
        Ok(())
    }

    fn peek(&self) -> &Token {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn peek_at(&self, n: usize) -> &Token {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let tok = self.toks[self.pos.min(self.toks.len() - 1)].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek().kind, TokKind::Eof)
    }

    fn at_sym(&self, s: &str) -> bool {
        self.peek().is_sym(s)
    }

    fn at_ident(&self, s: &str) -> bool {
        self.peek().ident() == Some(s)
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        if self.at_sym(s) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_ident(&mut self, s: &str) -> bool {
        if self.at_ident(s) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, s: &str, what: &str) -> Result<Token, TemplateError> {
        let tok = self.peek().clone();
        if tok.is_sym(s) {
            Ok(self.bump())
        } else {
            Err(err(
                tok.line,
                format!("expected '{s}' {what}, found '{}'", tok.text()),
            ))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<(String, usize), TemplateError> {
        let tok = self.peek().clone();
        match tok.ident() {
            Some(name) => {
                let name = name.to_string();
                self.bump();
                Ok((name, tok.line))
            }
            None => Err(err(
                tok.line,
                format!("expected {what}, found '{}'", tok.text()),
            )),
        }
    }

    fn check_name(&self, name: &str, line: usize, what: &str) -> Result<(), TemplateError> {
        if RESERVED_NAMES.contains(&name) {
            return Err(err(line, format!("{what} name '{name}' is reserved")));
        }
        Ok(())
    }

    fn skip_pragmas(&mut self) {
        loop {
            match self.peek().kind.clone() {
                TokKind::PragmaEndian(endian) => {
                    self.bump();
                    if self.template_endian.is_none() {
                        self.template_endian = Some(endian);
                    }
                    self.endian = endian;
                }
                TokKind::PragmaBitfieldOrder(order) => {
                    self.bump();
                    self.bitfield_order = order;
                }
                _ => break,
            }
        }
    }

    fn pop_finished_include_frames(&mut self) {
        while let Some((path, end, _)) = self.include_frames.last() {
            if self.pos < *end {
                break;
            }
            let path = path.clone();
            self.include_frames.pop();
            if let Some(idx) = self.include_ancestors.iter().rposition(|p| *p == path) {
                if idx > 0 {
                    self.include_ancestors.remove(idx);
                }
            }
        }
    }

    /// Directory that a quoted #include at the cursor resolves against:
    /// the deepest still-open included file's directory, else the root's.
    fn include_base_dir(&self) -> Option<PathBuf> {
        for (_, end, dir) in self.include_frames.iter().rev() {
            if self.pos < *end {
                return Some(dir.clone());
            }
        }
        self.base_dir.clone()
    }

    /// Expand any #include tokens at the cursor by splicing the included
    /// file's tokens into the stream (textual inclusion, so included
    /// top-level fields/types/pragmas take effect at that point).
    fn expand_includes(&mut self) -> Result<(), TemplateError> {
        loop {
            self.pop_finished_include_frames();
            let (path, system) = match self.peek().kind.clone() {
                TokKind::Include(path, system) => (path, system),
                _ => break,
            };
            let line = self.peek().line;
            self.bump();
            if system {
                return Err(err(
                    line,
                    format!("#include <{path}> system includes are not supported in this hexpat subset yet (deferred); use a quoted relative #include resolved by parse_hexpat_from_file"),
                ));
            }
            let Some(base) = self.include_base_dir() else {
                return Err(err(
                    line,
                    format!("#include \"{path}\" cannot be resolved from a source string; use parse_hexpat_from_file so includes resolve relative to the including file"),
                ));
            };
            let raw_path = Path::new(&path);
            let resolved = if raw_path.is_absolute() {
                raw_path.to_path_buf()
            } else {
                base.join(raw_path)
            };
            let key = std::fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
            if self.include_ancestors.contains(&key) {
                return Err(err(
                    line,
                    format!("#include cycle detected: '{path}' (resolved to '{}') is already being included", resolved.display()),
                ));
            }
            if self.include_seen.contains(&key) {
                // Included before (outside the current chain): skip, so a
                // shared header does not redefine its types.
                continue;
            }
            if self.include_frames.len() >= MAX_INCLUDE_DEPTH {
                return Err(err(
                    line,
                    format!("#include nesting exceeds the maximum depth of {MAX_INCLUDE_DEPTH} at '{path}'"),
                ));
            }
            let src = std::fs::read_to_string(&resolved).map_err(|e| {
                err(
                    line,
                    format!("cannot read included file '{path}' (resolved to '{}'): {e}", resolved.display()),
                )
            })?;
            let mut included = lex(&src).map_err(|e| {
                err(
                    e.line,
                    format!("in included file '{}': {}", resolved.display(), e.message),
                )
            })?;
            // Drop the included stream's EOF token; ours terminates input.
            if matches!(included.last().map(|t| &t.kind), Some(TokKind::Eof)) {
                included.pop();
            }
            let inserted = included.len();
            let insert_at = self.pos;
            for (_, end, _) in self.include_frames.iter_mut() {
                if *end > insert_at {
                    *end += inserted;
                }
            }
            for (offset, tok) in included.into_iter().enumerate() {
                self.toks.insert(insert_at + offset, tok);
            }
            let dir = resolved
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            self.include_seen.insert(key.clone());
            self.include_ancestors.push(key.clone());
            self.include_frames
                .push((key, insert_at + inserted, dir));
        }
        Ok(())
    }

    /// Collect expression tokens until a stop symbol at nesting depth 0
    /// (the stop symbol is not consumed).
    fn collect_until(&mut self, stops: &[&str]) -> Result<Vec<Token>, TemplateError> {
        let mut out = Vec::new();
        let (mut parens, mut brackets, mut braces) = (0i32, 0i32, 0i32);
        loop {
            let tok = self.peek().clone();
            if matches!(tok.kind, TokKind::Eof) {
                return Err(err(
                    tok.line,
                    "unexpected end of input inside an expression",
                ));
            }
            if parens == 0 && brackets == 0 && braces == 0 {
                if let TokKind::Sym(s) = &tok.kind {
                    if stops.contains(&s.as_str()) {
                        break;
                    }
                }
            }
            match &tok.kind {
                TokKind::Sym(s) if s == "(" => parens += 1,
                TokKind::Sym(s) if s == ")" => parens = (parens - 1).max(0),
                TokKind::Sym(s) if s == "[" => brackets += 1,
                TokKind::Sym(s) if s == "]" => brackets = (brackets - 1).max(0),
                TokKind::Sym(s) if s == "{" => braces += 1,
                TokKind::Sym(s) if s == "}" => braces = (braces - 1).max(0),
                _ => {}
            }
            out.push(self.bump());
        }
        Ok(out)
    }

    fn parse_expr_src(
        &self,
        src: &str,
        line: usize,
        context: &str,
    ) -> Result<crate::expr::Expr, TemplateError> {
        parse_expr(src).map_err(|e| err(line, format!("invalid {context} '{src}': {e}")))
    }

    fn build_condition(
        &self,
        stack: &[String],
        line: usize,
    ) -> Result<Option<crate::expr::Expr>, TemplateError> {
        if stack.is_empty() {
            return Ok(None);
        }
        let src = stack
            .iter()
            .map(|c| format!("({c})"))
            .collect::<Vec<_>>()
            .join(" and ");
        Ok(Some(self.parse_expr_src(&src, line, "condition")?))
    }

    /// Translate collected tokens into shared-expression source.
    /// `local_enum` is the (name, value->label map) of an enum currently
    /// being defined, for resolving `Name::Member` and bare members.
    fn tokens_to_src(
        &self,
        toks: &[Token],
        local_enum: Option<(&str, &HashMap<i128, String>)>,
    ) -> Result<String, TemplateError> {
        fn lookup_member(
            parser: &Parser,
            enum_name: &str,
            member: &str,
            local_enum: Option<(&str, &HashMap<i128, String>)>,
        ) -> Option<i128> {
            if let Some((local_name, labels)) = local_enum {
                if local_name == enum_name {
                    return labels
                        .iter()
                        .find(|(_, label)| label.as_str() == member)
                        .map(|(value, _)| *value);
                }
            }
            let ultimate = parser
                .alias_ultimate(enum_name)
                .unwrap_or_else(|| enum_name.to_string());
            let def = parser.enums.get(&ultimate)?;
            def.labels
                .iter()
                .find(|(_, label)| label.as_str() == member)
                .map(|(value, _)| *value)
        }

        fn quote_str(s: &str) -> String {
            let mut out = String::from("\"");
            for c in s.chars() {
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
            out.push('"');
            out
        }

        let mut out = String::new();
        let mut i = 0usize;
        while i < toks.len() {
            let tok = &toks[i];
            match &tok.kind {
                TokKind::Int(v) => {
                    out.push_str(&v.to_string());
                    out.push(' ');
                }
                TokKind::Float(raw) => {
                    out.push_str(raw);
                    out.push(' ');
                }
                TokKind::Str(s) => {
                    out.push_str(&quote_str(s));
                    out.push(' ');
                }
                TokKind::Ident(name) => {
                    // Tiny std subset: std::mem::size_of(x) / size(),
                    // std::endian::little|big, std::mem::Endian::*.
                    let sym_at = |idx: usize, s: &str| toks.get(idx).is_some_and(|t| t.is_sym(s));
                    let ident_at = |idx: usize| toks.get(idx).and_then(|t| t.ident());
                    if name == "std" && sym_at(i + 1, "::") {
                        // Four segments: std::mem::Endian::Big|Little|Native
                        // (std enum order Big=0, Little=1, Native=2).
                        if ident_at(i + 2) == Some("mem")
                            && sym_at(i + 3, "::")
                            && ident_at(i + 4) == Some("Endian")
                            && sym_at(i + 5, "::")
                        {
                            if let Some(last) = ident_at(i + 6) {
                                let value = match last {
                                    "Big" | "big" => Some(0),
                                    "Little" | "little" => Some(1),
                                    "Native" | "native" => Some(2),
                                    _ => None,
                                };
                                if let Some(value) = value {
                                    out.push_str(&format!("{value} "));
                                    i += 7;
                                    continue;
                                }
                            }
                        }
                        if sym_at(i + 3, "::") {
                            if let Some(last) = ident_at(i + 4).map(|s| s.to_string()) {
                                match (ident_at(i + 2), last.as_str()) {
                                    (Some("mem"), "size_of") => {
                                        if sym_at(i + 5, "(") && sym_at(i + 7, ")") {
                                            if let Some(size) = ident_at(i + 6).and_then(|n| {
                                                builtin_type_size(n)
                                                    .or_else(|| self.alias_builtin_size(n))
                                            })
                                            {
                                                out.push_str(&format!("{size} "));
                                                i += 8;
                                                continue;
                                            }
                                            if let Some(arg) = ident_at(i + 6) {
                                                if self.types.contains_key(arg)
                                                    || self.enums.contains_key(arg)
                                                    || self.alias_ultimate(arg).is_some_and(|u| {
                                                        self.types.contains_key(&u)
                                                            || self.enums.contains_key(&u)
                                                    })
                                                {
                                                    return Err(err(
                                                        tok.line,
                                                        format!("std::mem::size_of({arg}) with a user type name is not supported (deferred); use std::mem::size_of(variable)"),
                                                    ));
                                                }
                                            }
                                        }
                                        out.push_str("_sizeof ");
                                        i += 5;
                                        continue;
                                    }
                                    (Some("mem"), "size")
                                        if sym_at(i + 5, "(") && sym_at(i + 6, ")") =>
                                    {
                                        out.push_str("_io.size ");
                                        i += 7;
                                        continue;
                                    }
                                    (Some("endian"), "little" | "Little") => {
                                        out.push_str("1 ");
                                        i += 5;
                                        continue;
                                    }
                                    (Some("endian"), "big" | "Big") => {
                                        out.push_str("0 ");
                                        i += 5;
                                        continue;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    // sizeof(builtin) / size_of(builtin) give the byte size;
                    // sizeof(UserType) is deferred with a clear error.
                    if (name == "sizeof" || name == "size_of") && sym_at(i + 1, "(") {
                        if let Some(size) = ident_at(i + 2).and_then(|n| {
                            builtin_type_size(n).or_else(|| self.alias_builtin_size(n))
                        }) {
                            if sym_at(i + 3, ")") {
                                out.push_str(&format!("{size} "));
                                i += 4;
                                continue;
                            }
                        }
                        if let Some(arg) = ident_at(i + 2) {
                            if sym_at(i + 3, ")")
                                && (self.types.contains_key(arg)
                                    || self.enums.contains_key(arg)
                                    || self.alias_ultimate(arg).is_some_and(|u| {
                                        self.types.contains_key(&u) || self.enums.contains_key(&u)
                                    }))
                            {
                                return Err(err(
                                    tok.line,
                                    format!("sizeof({arg}) with a user type name is not supported (deferred); use sizeof(variable)"),
                                ));
                            }
                        }
                    }
                    // Scoped name: Enum::Member or a deferred namespace.
                    if i + 2 < toks.len()
                        && toks[i + 1].is_sym("::")
                        && toks[i + 2].ident().is_some()
                    {
                        let member = toks[i + 2].ident().unwrap().to_string();
                        match lookup_member(self, name, &member, local_enum) {
                            Some(value) => {
                                out.push_str(&value.to_string());
                                out.push(' ');
                                i += 3;
                                continue;
                            }
                            None => {
                                if self.enums.contains_key(name)
                                    || self.enum_names.contains(name)
                                    || local_enum.is_some_and(|(n, _)| n == name)
                                {
                                    return Err(err(
                                        tok.line,
                                        format!("unknown enum member '{name}::{member}'"),
                                    ));
                                }
                                return Err(err(
                                    tok.line,
                                    format!(
                                        "scoped name '{name}::{member}' is not supported (only Enum::Member, std::mem::size_of(...), std::mem::size(), std::endian::little|big and std::mem::Endian::* are supported; other std:: names and namespaces are deferred)"
                                    ),
                                ));
                            }
                        }
                    }
                    match name.as_str() {
                        "true" => out.push_str("1 "),
                        "false" => out.push_str("0 "),
                        "sizeof" | "size_of" if toks.get(i + 1).is_some_and(|t| t.is_sym("(")) => {
                            out.push_str("_sizeof ")
                        }
                        "parent" if toks.get(i + 1).is_some_and(|t| t.is_sym(".")) => {
                            out.push_str("_parent ")
                        }
                        _ => {
                            let mut pushed = false;
                            if let Some((_, labels)) = local_enum {
                                if let Some((value, _)) =
                                    labels.iter().find(|(_, label)| label.as_str() == name)
                                {
                                    out.push_str(&value.to_string());
                                    out.push(' ');
                                    pushed = true;
                                }
                            }
                            if !pushed {
                                out.push_str(name);
                                out.push(' ');
                            }
                        }
                    }
                }
                TokKind::Sym(s) => match s.as_str() {
                    "&&" => out.push_str(" and "),
                    "||" => out.push_str(" or "),
                    "!" => out.push_str(" not "),
                    "~" => {
                        let end = unary_span(toks, i + 1).ok_or_else(|| {
                            err(tok.line, "'~' requires an operand expression")
                        })?;
                        let inner = self.tokens_to_src(&toks[i + 1..end], local_enum)?;
                        out.push_str(&format!("(-({inner}) - 1) "));
                        i = end;
                        continue;
                    }
                    "$" => {
                        if toks.get(i + 1).is_some_and(|t| t.is_sym("[")) {
                            return Err(err(
                                tok.line,
                                "'$[n]' byte reads through '$' are not supported in this hexpat subset yet (deferred); '$' alone is the current offset",
                            ));
                        }
                        out.push_str("_io.pos ");
                    }
                    "..." => {
                        return Err(err(
                            tok.line,
                            "ranges ('...') are not supported in this hexpat subset yet",
                        ))
                    }
                    "::" => {
                        return Err(err(
                            tok.line,
                            "scoped names with '::' are not supported in this hexpat subset yet (namespaces are deferred)",
                        ))
                    }
                    "->" | "++" | "--" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|="
                    | "^=" | "<<=" | ">>=" => {
                        return Err(err(
                            tok.line,
                            format!("operator '{s}' is not supported in this hexpat subset"),
                        ))
                    }
                    _ => {
                        out.push_str(s);
                        out.push(' ');
                    }
                },
                TokKind::PragmaEndian(_) => {
                    return Err(err(tok.line, "unexpected '#pragma endian' inside an expression"))
                }
                TokKind::PragmaBitfieldOrder(_) => {
                    return Err(err(
                        tok.line,
                        "unexpected '#pragma bitfield_order' inside an expression",
                    ))
                }
                TokKind::Include(_, _) => {
                    return Err(err(tok.line, "unexpected '#include' inside an expression"))
                }
                TokKind::Eof => {}
            }
            i += 1;
        }
        Ok(out.trim().to_string())
    }

    fn parse_dims_impl(&mut self) -> Result<Vec<Dim>, TemplateError> {
        let mut dims = Vec::new();
        loop {
            if self.at_sym("[") && self.peek_at(1).is_sym("[") {
                return Err(err(
                    self.peek().line,
                    "attributes '[[...]]' are not supported in this hexpat subset yet",
                ));
            }
            if !self.at_sym("[") {
                break;
            }
            let bracket_line = self.bump().line;
            let toks = self.collect_until(&["]"])?;
            if toks.is_empty() {
                return Err(err(
                    bracket_line,
                    "empty array size '[]' is not supported (unsized arrays are deferred); give an explicit size",
                ));
            }
            self.expect_sym("]", "to close the array size")?;
            dims.push(self.make_dim(toks, bracket_line)?);
        }
        Ok(dims)
    }

    fn make_dim(&self, toks: Vec<Token>, line: usize) -> Result<Dim, TemplateError> {
        if toks.len() == 1 {
            match &toks[0].kind {
                TokKind::Int(v) => {
                    if *v < 0 {
                        return Err(err(line, "array size must not be negative"));
                    }
                    return Ok(Dim {
                        count: Count::Literal(*v as u64),
                        src: v.to_string(),
                        line,
                    });
                }
                TokKind::Float(_) => {
                    return Err(err(line, "array size must be an integer, not a float"))
                }
                _ => {}
            }
        }
        if toks.len() == 2 && toks[0].is_sym("-") && matches!(toks[1].kind, TokKind::Int(_)) {
            return Err(err(line, "array size must not be negative"));
        }
        let src = self.tokens_to_src(&toks, None)?;
        let expr = self.parse_expr_src(&src, line, "array size")?;
        Ok(Dim {
            count: Count::Expr(expr),
            src,
            line,
        })
    }

    /// Combine dimensions into one count plus the written `[..][..]` suffix.
    /// Returns (count, suffix, expression source when the count is an Expr).
    fn combine_dims(
        &self,
        dims: &[Dim],
    ) -> Result<(Option<Count>, String, Option<String>), TemplateError> {
        if dims.is_empty() {
            return Ok((None, String::new(), None));
        }
        let suffix: String = dims.iter().map(|d| format!("[{}]", d.src)).collect();
        if dims.len() == 1 {
            let expr_src = match &dims[0].count {
                Count::Expr(_) => Some(dims[0].src.clone()),
                _ => None,
            };
            return Ok((Some(dims[0].count.clone()), suffix, expr_src));
        }
        // Multi-dimensional: flatten to a single element list.
        let mut product: Option<u64> = Some(1);
        for d in dims {
            match d.count {
                Count::Literal(n) => {
                    product = product.and_then(|p| p.checked_mul(n));
                }
                _ => product = None,
            }
        }
        if let Some(n) = product {
            return Ok((Some(Count::Literal(n)), suffix, None));
        }
        let src = dims
            .iter()
            .map(|d| format!("({})", d.src))
            .collect::<Vec<_>>()
            .join(" * ");
        let expr = self.parse_expr_src(&src, dims[0].line, "array size")?;
        Ok((Some(Count::Expr(expr)), suffix, Some(src)))
    }

    fn parse_statements(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        end: BlockEnd,
    ) -> Result<(), TemplateError> {
        let mut seen: HashSet<String> = HashSet::new();
        loop {
            self.skip_pragmas();
            self.expand_includes()?;
            self.skip_pragmas();
            match end {
                BlockEnd::Eof if self.at_eof() => break,
                BlockEnd::Brace if self.at_sym("}") => break,
                BlockEnd::Brace if self.at_eof() => {
                    return Err(err(
                        self.peek().line,
                        "expected '}' to close the block, found end of input",
                    ))
                }
                _ => {}
            }
            self.parse_statement(out, cond_stack, &mut seen)?;
        }
        Ok(())
    }

    fn parse_statement(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
    ) -> Result<(), TemplateError> {
        self.skip_pragmas();
        self.expand_includes()?;
        self.skip_pragmas();
        let tok = self.peek().clone();
        match &tok.kind {
            TokKind::Ident(name) => match name.as_str() {
                "struct" => self.parse_struct_stmt(out, cond_stack, seen)?,
                "enum" => self.parse_enum_def()?,
                "padding" => {
                    out.push(self.parse_padding(cond_stack)?);
                }
                "if" => self.parse_if(out, cond_stack, Vec::new())?,
                "else" => {
                    return Err(err(tok.line, "unexpected 'else' without a matching 'if'"))
                }
                "union" => self.parse_union_stmt(out, cond_stack, seen)?,
                "bitfield" => self.parse_bitfield_stmt(out, cond_stack, seen)?,
                "namespace" => {
                    return Err(err(tok.line, "namespaces are not supported in this hexpat subset yet (deferred)"))
                }
                "using" => self.parse_using_stmt()?,
                "fn" | "auto" => {
                    return Err(err(tok.line, "functions are not supported in this hexpat subset yet (deferred)"))
                }
                "match" => {
                    return Err(err(tok.line, "'match' statements are not supported in this hexpat subset yet (deferred); use if/else if"))
                }
                "while" | "for" | "do" => {
                    return Err(err(tok.line, "loops are not supported in this hexpat subset yet (deferred)"))
                }
                "return" | "break" | "continue" => {
                    return Err(err(tok.line, format!("'{name}' statements are not supported in this hexpat subset yet (deferred)")))
                }
                "const" | "static" | "let" | "typedef" | "template" => {
                    return Err(err(tok.line, format!("'{name}' declarations are not supported in this hexpat subset yet (deferred)")))
                }
                _ => {
                    let fields = self.parse_field_decl(cond_stack, seen)?;
                    out.extend(fields);
                }
            },
            TokKind::Sym(s) if s == ";" => {
                self.bump();
            }
            TokKind::Sym(s) if s == "*" => {
                return Err(err(tok.line, "pointers ('*') are not supported in this hexpat subset yet (deferred)"))
            }
            TokKind::Sym(s) if s == "$" => {
                return Err(err(tok.line, "'$' assignment statements are not supported in this hexpat subset yet (deferred)"))
            }
            TokKind::Sym(s) if s == "@" => {
                return Err(err(tok.line, "unexpected '@' (placement follows a field declaration)"))
            }
            TokKind::Sym(s) if s == "}" => {
                return Err(err(tok.line, "expected a declaration, found '}'"))
            }
            _ => {
                return Err(err(
                    tok.line,
                    format!("expected a declaration, found '{}'", tok.text()),
                ))
            }
        }
        Ok(())
    }

    fn parse_branch(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        if self.eat_sym("{") {
            if self.depth >= 32 {
                return Err(err(self.peek().line, "blocks are nested too deeply"));
            }
            self.depth += 1;
            let result = self.parse_statements(out, cond_stack, BlockEnd::Brace);
            self.depth -= 1;
            result?;
            self.expect_sym("}", "to close the block")?;
            Ok(())
        } else {
            self.skip_pragmas();
            let mut seen = HashSet::new();
            self.parse_statement(out, cond_stack, &mut seen)
        }
    }

    fn parse_if(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        prior_guards: Vec<String>,
    ) -> Result<(), TemplateError> {
        // Caller checked the current token is 'if'.
        self.bump();
        let open_line = self.peek().line;
        if !self.eat_sym("(") {
            return Err(err(
                self.peek().line,
                format!("expected '(' after 'if', found '{}'", self.peek().text()),
            ));
        }
        let toks = self.collect_until(&[")"])?;
        if toks.is_empty() {
            return Err(err(open_line, "empty 'if' condition"));
        }
        self.expect_sym(")", "to close the 'if' condition")?;
        let cond_src = self.tokens_to_src(&toks, None)?;
        let mut then_stack: Vec<String> = cond_stack.to_vec();
        then_stack.push(cond_src.clone());
        self.parse_branch(out, &then_stack)?;
        if self.eat_ident("else") {
            let mut guards = prior_guards;
            guards.push(cond_src);
            if self.at_ident("if") {
                self.parse_if(out, cond_stack, guards)?;
            } else {
                let guard_src = guards
                    .iter()
                    .map(|g| format!("(not ({g}))"))
                    .collect::<Vec<_>>()
                    .join(" and ");
                let mut else_stack: Vec<String> = cond_stack.to_vec();
                else_stack.push(guard_src);
                self.parse_branch(out, &else_stack)?;
            }
        }
        Ok(())
    }

    /// `using Alias = [le|be] Type;` or forward `using Name;`.
    fn parse_using_stmt(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'using'
        let (name, name_line) = self.expect_ident("an alias name after 'using'")?;
        self.check_name(&name, name_line, "alias")?;
        if self.types.contains_key(&name) || self.enums.contains_key(&name) {
            return Err(err(
                name_line,
                format!("duplicate type name '{name}': a type with this name is already defined"),
            ));
        }
        if self.eat_sym(";") {
            return self.register_alias(name, None, None, name_line);
        }
        self.expect_sym("=", "after the alias name in a 'using' declaration")?;
        let mut endian = None;
        if self.at_ident("le") || self.at_ident("be") {
            let word = self.bump().text();
            endian = Some(if word == "le" {
                Endian::Little
            } else {
                Endian::Big
            });
            if self.peek().ident().is_none() {
                let tok = self.peek().clone();
                return Err(err(
                    tok.line,
                    format!(
                        "expected a target type name after '{word}' in the 'using' declaration, found '{}'",
                        tok.text()
                    ),
                ));
            }
        }
        let (target, target_line) =
            self.expect_ident("a target type name in the 'using' declaration")?;
        if target == "padding" {
            return Err(err(
                target_line,
                "'padding' cannot be used as a 'using' alias target",
            ));
        }
        if self.at_sym("*") {
            return Err(err(
                target_line,
                "pointer types cannot be aliased with 'using' in this subset yet (deferred); declare the pointer field directly",
            ));
        }
        if self.at_sym("<") {
            return Err(err(
                target_line,
                format!("generic alias target '{target}<...>' is not supported in this hexpat subset yet (deferred)"),
            ));
        }
        self.expect_sym(";", "after the 'using' declaration")?;
        self.register_alias(name, Some(target), endian, target_line)
    }

    fn parse_padding(&mut self, cond_stack: &[String]) -> Result<FieldSpec, TemplateError> {
        let line = self.bump().line; // 'padding'
        let dims = self.parse_dims_impl()?;
        if dims.is_empty() {
            return Err(err(line, "'padding' requires a size: padding[N]"));
        }
        let (count, suffix, _) = self.combine_dims(&dims)?;
        self.pad_counter += 1;
        let name = format!("_pad_{}", self.pad_counter);
        let type_name = format!("padding{suffix}");
        let condition = self.build_condition(cond_stack, line)?;
        let place = self.parse_placement()?;
        self.expect_sym(";", "after the padding declaration")?;
        let mut spec = field_spec(
            name,
            type_name,
            Kind::Bytes {
                count,
                terminator: None,
            },
            None,
            condition,
            line,
        );
        spec.place = place;
        Ok(spec)
    }

    /// Parse an `@ expr` placement if present (current token is `@`).
    /// The expression runs to the next top-level `,`, `;` or `}`.
    fn parse_placement(&mut self) -> Result<Option<crate::expr::Expr>, TemplateError> {
        if !self.at_sym("@") {
            return Ok(None);
        }
        let at_line = self.bump().line;
        let toks = self.collect_until(&[",", ";", "}"])?;
        if toks.is_empty() {
            return Err(err(at_line, "expected an offset expression after '@'"));
        }
        let src = self.tokens_to_src(&toks, None)?;
        Ok(Some(self.parse_expr_src(&src, at_line, "placement offset")?))
    }

    /// Parse a pointer storage type ` : [le|be] Type` (current token
    /// is `:`). Only integer storage types are accepted.
    fn parse_pointer_type(&mut self) -> Result<(Prim, Endian, String), TemplateError> {
        self.bump(); // ':'
        let mut explicit_endian: Option<Endian> = None;
        if self.at_ident("le") || self.at_ident("be") {
            let word = self.bump().text();
            explicit_endian = Some(if word == "le" {
                Endian::Little
            } else {
                Endian::Big
            });
            if self.peek().ident().is_none() {
                let tok = self.peek().clone();
                return Err(err(
                    tok.line,
                    format!(
                        "expected a pointer storage type after '{word}', found '{}'",
                        tok.text()
                    ),
                ));
            }
        }
        let (name, name_line) = self.expect_ident("a pointer storage type after ':'")?;
        let (ty, alias_endian) = self.classify_named(&name, name_line)?;
        let prim = match ty {
            TyInfo::Prim(p @ (Prim::UInt(_) | Prim::Int(_))) => p,
            _ => {
                return Err(err(
                    name_line,
                    format!("pointer storage type '{name}' must be an integer type (write e.g. ': u32')"),
                ))
            }
        };
        let endian = explicit_endian.or(alias_endian).unwrap_or(self.endian);
        let display = if explicit_endian.is_some() && endian != self.endian {
            format!("{name}{}", if endian == Endian::Little { "le" } else { "be" })
        } else {
            name
        };
        Ok((prim, endian, display))
    }

    /// Wrap a pointee prototype spec as a pointer field: the storage
    /// spec carries the pointer's own condition/placement; the pointee
    /// keeps only its type, dimensions and (later) enum labels.
    fn make_pointer_spec(
        &self,
        mut pointee: FieldSpec,
        ptr_type: Option<(Prim, Endian, String)>,
        place: Option<crate::expr::Expr>,
        line: usize,
    ) -> FieldSpec {
        let (prim, endian, display) =
            ptr_type.unwrap_or((Prim::UInt(4), self.endian, "u32".to_string()));
        let condition = pointee.condition.take();
        pointee.place = None;
        pointee.pointer = None;
        let type_name = format!("{} * : {}", pointee.type_name, display);
        let mut storage = field_spec(
            pointee.name.clone(),
            type_name,
            Kind::Prim(prim, endian),
            None,
            condition,
            line,
        );
        storage.place = place;
        storage.pointer = Some(Box::new(pointee));
        storage
    }

    fn parse_field_decl(
        &mut self,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
    ) -> Result<Vec<FieldSpec>, TemplateError> {
        let mut explicit_endian: Option<Endian> = None;
        if self.at_ident("le") || self.at_ident("be") {
            let word = self.bump();
            explicit_endian = Some(if word.text() == "le" {
                Endian::Little
            } else {
                Endian::Big
            });
            // An endian prefix must be followed by a type name.
            if self.peek().ident().is_none() {
                return Err(err(
                    self.peek().line,
                    format!(
                        "expected a type name after '{}', found '{}'",
                        word.text(),
                        self.peek().text()
                    ),
                ));
            }
        }
        let (type_name, type_line) = self.expect_ident("a type name")?;
        if self.at_sym("::") {
            return Err(err(
                type_line,
                format!("scoped type name '{type_name}::...' is not supported (namespaces are deferred)"),
            ));
        }
        // A '*' here starts the pointer declarator handled below.
        if self.at_sym("<") {
            return Err(err(
                type_line,
                format!("generic/template type '{type_name}<...>' is not supported in this hexpat subset yet (deferred)"),
            ));
        }
        if type_name == "padding" {
            return Err(err(
                type_line,
                "'le'/'be' cannot be applied to 'padding'; write padding[N];",
            ));
        }
        let (ty, alias_endian) = self.classify_named(&type_name, type_line)?;
        if explicit_endian.is_some() && matches!(ty, TyInfo::User(_)) {
            return Err(err(
                type_line,
                format!(
                    "an endian prefix cannot be applied to user type '{type_name}' in this subset; set '#pragma endian' for its fields instead"
                ),
            ));
        }
        let effective_endian = explicit_endian.or(alias_endian).unwrap_or(self.endian);
        let base_type_name = match &ty {
            TyInfo::Prim(_) => {
                if explicit_endian.is_some() && effective_endian != self.endian {
                    let suffix = match effective_endian {
                        Endian::Little => "le",
                        Endian::Big => "be",
                    };
                    format!("{type_name}{suffix}")
                } else {
                    type_name.clone()
                }
            }
            TyInfo::Bool => "bool".to_string(),
            TyInfo::Char(_) => type_name.clone(),
            TyInfo::User(_) => type_name.clone(),
        };

        let mut specs = Vec::new();
        loop {
            let mut is_pointer = false;
            if self.eat_sym("*") {
                is_pointer = true;
                if self.at_sym("*") {
                    let tok = self.peek().clone();
                    return Err(err(
                        tok.line,
                        "pointer to pointer ('**') is not supported in this hexpat subset yet (deferred)",
                    ));
                }
            }
            let name_tok = self.peek().clone();
            let (name, name_line) = match name_tok.ident() {
                Some(n) => {
                    let n = n.to_string();
                    self.bump();
                    (n, name_tok.line)
                }
                None => {
                    return Err(err(
                        name_tok.line,
                        format!(
                            "expected a field name after type '{type_name}', found '{}'",
                            name_tok.text()
                        ),
                    ))
                }
            };
            self.check_name(&name, name_line, "field")?;
            if self.at_sym("*") {
                if is_pointer {
                    return Err(err(
                        name_line,
                        "pointer to pointer ('**') is not supported in this hexpat subset yet (deferred)",
                    ));
                }
                is_pointer = true;
                self.bump();
                if self.at_sym("*") {
                    let tok = self.peek().clone();
                    return Err(err(
                        tok.line,
                        "pointer to pointer ('**') is not supported in this hexpat subset yet (deferred)",
                    ));
                }
            }
            let mut ptr_type: Option<(Prim, Endian, String)> = None;
            let mut bit_slice: Option<usize> = None;
            if self.at_sym(":") {
                if is_pointer {
                    ptr_type = Some(self.parse_pointer_type()?);
                } else {
                    self.bump();
                    bit_slice = Some(self.parse_bit_width(name_line)?);
                    if self.at_sym("[") {
                        return Err(err(
                            name_line,
                            "a bit slice ('name : bits') cannot also be an array; declare an array of a bitfield type instead",
                        ));
                    }
                }
            }
            if self.at_sym("=") {
                return Err(err(
                    name_line,
                    "field initializers and assignments are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if cond_stack.is_empty() && !seen.insert(name.clone()) {
                return Err(err(
                    name_line,
                    format!("duplicate field name '{name}' in this scope"),
                ));
            }
            let dims = self.parse_dims_impl()?;
            if self.at_sym(":") {
                if is_pointer && ptr_type.is_none() && bit_slice.is_none() {
                    ptr_type = Some(self.parse_pointer_type()?);
                } else if is_pointer {
                    return Err(err(
                        name_line,
                        "pointer storage type is specified twice (write 'Type *name[dims] : PtrType @ offset;')",
                    ));
                } else {
                    return Err(err(
                        name_line,
                        "a bit slice ('name : bits') cannot be combined with array dimensions written before it; write 'Type name : bits;' without '[...]'",
                    ));
                }
            }
            let place = self.parse_placement()?;
            if self.at_sym("[") {
                return Err(err(
                    name_line,
                    "array dimensions must be written before '@' placement (write 'Type name[dims] @ offset;')",
                ));
            }
            if self.at_sym("=") {
                return Err(err(
                    name_line,
                    "field initializers and assignments are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if let Some(bits) = bit_slice {
                if place.is_some() {
                    return Err(err(
                        name_line,
                        "placement ('@') of a bit slice field is not supported in this hexpat subset yet (deferred); declare a bitfield type and place it instead",
                    ));
                }
                specs.push(self.make_bit_slice_spec(
                    &ty,
                    &base_type_name,
                    effective_endian,
                    explicit_endian,
                    bits,
                    name,
                    cond_stack,
                    name_line,
                )?);
            } else if is_pointer {
                let pointee = self.make_field_spec(
                    &ty,
                    &base_type_name,
                    effective_endian,
                    name,
                    &dims,
                    cond_stack,
                    name_line,
                )?;
                specs.push(self.make_pointer_spec(pointee, ptr_type, place, name_line));
            } else {
                let mut spec = self.make_field_spec(
                    &ty,
                    &base_type_name,
                    effective_endian,
                    name,
                    &dims,
                    cond_stack,
                    name_line,
                )?;
                spec.place = place;
                specs.push(spec);
            }
            if self.eat_sym(",") {
                continue;
            }
            break;
        }
        self.expect_sym(";", "after the field declaration")?;
        Ok(specs)
    }

    /// Parse the bit count after ':' in a bitfield member or bit slice.
    fn parse_bit_width(&mut self, _line: usize) -> Result<usize, TemplateError> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokKind::Int(v) if *v >= 1 && *v <= 64 => {
                self.bump();
                Ok(*v as usize)
            }
            TokKind::Int(v) => Err(err(
                tok.line,
                format!("bitfield size {v} is out of range (must be 1..=64 bits)"),
            )),
            _ => Err(err(
                tok.line,
                format!(
                    "expected a bitfield size in bits (integer literal 1..=64) after ':', found '{}'",
                    tok.text()
                ),
            )),
        }
    }

    /// Build a 'Type name : bits;' slice field. Consecutive slices pack
    /// contiguously in eval_scope; a following non-bit field (or the end
    /// of the scope) aligns to the next byte boundary.
    #[allow(clippy::too_many_arguments)]
    fn make_bit_slice_spec(
        &mut self,
        ty: &TyInfo,
        base_type_name: &str,
        effective_endian: Endian,
        explicit_endian: Option<Endian>,
        bits: usize,
        name: String,
        cond_stack: &[String],
        line: usize,
    ) -> Result<FieldSpec, TemplateError> {
        let order = if explicit_endian.is_some() {
            effective_endian
        } else {
            self.bitfield_order
        };
        let type_name = format!("{base_type_name}:{bits}");
        let condition = self.build_condition(cond_stack, line)?;
        let mut enum_labels: Option<HashMap<i128, String>> = None;
        let signed = match ty {
            TyInfo::Prim(Prim::Int(size)) => {
                if bits > size * 8 {
                    return Err(err(
                        line,
                        format!(
                            "bit slice of {bits} bits exceeds the width of '{base_type_name}' ({} bits)",
                            size * 8
                        ),
                    ));
                }
                true
            }
            TyInfo::Prim(Prim::UInt(size)) => {
                if bits > size * 8 {
                    return Err(err(
                        line,
                        format!(
                            "bit slice of {bits} bits exceeds the width of '{base_type_name}' ({} bits)",
                            size * 8
                        ),
                    ));
                }
                false
            }
            TyInfo::Prim(Prim::Float(_)) => {
                return Err(err(
                    line,
                    "bit slices of floating-point types are not supported",
                ))
            }
            TyInfo::Prim(Prim::Bool) => false,
            TyInfo::Bool => {
                if bits != 1 {
                    return Err(err(line, "a bool bit slice must be exactly 1 bit"));
                }
                false
            }
            TyInfo::Char(_) => {
                return Err(err(
                    line,
                    "bit slices of char types are not supported; use an integer type",
                ))
            }
            TyInfo::User(user) => {
                if let Some(def) = self.enums.get(user) {
                    enum_labels = Some(def.labels.clone());
                } else if self.enum_names.contains(user) {
                    match self.bitfield_enum_context.clone() {
                        Some(def_name) => {
                            self.pending_enum_bits
                                .push((def_name, name.clone(), user.clone(), line));
                        }
                        None => {
                            return Err(err(
                                line,
                                format!("enum '{user}' must be defined before its bit slice '{name}' is declared"),
                            ))
                        }
                    }
                } else {
                    return Err(err(
                        line,
                        format!("bit slices are only supported for integer, bool and enum types; '{user}' is not one of those (declare a bitfield type for composite slices)"),
                    ));
                }
                false
            }
        };
        let mut spec = field_spec(
            name,
            type_name,
            Kind::Bits(bits, order, signed),
            None,
            condition,
            line,
        );
        spec.enum_labels = enum_labels;
        Ok(spec)
    }

    fn make_field_spec(
        &self,
        ty: &TyInfo,
        base_type_name: &str,
        effective_endian: Endian,
        name: String,
        dims: &[Dim],
        cond_stack: &[String],
        line: usize,
    ) -> Result<FieldSpec, TemplateError> {
        let (count, suffix, expr_src) = self.combine_dims(dims)?;
        let type_name = format!("{base_type_name}{suffix}");
        let condition = self.build_condition(cond_stack, line)?;
        match ty {
            TyInfo::Prim(prim) => Ok(field_spec(
                name,
                type_name,
                Kind::Prim(*prim, effective_endian),
                count,
                condition,
                line,
            )),
            TyInfo::Bool => Ok(field_spec(
                name,
                type_name,
                Kind::Prim(Prim::Bool, effective_endian),
                count,
                condition,
                line,
            )),
            TyInfo::Char(elem) => {
                let size_count = match &count {
                    None => Count::Literal(*elem),
                    Some(Count::Literal(n)) => Count::Literal(
                        n.checked_mul(*elem)
                            .ok_or_else(|| err(line, "array size overflow"))?,
                    ),
                    Some(Count::Expr(_)) => {
                        let src = expr_src.clone().ok_or_else(|| {
                            err(line, "internal error: missing array size expression")
                        })?;
                        let expr =
                            self.parse_expr_src(&format!("({src}) * {elem}"), line, "array size")?;
                        Count::Expr(expr)
                    }
                    // combine_dims never produces Field counts.
                    Some(Count::Field(_)) => {
                        return Err(err(line, "internal error: field-count in char array"))
                    }
                };
                let encoding = if *elem == 1 {
                    StrEnc::Ascii
                } else if effective_endian == Endian::Little {
                    StrEnc::Utf16Le
                } else {
                    StrEnc::Utf16Be
                };
                Ok(field_spec(
                    name,
                    type_name,
                    Kind::Str {
                        size: Some(size_count),
                        terminator: None,
                        encoding,
                    },
                    None,
                    condition,
                    line,
                ))
            }
            TyInfo::User(user_name) => Ok(field_spec(
                name,
                type_name,
                Kind::User(user_name.clone()),
                count,
                condition,
                line,
            )),
        }
    }

    fn parse_struct_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'struct'
        let (name, line) = self.expect_ident("a struct name")?;
        self.check_name(&name, line, "struct")?;
        if self.types.contains_key(&name) || self.enums.contains_key(&name) {
            return Err(err(line, format!("duplicate type name '{name}'")));
        }
        self.claim_type_name(&name, line)?;
        if self.at_sym("<") {
            return Err(err(
                line,
                "generic/template structs are not supported in this hexpat subset yet (deferred)",
            ));
        }
        if self.at_sym("(") {
            return Err(err(
                line,
                "struct parameters are not supported in this hexpat subset yet (deferred)",
            ));
        }
        self.expect_sym("{", "after the struct name")?;
        if self.depth >= 32 {
            return Err(err(line, "structs are nested too deeply"));
        }
        self.depth += 1;
        let mut fields = Vec::new();
        let result = self.parse_statements(&mut fields, &[], BlockEnd::Brace);
        self.depth -= 1;
        result?;
        self.expect_sym("}", "to close the struct body")?;
        self.expect_sym(";", "after the struct definition")?;
        self.type_order.push(name.clone());
        self.types.insert(
            name,
            TypeDef {
                fields,
                instances: Vec::new(),
                params: Vec::new(),
                is_union: false,
            },
        );
        Ok(())
    }

    fn parse_struct_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
    ) -> Result<(), TemplateError> {
        if self.peek_at(1).is_sym("{") {
            self.parse_anon_decl(out, cond_stack, seen, "struct")
        } else {
            self.parse_struct_def()
        }
    }

    fn parse_union_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
    ) -> Result<(), TemplateError> {
        if self.peek_at(1).is_sym("{") {
            self.parse_anon_decl(out, cond_stack, seen, "union")
        } else {
            self.parse_union_def()
        }
    }

    fn parse_bitfield_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
    ) -> Result<(), TemplateError> {
        if self.peek_at(1).is_sym("{") {
            self.parse_anon_decl(out, cond_stack, seen, "bitfield")
        } else {
            self.parse_bitfield_def()
        }
    }

    fn fresh_anon_name(&mut self, kind: &str) -> String {
        loop {
            self.anon_counter += 1;
            let name = format!("_anon_{kind}_{}", self.anon_counter);
            if !self.types.contains_key(&name) && !self.enums.contains_key(&name) {
                return name;
            }
        }
    }

    /// Anonymous inline type: 'struct { ... } x;', 'union { ... } x;' or
    /// 'bitfield { ... } x;' (the keyword is current). Registers a
    /// synthetic type and parses the declarator list after the body.
    fn parse_anon_decl(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
        kind: &str,
    ) -> Result<(), TemplateError> {
        let kw_line = self.bump().line;
        let synth = self.fresh_anon_name(kind);
        self.expect_sym("{", &format!("after the anonymous {kind}"))?;
        if self.depth >= 32 {
            return Err(err(kw_line, "types are nested too deeply"));
        }
        self.depth += 1;
        let body_result = if kind == "bitfield" {
            self.parse_bitfield_body(synth.clone())
        } else {
            let mut fields = Vec::new();
            match self.parse_statements(&mut fields, &[], BlockEnd::Brace) {
                Ok(()) => Ok(fields),
                Err(e) => Err(e),
            }
        };
        self.depth -= 1;
        let fields = body_result?;
        self.expect_sym("}", &format!("to close the anonymous {kind} body"))?;
        if fields.is_empty() {
            return Err(err(
                kw_line,
                format!("anonymous {kind} must declare at least one field"),
            ));
        }
        self.type_order.push(synth.clone());
        self.types.insert(
            synth.clone(),
            TypeDef {
                fields,
                instances: Vec::new(),
                params: Vec::new(),
                is_union: kind == "union",
            },
        );
        loop {
            let mut is_pointer = false;
            if self.eat_sym("*") {
                is_pointer = true;
                if self.at_sym("*") {
                    let tok = self.peek().clone();
                    return Err(err(
                        tok.line,
                        "pointer to pointer ('**') is not supported in this hexpat subset yet (deferred)",
                    ));
                }
            }
            let name_tok = self.peek().clone();
            let (name, name_line) = self.expect_ident(&format!("a field name after the anonymous {kind}"))?;
            let _ = name_tok;
            self.check_name(&name, name_line, "field")?;
            if self.at_sym("*") {
                if is_pointer {
                    return Err(err(
                        name_line,
                        "pointer to pointer ('**') is not supported in this hexpat subset yet (deferred)",
                    ));
                }
                is_pointer = true;
                self.bump();
                if self.at_sym("*") {
                    let tok = self.peek().clone();
                    return Err(err(
                        tok.line,
                        "pointer to pointer ('**') is not supported in this hexpat subset yet (deferred)",
                    ));
                }
            }
            let mut ptr_type: Option<(Prim, Endian, String)> = None;
            if self.at_sym(":") {
                if is_pointer {
                    ptr_type = Some(self.parse_pointer_type()?);
                } else {
                    return Err(err(
                        name_line,
                        format!("bit slices of an anonymous {kind} type are not supported; declare a named bitfield type instead"),
                    ));
                }
            }
            if self.at_sym("=") {
                return Err(err(
                    name_line,
                    "field initializers and assignments are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if cond_stack.is_empty() && !seen.insert(name.clone()) {
                return Err(err(
                    name_line,
                    format!("duplicate field name '{name}' in this scope"),
                ));
            }
            let dims = self.parse_dims_impl()?;
            if self.at_sym(":") {
                if is_pointer && ptr_type.is_none() {
                    ptr_type = Some(self.parse_pointer_type()?);
                } else if is_pointer {
                    return Err(err(
                        name_line,
                        "pointer storage type is specified twice (write 'Type *name[dims] : PtrType @ offset;')",
                    ));
                } else {
                    return Err(err(
                        name_line,
                        format!("bit slices of an anonymous {kind} type are not supported; declare a named bitfield type instead"),
                    ));
                }
            }
            let place = self.parse_placement()?;
            if self.at_sym("[") {
                return Err(err(
                    name_line,
                    "array dimensions must be written before '@' placement (write 'Type name[dims] @ offset;')",
                ));
            }
            let pointee = self.make_field_spec(
                &TyInfo::User(synth.clone()),
                &synth,
                self.endian,
                name,
                &dims,
                cond_stack,
                name_line,
            )?;
            if is_pointer {
                out.push(self.make_pointer_spec(pointee, ptr_type, place, name_line));
            } else {
                let mut spec = pointee;
                spec.place = place;
                out.push(spec);
            }
            if self.eat_sym(",") {
                continue;
            }
            break;
        }
        self.expect_sym(";", &format!("after the anonymous {kind} declaration"))?;
        Ok(())
    }

    fn parse_union_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'union'
        let (name, line) = self.expect_ident("a union name")?;
        self.check_name(&name, line, "union")?;
        if self.types.contains_key(&name) || self.enums.contains_key(&name) {
            return Err(err(line, format!("duplicate type name '{name}'")));
        }
        self.claim_type_name(&name, line)?;
        if self.at_sym("<") {
            return Err(err(
                line,
                "generic/template unions are not supported in this hexpat subset yet (deferred)",
            ));
        }
        if self.at_sym("(") {
            return Err(err(
                line,
                "union parameters are not supported in this hexpat subset yet (deferred)",
            ));
        }
        self.expect_sym("{", "after the union name")?;
        if self.depth >= 32 {
            return Err(err(line, "unions are nested too deeply"));
        }
        self.depth += 1;
        let mut fields = Vec::new();
        let result = self.parse_statements(&mut fields, &[], BlockEnd::Brace);
        self.depth -= 1;
        result?;
        self.expect_sym("}", "to close the union body")?;
        self.expect_sym(";", "after the union definition")?;
        if fields.is_empty() {
            return Err(err(
                line,
                format!("union '{name}' must declare at least one member"),
            ));
        }
        self.type_order.push(name.clone());
        self.types.insert(
            name,
            TypeDef {
                fields,
                instances: Vec::new(),
                params: Vec::new(),
                is_union: true,
            },
        );
        Ok(())
    }

    fn parse_bitfield_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'bitfield'
        let (name, line) = self.expect_ident("a bitfield name")?;
        self.check_name(&name, line, "bitfield")?;
        if self.types.contains_key(&name) || self.enums.contains_key(&name) {
            return Err(err(line, format!("duplicate type name '{name}'")));
        }
        self.claim_type_name(&name, line)?;
        if self.at_sym("<") {
            return Err(err(
                line,
                "generic/template bitfields are not supported in this hexpat subset yet (deferred)",
            ));
        }
        if self.at_sym("(") {
            return Err(err(
                line,
                "bitfield parameters are not supported in this hexpat subset yet (deferred)",
            ));
        }
        self.expect_sym("{", "after the bitfield name")?;
        if self.depth >= 32 {
            return Err(err(line, "bitfields are nested too deeply"));
        }
        self.depth += 1;
        let result = self.parse_bitfield_body(name.clone());
        self.depth -= 1;
        let fields = result?;
        self.expect_sym("}", "to close the bitfield body")?;
        self.expect_sym(";", "after the bitfield definition")?;
        if fields.is_empty() {
            return Err(err(
                line,
                format!("bitfield '{name}' must declare at least one field"),
            ));
        }
        self.type_order.push(name.clone());
        self.types.insert(
            name,
            TypeDef {
                fields,
                instances: Vec::new(),
                params: Vec::new(),
                is_union: false,
            },
        );
        Ok(())
    }

    /// Body of a bitfield (named or anonymous): bit members ('a : 3;',
    /// 'unsigned a : 3;', 'signed b : 4;') plus regular typed members
    /// delegated to parse_statement (interleaved regular fields, bit
    /// slices, nested type definitions, conditionals). Stops at '}'.
    fn parse_bitfield_body(&mut self, def_name: String) -> Result<Vec<FieldSpec>, TemplateError> {
        let prev_context = self.bitfield_enum_context.replace(def_name);
        let result = self.parse_bitfield_body_inner();
        self.bitfield_enum_context = prev_context;
        result
    }

    fn parse_bitfield_body_inner(&mut self) -> Result<Vec<FieldSpec>, TemplateError> {
        let mut fields: Vec<FieldSpec> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        loop {
            self.skip_pragmas();
            self.expand_includes()?;
            self.skip_pragmas();
            if self.eat_sym(";") {
                continue;
            }
            if self.at_sym("}") {
                break;
            }
            if self.at_eof() {
                return Err(err(
                    self.peek().line,
                    "expected '}' to close the bitfield body, found end of input",
                ));
            }
            // Bare ('a : 3;') and keyword ('unsigned a : 3;' /
            // 'signed [s8] b : 4;') members, handled here because a bare
            // name is not a type for parse_field_decl.
            let first = self.peek().ident().map(|s| s.to_string());
            let second = self.peek_at(1).ident().map(|s| s.to_string());
            let mut bare: Option<(String, usize, bool, Option<String>)> = None;
            if let Some(word) = &first {
                if (word == "unsigned" || word == "signed")
                    && second.is_some()
                    && (!RESERVED_NAMES.contains(&second.as_deref().unwrap_or(""))
                        || is_builtin_type_name(second.as_deref().unwrap_or("")))
                {
                    let signed = word == "signed";
                    self.bump(); // unsigned/signed
                    let mut written_type: Option<String> = None;
                    if second.is_some()
                        && (is_builtin_type_name(second.as_deref().unwrap_or(""))
                            || self.aliases.contains_key(second.as_deref().unwrap_or("")))
                        && self.peek_at(1).ident().is_some()
                        && self.peek_at(2).is_sym(":")
                    {
                        written_type = Some(self.bump().text());
                    }
                    let (name, name_line) = self.expect_ident("a bitfield field name")?;
                    bare = Some((name, name_line, signed, written_type));
                } else if self.peek_at(1).is_sym(":")
                    && (word == "padding" || !is_builtin_type_name(word))
                    && !matches!(word.as_str(), "le" | "be" | "struct" | "union" | "bitfield" | "enum" | "if" | "else")
                {
                    let tok = self.bump();
                    bare = Some((tok.text(), tok.line, false, None));
                }
            }
            if let Some((name, name_line, signed, written_type)) = bare {
                if self.at_sym("[") {
                    return Err(err(
                        name_line,
                        "bitfield members cannot be arrays with a bit size; declare an array of a bitfield type instead",
                    ));
                }
                if !self.eat_sym(":") {
                    let tok = self.peek().clone();
                    return Err(err(
                        tok.line,
                        format!("expected ':' and a bit size after bitfield field '{name}', found '{}'", tok.text()),
                    ));
                }
                let bits = self.parse_bit_width(name_line)?;
                let type_name = match &written_type {
                    Some(w) => {
                        match self.classify_named(w, name_line)?.0 {
                            TyInfo::Prim(Prim::Int(size)) | TyInfo::Prim(Prim::UInt(size)) => {
                                if bits > size * 8 {
                                    return Err(err(
                                        name_line,
                                        format!("bitfield member '{name}' of {bits} bits exceeds the width of '{w}' ({} bits)", size * 8),
                                    ));
                                }
                            }
                            _ => {
                                return Err(err(
                                    name_line,
                                    format!("bitfield member '{name}' has a non-integer type '{w}' (bit sizes need an integer, signed or unsigned type)"),
                                ))
                            }
                        }
                        format!("{w}:{bits}")
                    }
                    None => {
                        if signed {
                            format!("s{bits}")
                        } else {
                            format!("u{bits}")
                        }
                    }
                };
                let is_padding_name = name == "padding";
                if !is_padding_name {
                    self.check_name(&name, name_line, "bitfield field")?;
                    if !seen.insert(name.clone()) {
                        return Err(err(
                            name_line,
                            format!("duplicate field name '{name}' in this scope"),
                        ));
                    }
                }
                fields.push(field_spec(
                    name,
                    type_name,
                    Kind::Bits(bits, self.bitfield_order, signed),
                    None,
                    None,
                    name_line,
                ));
                if self.eat_sym(",") {
                    continue;
                }
                self.expect_sym(";", "after the bitfield member")?;
                continue;
            }
            self.parse_statement(&mut fields, &[], &mut seen)?;
        }
        Ok(fields)
    }

    /// Parse an optional `le`/`be` prefix plus the enum underlying type.
    fn parse_enum_base(&mut self) -> Result<(Prim, Endian), TemplateError> {
        let mut explicit_endian: Option<Endian> = None;
        if self.at_ident("le") || self.at_ident("be") {
            let word = self.peek().text();
            self.bump();
            explicit_endian = Some(if word == "le" {
                Endian::Little
            } else {
                Endian::Big
            });
        }
        let (base, line) = self.expect_ident("an enum underlying type")?;
        let (base_ty, alias_endian) = self.classify_named(&base, line)?;
        let endian = explicit_endian.or(alias_endian).unwrap_or(self.endian);
        match base_ty {
            TyInfo::Prim(p @ (Prim::UInt(_) | Prim::Int(_))) => Ok((p, endian)),
            TyInfo::Prim(_) => Err(err(
                line,
                format!("enum underlying type '{base}' must be an integer type"),
            )),
            TyInfo::Bool => Ok((Prim::Bool, endian)),
            TyInfo::Char(elem) => Ok((Prim::UInt(elem as usize), endian)),
            TyInfo::User(_) => Err(err(
                line,
                format!("enum underlying type '{base}' must be a built-in integer type"),
            )),
        }
    }

    fn parse_enum_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'enum'
        let (name, line) = self.expect_ident("an enum name")?;
        self.check_name(&name, line, "enum")?;
        if self.types.contains_key(&name) || self.enums.contains_key(&name) {
            return Err(err(line, format!("duplicate type name '{name}'")));
        }
        self.claim_type_name(&name, line)?;
        let (prim, endian) = if self.eat_sym(":") {
            self.parse_enum_base()?
        } else if self.bare_enum_base_ahead() {
            self.parse_enum_base()?
        } else {
            (Prim::UInt(1), self.endian)
        };
        self.expect_sym("{", "after the enum name")?;
        let mut labels: HashMap<i128, String> = HashMap::new();
        let mut members: HashSet<String> = HashSet::new();
        let mut next_value: i128 = 0;
        loop {
            if self.eat_sym("}") {
                break;
            }
            if self.at_eof() {
                return Err(err(
                    self.peek().line,
                    "expected '}' to close the enum body, found end of input",
                ));
            }
            let (member, member_line) = self.expect_ident("an enum member name")?;
            self.check_name(&member, member_line, "enum member")?;
            if !members.insert(member.clone()) {
                return Err(err(
                    member_line,
                    format!("duplicate enum member '{member}'"),
                ));
            }
            let value = if self.eat_sym("=") {
                let toks = self.collect_until(&[",", "}"])?;
                if toks.is_empty() {
                    return Err(err(
                        member_line,
                        format!("expected a value after '=' for enum member '{member}'"),
                    ));
                }
                if toks.iter().any(|t| t.is_sym("...")) {
                    return Err(err(member_line, "enum ranges ('A = 0x00 ... 0x7F') are not supported in this hexpat subset yet (deferred)"));
                }
                let src = self.tokens_to_src(&toks, Some((&name, &labels)))?;
                let expr = self.parse_expr_src(&src, member_line, "enum value")?;
                eval_const_expr(&expr, member_line)?
            } else {
                next_value
            };
            labels.insert(value, member);
            next_value = value
                .checked_add(1)
                .ok_or_else(|| err(member_line, "enum value overflow"))?;
            if self.eat_sym(",") {
                continue;
            }
            if self.at_sym("}") {
                continue;
            }
            let tok = self.peek().clone();
            return Err(err(
                tok.line,
                format!(
                    "expected ',' or '}}' in the enum body, found '{}'",
                    tok.text()
                ),
            ));
        }
        if labels.is_empty() {
            return Err(err(
                line,
                format!("enum '{name}' must declare at least one member"),
            ));
        }
        self.expect_sym(";", "after the enum definition")?;
        self.enums.insert(
            name,
            EnumDef {
                prim,
                endian,
                labels,
            },
        );
        Ok(())
    }

    /// `enum Name u8 { ... }` without the colon (tolerated spelling).
    fn bare_enum_base_ahead(&self) -> bool {
        let first = self.peek().ident().unwrap_or("");
        if (first == "le" || first == "be")
            && self.peek_at(1).ident().is_some()
            && self.peek_at(2).is_sym("{")
        {
            return true;
        }
        (is_builtin_type_name(first) || self.aliases.contains_key(first))
            && self.peek_at(1).is_sym("{")
    }

    /// Convert enum-typed fields to their underlying primitive (with
    /// labels) and reject names that are neither structs nor enums.
    fn fixup_fields(&self, specs: &mut [FieldSpec]) -> Result<(), TemplateError> {
        for spec in specs.iter_mut() {
            if let Kind::User(name) = spec.kind.clone() {
                if let Some(def) = self.enums.get(&name) {
                    spec.kind = Kind::Prim(def.prim, def.endian);
                    spec.enum_labels = Some(def.labels.clone());
                } else if !self.types.contains_key(&name) {
                    return Err(err(spec.line, format!("unknown type '{name}'")));
                }
            }
            if let Some(pointee) = &mut spec.pointer {
                if let Kind::User(name) = pointee.kind.clone() {
                    if let Some(def) = self.enums.get(&name) {
                        pointee.kind = Kind::Prim(def.prim, def.endian);
                        pointee.enum_labels = Some(def.labels.clone());
                    } else if !self.types.contains_key(&name) {
                        return Err(err(spec.line, format!("unknown type '{name}'")));
                    }
                }
            }
        }
        Ok(())
    }
}

fn field_spec(
    name: String,
    type_name: String,
    kind: Kind,
    count: Option<Count>,
    condition: Option<crate::expr::Expr>,
    line: usize,
) -> FieldSpec {
    FieldSpec {
        name,
        type_name,
        kind,
        count,
        repeat_count: None,
        repeat_eos: false,
        repeat_until: None,
        condition,
        size: None,
        pos: None,
        io: None,
        type_params: Vec::new(),
        contents: None,
        enum_labels: None,
        valid: None,
        place: None,
        pointer: None,
        line,
    }
}

/// The end index (exclusive) of the unary expression starting at `start`:
/// prefix operators, one primary (with call/index suffixes), then any
/// `.member` / `[index]` / `(args)` postfix chain.
fn unary_span(toks: &[Token], start: usize) -> Option<usize> {
    fn matching(toks: &[Token], open: usize, open_sym: &str, close_sym: &str) -> Option<usize> {
        let mut depth = 0i32;
        let mut i = open;
        while i < toks.len() {
            if toks[i].is_sym(open_sym) {
                depth += 1;
            } else if toks[i].is_sym(close_sym) {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            i += 1;
        }
        None
    }

    let mut i = start;
    while i < toks.len()
        && matches!(&toks[i].kind, TokKind::Sym(s) if matches!(s.as_str(), "-" | "+" | "!" | "~"))
    {
        i += 1;
    }
    if i >= toks.len() {
        return None;
    }
    match &toks[i].kind {
        TokKind::Ident(_) => {
            i += 1;
            if i + 1 < toks.len() && toks[i].is_sym("::") && toks[i + 1].ident().is_some() {
                i += 2;
            }
            if i < toks.len() && toks[i].is_sym("(") {
                i = matching(toks, i, "(", ")")?;
            }
        }
        TokKind::Int(_) | TokKind::Float(_) | TokKind::Str(_) => i += 1,
        TokKind::Sym(s) if s == "(" => i = matching(toks, i, "(", ")")?,
        TokKind::Sym(s) if s == "[" => i = matching(toks, i, "[", "]")?,
        _ => return None,
    }
    loop {
        if i + 1 < toks.len() && toks[i].is_sym(".") && toks[i + 1].ident().is_some() {
            i += 2;
            if i < toks.len() && toks[i].is_sym("(") {
                i = matching(toks, i, "(", ")")?;
            }
            continue;
        }
        if i < toks.len() && toks[i].is_sym("[") {
            i = matching(toks, i, "[", "]")?;
            continue;
        }
        break;
    }
    Some(i)
}

fn eval_const_expr(expr: &crate::expr::Expr, line: usize) -> Result<i128, TemplateError> {
    let mut env = Env::new(0);
    match expr.eval(&mut env) {
        Ok(ExprValue::Int(v)) => Ok(v),
        Ok(ExprValue::Bool(b)) => Ok(i128::from(b)),
        Ok(_) => Err(err(line, "enum value must be an integer")),
        Err(e) => Err(err(line, format!("invalid enum value expression: {e}"))),
    }
}

/// Compile an ImHex Pattern Language (`.hexpat`) source into a template.
/// See the module documentation for the supported subset and the deferred
/// constructs (which fail with a clear, line-numbered error).
pub fn parse_hexpat(src: &str) -> Result<Template, TemplateError> {
    parse_hexpat_inner(src, None, None)
}

/// Compile a .hexpat file, resolving quoted '#include "..."' directives
/// relative to the including file's directory (nested includes resolve
/// relative to their own file). Include cycles are an error, a file
/// already included outside the current chain is skipped (include-once),
/// and nesting beyond MAX_INCLUDE_DEPTH is an error. Angle-bracket
/// system includes and includes in parse_hexpat (no base directory)
/// produce a clear error.
pub fn parse_hexpat_from_file(path: &Path) -> Result<Template, TemplateError> {
    let src = std::fs::read_to_string(path).map_err(|e| {
        err(
            0,
            format!("cannot read template file '{}': {e}", path.display()),
        )
    })?;
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let base = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    parse_hexpat_inner(&src, Some(base), Some(key))
}

fn parse_hexpat_inner(
    src: &str,
    base_dir: Option<PathBuf>,
    root_key: Option<PathBuf>,
) -> Result<Template, TemplateError> {
    let toks = lex(src)?;
    let mut parser = Parser::new(toks);
    parser.base_dir = base_dir;
    if let Some(key) = root_key {
        parser.include_seen.insert(key.clone());
        parser.include_ancestors.push(key);
    }
    parser.prescan()?;
    let mut root: Vec<FieldSpec> = Vec::new();
    parser.parse_statements(&mut root, &[], BlockEnd::Eof)?;
    parser.fixup_fields(&mut root)?;
    let order = parser.type_order.clone();
    for name in &order {
        let mut fields = parser
            .types
            .get(name)
            .expect("type_order matches types")
            .fields
            .clone();
        parser.fixup_fields(&mut fields)?;
        parser
            .types
            .get_mut(name)
            .expect("type_order matches types")
            .fields = fields;
    }
    // Resolve enum-typed bitfield members whose enum was defined later.
    let pending = std::mem::take(&mut parser.pending_enum_bits);
    for (def_name, field_name, enum_name, line) in pending {
        let labels = parser
            .enums
            .get(&enum_name)
            .map(|d| d.labels.clone())
            .ok_or_else(|| err(line, format!("unknown type '{enum_name}'")))?;
        let mut applied = false;
        if let Some(def) = parser.types.get_mut(&def_name) {
            for spec in &mut def.fields {
                if spec.name == field_name && matches!(spec.kind, Kind::Bits(..)) {
                    spec.enum_labels = Some(labels.clone());
                    applied = true;
                    break;
                }
            }
        }
        if !applied {
            return Err(err(
                line,
                format!("internal error: bitfield member '{field_name}' of '{def_name}' not found"),
            ));
        }
    }
    let endian = parser.template_endian.unwrap_or(Endian::Little);
    Ok(Template::from_parts(
        None,
        endian,
        root,
        Vec::new(),
        parser.types,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::{FieldNode, TemplateValue};

    fn field<'a>(parent: &'a FieldNode, name: &str) -> &'a FieldNode {
        parent
            .children
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| {
                panic!(
                    "no field '{name}' in {:?}",
                    parent
                        .children
                        .iter()
                        .map(|c| c.name.clone())
                        .collect::<Vec<_>>()
                )
            })
    }

    fn names(node: &FieldNode) -> Vec<&str> {
        node.children.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn top_level_fields_decode_sequentially() {
        let src = "u8 a;\n u16 b[0x2];\n char tag[2];\n";
        let mut data = vec![1u8];
        data.extend_from_slice(&0x0203u16.to_le_bytes());
        data.extend_from_slice(&0x0405u16.to_le_bytes());
        data.extend_from_slice(b"hi");
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 7);
        assert_eq!(tree.fields.len(), 3);
        assert_eq!(tree.fields[0].value, Some(TemplateValue::UInt(1)));
        assert_eq!(tree.fields[1].type_name, "u16[2]");
        assert_eq!(
            tree.fields[1].children[0].value,
            Some(TemplateValue::UInt(0x0203))
        );
        assert_eq!(tree.fields[1].children[1].offset, 3);
        assert_eq!(
            tree.fields[2].value,
            Some(TemplateValue::Str("hi".to_string()))
        );
        assert_eq!(tree.fields[2].offset, 5);
    }

    #[test]
    fn struct_primitives_and_array_sized_by_earlier_field() {
        let src = "\
struct Point { s16 x; s16 y; };
struct Header {
    u32 magic;
    u8 count;
    Point points[count];
    u8 payload[count + 1];
};
Header header;
";
        let mut data = Vec::new();
        data.extend_from_slice(&0x11223344u32.to_le_bytes());
        data.push(2);
        for (x, y) in [(1i16, -2i16), (3i16, 4i16)] {
            data.extend_from_slice(&x.to_le_bytes());
            data.extend_from_slice(&y.to_le_bytes());
        }
        data.extend_from_slice(&[9, 8, 7]);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, data.len() as u64);
        let header = &tree.fields[0];
        assert_eq!(header.name, "header");
        assert_eq!(header.type_name, "Header");
        let magic = field(header, "magic");
        assert_eq!(magic.type_name, "u32");
        assert_eq!(magic.offset, 0);
        assert_eq!(magic.value, Some(TemplateValue::UInt(0x11223344)));
        assert_eq!(field(header, "count").value, Some(TemplateValue::UInt(2)));
        let points = field(header, "points");
        assert_eq!(points.type_name, "Point[count]");
        assert_eq!(points.offset, 5);
        assert_eq!(points.len, 8);
        assert_eq!(names(points), vec!["points[0]", "points[1]"]);
        assert_eq!(points.children[0].type_name, "Point");
        assert_eq!(
            field(&points.children[0], "x").value,
            Some(TemplateValue::Int(1))
        );
        assert_eq!(
            field(&points.children[0], "y").value,
            Some(TemplateValue::Int(-2))
        );
        assert_eq!(field(&points.children[1], "x").offset, 9);
        assert_eq!(
            field(&points.children[1], "y").value,
            Some(TemplateValue::Int(4))
        );
        let payload = field(header, "payload");
        assert_eq!(payload.type_name, "u8[count + 1]");
        assert_eq!(payload.children.len(), 3);
        assert_eq!(payload.children[2].value, Some(TemplateValue::UInt(7)));
    }

    #[test]
    fn signed_float_bool_char_and_padding_fields() {
        let src = "\
/* a block comment across
   two lines */
struct Misc {
    s8 a;
    s64 big;
    float ratio;
    double precise;
    bool flag;
    char initial;
    padding[3];
    u8 after;
};
Misc misc;
";
        let mut data = Vec::new();
        data.push(0xFB); // -5
        data.extend_from_slice(&(-2i64).to_le_bytes());
        data.extend_from_slice(&1.5f32.to_le_bytes());
        data.extend_from_slice(&(-0.25f64).to_le_bytes());
        data.push(1);
        data.push(b'Z');
        data.extend_from_slice(&[0xEE, 0xEE, 0xEE]);
        data.push(0x42);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, data.len() as u64);
        let misc = &tree.fields[0];
        assert_eq!(field(misc, "a").value, Some(TemplateValue::Int(-5)));
        assert_eq!(field(misc, "big").value, Some(TemplateValue::Int(-2)));
        assert_eq!(field(misc, "ratio").type_name, "float");
        assert_eq!(field(misc, "ratio").value, Some(TemplateValue::Float(1.5)));
        assert_eq!(
            field(misc, "precise").value,
            Some(TemplateValue::Float(-0.25))
        );
        assert_eq!(field(misc, "flag").value, Some(TemplateValue::UInt(1)));
        assert_eq!(
            field(misc, "initial").value,
            Some(TemplateValue::Str("Z".to_string()))
        );
        let pad = field(misc, "_pad_1");
        assert_eq!(pad.type_name, "padding[3]");
        assert_eq!(pad.len, 3);
        assert_eq!(
            pad.value,
            Some(TemplateValue::Bytes(vec![0xEE, 0xEE, 0xEE]))
        );
        let after = field(misc, "after");
        assert_eq!(after.offset, 26);
        assert_eq!(after.value, Some(TemplateValue::UInt(0x42)));
    }

    #[test]
    fn enum_fields_carry_labels() {
        let src = "\
enum Kind : u8 { Unknown = 0, Text = 1, Number = 0x10, Auto };
struct Rec { Kind kind; u16 len; };
struct File { u8 version; Kind kinds[2]; Rec rec; };
File file;
";
        // version=9, kinds=[Text, Auto(0x11)], rec.kind=Number, rec.len=0x0203 LE
        let data = [9, 1, 0x11, 0x10, 0x03, 0x02];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let file = &tree.fields[0];
        let kinds = field(file, "kinds");
        assert_eq!(kinds.type_name, "Kind[2]");
        assert_eq!(kinds.children[0].value, Some(TemplateValue::UInt(1)));
        assert_eq!(kinds.children[0].enum_label.as_deref(), Some("Text"));
        assert_eq!(kinds.children[1].value, Some(TemplateValue::UInt(0x11)));
        assert_eq!(kinds.children[1].enum_label.as_deref(), Some("Auto"));
        let rec = field(file, "rec");
        let kind = field(rec, "kind");
        assert_eq!(kind.type_name, "Kind");
        assert_eq!(kind.value, Some(TemplateValue::UInt(0x10)));
        assert_eq!(kind.enum_label.as_deref(), Some("Number"));
        assert_eq!(field(rec, "len").value, Some(TemplateValue::UInt(0x0203)));
        // An unmatched value keeps no label.
        let other = parse_hexpat(src)
            .unwrap()
            .apply(&[9, 0x7F, 0x11, 0x10, 0x03, 0x02]);
        let kinds = field(&other.fields[0], "kinds");
        assert_eq!(kinds.children[0].value, Some(TemplateValue::UInt(0x7F)));
        assert_eq!(kinds.children[0].enum_label, None);
    }

    #[test]
    fn if_else_if_else_blocks_present_and_absent() {
        let src = "\
struct Msg {
    u8 tag;
    u8 flag;
    if (!(flag == 1) && (tag == 2 || tag == 3)) {
        u32 wide;
    } else if (tag == 1) {
        u16 mid;
    } else {
        u8 small;
    }
    u8 tail;
};
Msg m;
";
        let tpl = parse_hexpat(src).unwrap();
        let wide = tpl.apply(&[3, 0, 0xDD, 0xCC, 0xBB, 0xAA, 0x77]);
        assert!(wide.errors.is_empty(), "{:?}", wide.errors);
        let m = &wide.fields[0];
        assert_eq!(names(m), vec!["tag", "flag", "wide", "tail"]);
        assert_eq!(
            field(m, "wide").value,
            Some(TemplateValue::UInt(0xAABBCCDD))
        );
        assert_eq!(field(m, "tail").offset, 6);

        let mid = tpl.apply(&[1, 0, 0x34, 0x12, 0x77]);
        let m = &mid.fields[0];
        assert_eq!(names(m), vec!["tag", "flag", "mid", "tail"]);
        assert_eq!(field(m, "mid").value, Some(TemplateValue::UInt(0x1234)));

        let small = tpl.apply(&[9, 1, 5, 0x77]);
        let m = &small.fields[0];
        assert_eq!(names(m), vec!["tag", "flag", "small", "tail"]);
        assert_eq!(field(m, "small").value, Some(TemplateValue::UInt(5)));
        assert_eq!(field(m, "tail").value, Some(TemplateValue::UInt(0x77)));
    }

    #[test]
    fn member_access_ternary_and_multidimensional_arrays() {
        let src = "\
struct Inner { u8 n; };
struct Outer {
    Inner inner;
    u8 mode;
    u8 data[inner.n];
    u8 vals[mode == 2 ? 1 : 3];
    u16 grid[2][0b11];
};
Outer o;
";
        let tpl = parse_hexpat(src).unwrap();
        let mut data = vec![2u8, 5u8, 10, 11, 20, 21, 22];
        for v in 1..=6u16 {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let tree = tpl.apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let outer = &tree.fields[0];
        let inner = field(outer, "inner");
        assert_eq!(field(inner, "n").value, Some(TemplateValue::UInt(2)));
        let data_arr = field(outer, "data");
        assert_eq!(data_arr.children.len(), 2);
        assert_eq!(data_arr.children[1].value, Some(TemplateValue::UInt(11)));
        let vals = field(outer, "vals");
        assert_eq!(vals.children.len(), 3);
        assert_eq!(vals.children[0].value, Some(TemplateValue::UInt(20)));
        let grid = field(outer, "grid");
        assert_eq!(grid.type_name, "u16[2][3]");
        assert_eq!(grid.children.len(), 6);
        assert_eq!(grid.children[5].name, "grid[5]");
        assert_eq!(grid.children[5].value, Some(TemplateValue::UInt(6)));
        assert_eq!(tree.consumed, data.len() as u64);

        // Ternary takes the other arm when mode == 2.
        let mut data2 = vec![2u8, 2u8, 10, 11, 20];
        for v in 1..=6u16 {
            data2.extend_from_slice(&v.to_le_bytes());
        }
        let tree2 = tpl.apply(&data2);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        let vals2 = field(&tree2.fields[0], "vals");
        assert_eq!(vals2.children.len(), 1);
        assert_eq!(field(&tree2.fields[0], "grid").children.len(), 6);
    }

    #[test]
    fn endian_pragma_and_le_be_prefixes() {
        let src = "#pragma endian big\n\
struct E { u16 a; be u16 b; le u16 c; u32 d; };\n\
E e;\n";
        let tpl = parse_hexpat(src).unwrap();
        assert_eq!(tpl.endian(), Endian::Big);
        let tree = tpl.apply(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let e = &tree.fields[0];
        assert_eq!(field(e, "a").value, Some(TemplateValue::UInt(0x0102)));
        assert_eq!(field(e, "a").type_name, "u16");
        assert_eq!(field(e, "b").value, Some(TemplateValue::UInt(0x0304)));
        assert_eq!(field(e, "c").value, Some(TemplateValue::UInt(0x0605)));
        assert_eq!(field(e, "c").type_name, "u16le");
        assert_eq!(field(e, "d").value, Some(TemplateValue::UInt(0x0708090A)));

        let src2 = "#pragma endian little\n\
struct F { be u32 x; u32 y; };\n\
F f;\n";
        let tpl2 = parse_hexpat(src2).unwrap();
        assert_eq!(tpl2.endian(), Endian::Little);
        let tree2 = tpl2.apply(&[0, 0, 0, 0x2A, 0x2A, 0, 0, 0]);
        let f = &tree2.fields[0];
        assert_eq!(field(f, "x").type_name, "u32be");
        assert_eq!(field(f, "x").value, Some(TemplateValue::UInt(42)));
        assert_eq!(field(f, "y").value, Some(TemplateValue::UInt(42)));
    }

    #[test]
    fn bmp_like_header_end_to_end() {
        let src = "\
#pragma endian little
struct BmpLike {
    char signature[2];
    u32 file_size;
    u16 reserved1;
    u16 reserved2;
    u32 pixel_offset;
    u32 header_size;
    s32 width;
    s32 height;
    u16 planes;
    u16 bits_per_pixel;
    u32 compression;
    u32 image_size;
    s32 x_ppm;
    s32 y_ppm;
    u32 colors_used;
    u32 colors_important;
};
BmpLike bmp;
";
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
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 54);
        let bmp = &tree.fields[0];
        assert_eq!(bmp.type_name, "BmpLike");
        let sig = field(bmp, "signature");
        assert_eq!(sig.type_name, "char[2]");
        assert_eq!(sig.value, Some(TemplateValue::Str("BM".to_string())));
        assert_eq!(field(bmp, "file_size").value, Some(TemplateValue::UInt(54)));
        assert_eq!(field(bmp, "pixel_offset").offset, 10);
        assert_eq!(
            field(bmp, "header_size").value,
            Some(TemplateValue::UInt(40))
        );
        assert_eq!(field(bmp, "width").value, Some(TemplateValue::Int(640)));
        assert_eq!(field(bmp, "height").value, Some(TemplateValue::Int(-480)));
        assert_eq!(
            field(bmp, "bits_per_pixel").value,
            Some(TemplateValue::UInt(24))
        );
        assert_eq!(
            field(bmp, "colors_important").value,
            Some(TemplateValue::UInt(0))
        );
    }

    #[test]
    fn parse_errors_carry_line_numbers() {
        let src = "struct Bad {\n    u32 ok;\n    u8 broken\n    u16 after;\n};\nBad bad;\n";
        let err = parse_hexpat(src).unwrap_err();
        assert_eq!(err.line, 4);
        assert!(err.message.contains("expected ';'"), "{}", err.message);

        let src = "u32 a;\nMystery b;\n";
        let err = parse_hexpat(src).unwrap_err();
        assert_eq!(err.line, 2);
        assert!(
            err.message.contains("unknown type 'Mystery'"),
            "{}",
            err.message
        );
    }

    #[test]
    fn union_overlapping_members_size_is_max() {
        let src = "
struct Pair { u16 lo; u16 hi; };
union Word {
    u32 as_u32;
    u16 as_words[2];
    Pair as_pair;
    u8 small;
};
struct Rec { u8 tag; Word word; u8 tail; };
Rec rec;
";
        // tag=0xEE, word bytes 44 33 22 11, tail=0x99
        let data = [0xEE, 0x44, 0x33, 0x22, 0x11, 0x99];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 6);
        let rec = &tree.fields[0];
        assert_eq!(names(rec), vec!["tag", "word", "tail"]);
        let word = field(rec, "word");
        assert_eq!(word.type_name, "Word");
        assert_eq!(word.offset, 1);
        assert_eq!(word.len, 4);
        // Every member starts at the same offset and keeps its own length.
        let as_u32 = field(word, "as_u32");
        assert_eq!(as_u32.offset, 1);
        assert_eq!(as_u32.len, 4);
        assert_eq!(as_u32.value, Some(TemplateValue::UInt(0x11223344)));
        let as_words = field(word, "as_words");
        assert_eq!(as_words.offset, 1);
        assert_eq!(as_words.len, 4);
        assert_eq!(as_words.children[0].value, Some(TemplateValue::UInt(0x3344)));
        assert_eq!(as_words.children[0].offset, 1);
        assert_eq!(as_words.children[1].value, Some(TemplateValue::UInt(0x1122)));
        assert_eq!(as_words.children[1].offset, 3);
        let as_pair = field(word, "as_pair");
        assert_eq!(as_pair.offset, 1);
        assert_eq!(as_pair.len, 4);
        assert_eq!(field(as_pair, "lo").value, Some(TemplateValue::UInt(0x3344)));
        assert_eq!(field(as_pair, "hi").value, Some(TemplateValue::UInt(0x1122)));
        let small = field(word, "small");
        assert_eq!(small.offset, 1);
        assert_eq!(small.len, 1);
        assert_eq!(small.value, Some(TemplateValue::UInt(0x44)));
        let tail = field(rec, "tail");
        assert_eq!(tail.offset, 5);
        assert_eq!(tail.value, Some(TemplateValue::UInt(0x99)));
    }

    #[test]
    fn union_array_nested_union_and_partial_member() {
        let src = "
union Value { u32 u; s32 s; float f; };
struct Entry { u8 kind; Value v[2]; u8 tail; };
Entry e;
";
        let mut data = vec![7u8];
        data.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        data.extend_from_slice(&1.5f32.to_le_bytes());
        data.push(9);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let entry = &tree.fields[0];
        let v = field(entry, "v");
        assert_eq!(v.type_name, "Value[2]");
        assert_eq!(v.offset, 1);
        assert_eq!(v.len, 8);
        assert_eq!(names(v), vec!["v[0]", "v[1]"]);
        let first = &v.children[0];
        assert_eq!(first.offset, 1);
        assert_eq!(first.len, 4);
        assert_eq!(field(first, "u").value, Some(TemplateValue::UInt(0xFFFFFFFF)));
        assert_eq!(field(first, "s").value, Some(TemplateValue::Int(-1)));
        match &field(first, "f").value {
            Some(TemplateValue::Float(v)) => assert!(v.is_nan(), "0xFFFFFFFF as f32 is NaN"),
            other => panic!("expected NaN float, got {other:?}"),
        }
        let second = &v.children[1];
        assert_eq!(second.offset, 5);
        assert_eq!(field(second, "f").value, Some(TemplateValue::Float(1.5)));
        assert_eq!(field(entry, "tail").offset, 9);
        assert_eq!(tree.consumed, 10);

        // A union inside a union: inner members and raw share the offset.
        let src2 = "
union Inner { u16 a; u8 b[2]; };
union Outer { Inner inner; u32 raw; };
Outer o;
";
        let tree2 = parse_hexpat(src2).unwrap().apply(&[0x34, 0x12, 0x00, 0x00]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        let outer = &tree2.fields[0];
        assert_eq!(outer.len, 4);
        let inner = field(outer, "inner");
        assert_eq!(inner.offset, 0);
        assert_eq!(inner.len, 2);
        assert_eq!(field(inner, "a").value, Some(TemplateValue::UInt(0x1234)));
        assert_eq!(field(outer, "raw").offset, 0);
        assert_eq!(field(outer, "raw").value, Some(TemplateValue::UInt(0x1234)));

        // Truncated data: the wide member errors, the small one still decodes.
        let src3 = "
union Small { u32 wide; u8 only; };
struct Rec { Small u; u8 tail; };
Rec r;
";
        let tree3 = parse_hexpat(src3).unwrap().apply(&[0xAA]);
        let rec = &tree3.fields[0];
        let u = field(rec, "u");
        assert!(u.error.is_some(), "union node should carry the member error");
        let wide = field(u, "wide");
        assert!(wide.error.is_some(), "wide member should be out of bounds");
        assert_eq!(field(u, "only").value, Some(TemplateValue::UInt(0xAA)));
        assert!(field(rec, "tail").error.is_some());
    }

    #[test]
    fn bitfield_decode_right_to_left_default() {
        let src = "
bitfield Flags { a : 3; b : 5; };
struct Rec { Flags flags; u8 tail; };
Rec r;
";
        // 0b1011_0010: a takes the low 3 bits (010), b the high 5 (10110).
        let tree = parse_hexpat(src).unwrap().apply(&[0b1011_0010, 0x77]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 2);
        let rec = &tree.fields[0];
        let flags = field(rec, "flags");
        assert_eq!(flags.type_name, "Flags");
        assert_eq!(flags.offset, 0);
        assert_eq!(flags.len, 1);
        let a = field(flags, "a");
        assert_eq!(a.type_name, "u3");
        assert_eq!(a.offset, 0);
        assert_eq!(a.value, Some(TemplateValue::UInt(2)));
        let b = field(flags, "b");
        assert_eq!(b.type_name, "u5");
        assert_eq!(b.offset, 0);
        assert_eq!(b.value, Some(TemplateValue::UInt(22)));
        let tail = field(rec, "tail");
        assert_eq!(tail.offset, 1);
        assert_eq!(tail.value, Some(TemplateValue::UInt(0x77)));
    }

    #[test]
    fn bitfield_left_to_right_pragma() {
        let src = "#pragma bitfield_order left_to_right
bitfield Flags { a : 3; b : 5; };
struct Rec { Flags flags; u8 tail; };
Rec r;
";
        // 0b1011_0010: a takes the high 3 bits (101), b the low 5 (10010).
        let tree = parse_hexpat(src).unwrap().apply(&[0b1011_0010, 0x77]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let flags = field(&tree.fields[0], "flags");
        assert_eq!(field(flags, "a").value, Some(TemplateValue::UInt(5)));
        assert_eq!(field(flags, "b").value, Some(TemplateValue::UInt(18)));
        assert_eq!(field(&tree.fields[0], "tail").offset, 1);

        let bad = parse_hexpat("#pragma bitfield_order sideways
bitfield B { a : 3; };
").unwrap_err();
        assert_eq!(bad.line, 1);
        assert!(bad.message.contains("bitfield_order"), "{}", bad.message);
    }

    #[test]
    fn bitfield_typed_members_signed_bool_enum_interleaved() {
        let src = "
enum Small : u8 { Zero = 0, One = 1, Big = 7 };
bitfield Mixed {
    unsigned lo : 4;
    signed delta : 4;
    bool flag : 1;
    Small kind : 3;
    u8 bytewise;
    trailing : 4;
};
struct Rec { Mixed m; u8 tail; };
Rec r;
";
        // byte0: lo=0xA (low nibble), delta=-3 = 0b1101 (high nibble) -> 0xDA
        // byte1: flag=1 (bit0), kind=7 (bits1..3) -> 0x0F
        // byte2: regular interleaved u8 at the next byte boundary -> 0x42
        // byte3: trailing low 4 bits = 0 -> 0xF0; tail at offset 4.
        let data = [0xDA, 0x0F, 0x42, 0xF0, 0x99];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 5);
        let m = field(&tree.fields[0], "m");
        assert_eq!(m.len, 4);
        let lo = field(m, "lo");
        assert_eq!(lo.offset, 0);
        assert_eq!(lo.value, Some(TemplateValue::UInt(10)));
        let delta = field(m, "delta");
        assert_eq!(delta.offset, 0);
        assert_eq!(delta.value, Some(TemplateValue::Int(-3)));
        let flag = field(m, "flag");
        assert_eq!(flag.offset, 1);
        assert_eq!(flag.value, Some(TemplateValue::UInt(1)));
        let kind = field(m, "kind");
        assert_eq!(kind.offset, 1);
        assert_eq!(kind.value, Some(TemplateValue::UInt(7)));
        assert_eq!(kind.enum_label.as_deref(), Some("Big"));
        let bytewise = field(m, "bytewise");
        assert_eq!(bytewise.offset, 2);
        assert_eq!(bytewise.value, Some(TemplateValue::UInt(0x42)));
        let trailing = field(m, "trailing");
        assert_eq!(trailing.offset, 3);
        assert_eq!(trailing.value, Some(TemplateValue::UInt(0)));
        assert_eq!(field(&tree.fields[0], "tail").offset, 4);
    }

    #[test]
    fn struct_bit_slices_pack_contiguously() {
        let src = "
struct Rec {
    u8 a : 3;
    u8 b : 5;
    u16 tail;
    s8 c : 4;
    u8 d : 4;
};
Rec r;
";
        // byte0: a=2 (low 3), b=22 (high 5) -> 0b1011_0010
        // bytes1-2: tail 0x1234 LE; byte3: c=-1 (low 4), d=9 (high 4) -> 0x9F
        let data = [0b1011_0010, 0x34, 0x12, 0x9F];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 4);
        let rec = &tree.fields[0];
        assert_eq!(field(rec, "a").value, Some(TemplateValue::UInt(2)));
        assert_eq!(field(rec, "a").type_name, "u8:3");
        assert_eq!(field(rec, "b").offset, 0);
        assert_eq!(field(rec, "b").value, Some(TemplateValue::UInt(22)));
        let tail = field(rec, "tail");
        assert_eq!(tail.offset, 1);
        assert_eq!(tail.value, Some(TemplateValue::UInt(0x1234)));
        let c = field(rec, "c");
        assert_eq!(c.offset, 3);
        assert_eq!(c.value, Some(TemplateValue::Int(-1)));
        let d = field(rec, "d");
        assert_eq!(d.offset, 3);
        assert_eq!(d.value, Some(TemplateValue::UInt(9)));
    }

    #[test]
    fn anonymous_bitfield_and_union_in_struct() {
        let src = "
struct Rec {
    bitfield { a : 3; b : 5; } flags;
    union { u32 raw; u8 bytes[4]; } word;
    u8 tail;
};
Rec r;
";
        let data = [0b1011_0010, 0x44, 0x33, 0x22, 0x11, 0x99];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let rec = &tree.fields[0];
        let flags = field(rec, "flags");
        assert_eq!(flags.offset, 0);
        assert_eq!(flags.len, 1);
        assert_eq!(field(flags, "a").value, Some(TemplateValue::UInt(2)));
        assert_eq!(field(flags, "b").value, Some(TemplateValue::UInt(22)));
        let word = field(rec, "word");
        assert_eq!(word.offset, 1);
        assert_eq!(word.len, 4);
        assert_eq!(field(word, "raw").value, Some(TemplateValue::UInt(0x11223344)));
        let bytes = field(word, "bytes");
        assert_eq!(bytes.offset, 1);
        assert_eq!(bytes.children[0].value, Some(TemplateValue::UInt(0x44)));
        assert_eq!(bytes.children[3].value, Some(TemplateValue::UInt(0x11)));
        assert_eq!(field(rec, "tail").offset, 5);
    }

    #[test]
    fn bitfield_array_and_typed_member() {
        let src = "
bitfield Flags { u8 lo : 4; hi : 4; };
struct Rec { Flags flags[2]; u8 tail; };
Rec r;
";
        // flags[0]: lo=1 (low), hi=2 (high) -> 0x21; flags[1]: lo=3, hi=4 -> 0x43
        let data = [0x21, 0x43, 0xEE];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let rec = &tree.fields[0];
        let flags = field(rec, "flags");
        assert_eq!(flags.type_name, "Flags[2]");
        assert_eq!(flags.len, 2);
        assert_eq!(names(flags), vec!["flags[0]", "flags[1]"]);
        let first = &flags.children[0];
        assert_eq!(first.offset, 0);
        assert_eq!(field(first, "lo").value, Some(TemplateValue::UInt(1)));
        assert_eq!(field(first, "lo").type_name, "u8:4");
        assert_eq!(field(first, "hi").value, Some(TemplateValue::UInt(2)));
        let second = &flags.children[1];
        assert_eq!(second.offset, 1);
        assert_eq!(field(second, "lo").value, Some(TemplateValue::UInt(3)));
        assert_eq!(field(second, "hi").value, Some(TemplateValue::UInt(4)));
        assert_eq!(field(rec, "tail").offset, 2);
        assert_eq!(tree.consumed, 3);
    }

    #[test]
    fn bitfield_parse_errors_are_clear() {
        let zero = parse_hexpat("bitfield B { a : 0; };
").unwrap_err();
        assert!(zero.message.contains("1..=64"), "{}", zero.message);
        let wide = parse_hexpat("struct S { u32 x : 99; };
").unwrap_err();
        assert!(wide.message.contains("1..=64"), "{}", wide.message);
        let too_wide = parse_hexpat("struct S { u8 x : 12; };
").unwrap_err();
        assert!(too_wide.message.contains("exceeds the width"), "{}", too_wide.message);
        let dup = parse_hexpat("bitfield B { a : 3; a : 2; };
").unwrap_err();
        assert!(dup.message.contains("duplicate"), "{}", dup.message);
        let empty = parse_hexpat("bitfield B { };
").unwrap_err();
        assert!(empty.message.contains("at least one field"), "{}", empty.message);
        let empty_union = parse_hexpat("union U { };
").unwrap_err();
        assert!(empty_union.message.contains("at least one member"), "{}", empty_union.message);
    }

    fn hexpat_test_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir()
            .join(format!("hhd-hexpat-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn include_sibling_and_nested_includes() {
        let base = hexpat_test_dir("sibling");
        std::fs::write(
            base.join("common.hexpat"),
            "struct Point { s16 x; s16 y; };
",
        )
        .unwrap();
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(
            base.join("sub/inner.hexpat"),
            "struct Inner { u8 v; };
",
        )
        .unwrap();
        std::fs::write(
            base.join("sub/mid.hexpat"),
            "#include \"inner.hexpat\"
struct Mid { Inner inner; u8 w; };
",
        )
        .unwrap();
        let root = base.join("root.hexpat");
        std::fs::write(
            &root,
            "#include \"common.hexpat\"
#include \"sub/mid.hexpat\"
struct Shape { Point origin; Mid mid; u8 count; };
Shape shape;
",
        )
        .unwrap();
        let mut data = Vec::new();
        data.extend_from_slice(&1i16.to_le_bytes());
        data.extend_from_slice(&(-2i16).to_le_bytes());
        data.extend_from_slice(&[9, 8, 3]);
        let tree = parse_hexpat_from_file(&root).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let shape = &tree.fields[0];
        assert_eq!(shape.type_name, "Shape");
        let origin = field(shape, "origin");
        assert_eq!(field(origin, "x").value, Some(TemplateValue::Int(1)));
        assert_eq!(field(origin, "y").value, Some(TemplateValue::Int(-2)));
        let mid = field(shape, "mid");
        assert_eq!(mid.offset, 4);
        assert_eq!(field(field(mid, "inner"), "v").value, Some(TemplateValue::UInt(9)));
        assert_eq!(field(mid, "w").value, Some(TemplateValue::UInt(8)));
        assert_eq!(field(shape, "count").value, Some(TemplateValue::UInt(3)));
        assert_eq!(tree.consumed, 7);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn include_cycle_is_an_error() {
        let base = hexpat_test_dir("cycle");
        let a = base.join("a.hexpat");
        std::fs::write(&a, "#include \"b.hexpat\"
").unwrap();
        std::fs::write(base.join("b.hexpat"), "#include \"a.hexpat\"
").unwrap();
        let err = parse_hexpat_from_file(&a).unwrap_err();
        assert!(err.message.contains("cycle"), "{}", err.message);
        assert_eq!(err.line, 1);

        // Including the same header twice outside a cycle is skipped.
        std::fs::write(base.join("common.hexpat"), "struct P { u8 v; };
").unwrap();
        let root = base.join("root.hexpat");
        std::fs::write(
            &root,
            "#include \"common.hexpat\"
#include \"common.hexpat\"
P p;
",
        )
        .unwrap();
        let tree = parse_hexpat_from_file(&root).unwrap().apply(&[42]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(field(&tree.fields[0], "v").value, Some(TemplateValue::UInt(42)));

        // A missing include names the resolved path.
        let missing_root = base.join("missing.hexpat");
        std::fs::write(&missing_root, "#include \"nope.hexpat\"
").unwrap();
        let err = parse_hexpat_from_file(&missing_root).unwrap_err();
        assert_eq!(err.line, 1);
        assert!(err.message.contains("nope.hexpat"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn std_size_of_and_endian_constants() {
        let src = "
struct Header { u32 magic; u16 version; };
struct Rec {
    Header header;
    u8 payload[std::mem::size_of(header)];
    u8 tail[sizeof(u16)];
    u8 word[std::mem::size_of(u32)];
    if (std::mem::size_of(header) == 6 && std::endian::little == 1 && std::mem::Endian::Big == 0) {
        u8 marker;
    }
    u8 after;
};
Rec r;
";
        let mut data = Vec::new();
        data.extend_from_slice(&0xAABBCCDDu32.to_le_bytes());
        data.extend_from_slice(&7u16.to_le_bytes());
        for v in 1..=6u8 { data.push(v); }
        data.extend_from_slice(&[0xEE, 0xEE]);
        data.extend_from_slice(&[9, 9, 9, 9]);
        data.push(0x5A);
        data.push(0x3C);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, data.len() as u64);
        let rec = &tree.fields[0];
        let payload = field(rec, "payload");
        assert_eq!(payload.type_name, "u8[_sizeof ( header )]");
        assert_eq!(payload.children.len(), 6);
        assert_eq!(payload.children[5].value, Some(TemplateValue::UInt(6)));
        let tail = field(rec, "tail");
        assert_eq!(tail.children.len(), 2);
        let word = field(rec, "word");
        assert_eq!(word.children.len(), 4);
        assert_eq!(word.offset, 14);
        let marker = field(rec, "marker");
        assert_eq!(marker.offset, 18);
        assert_eq!(marker.value, Some(TemplateValue::UInt(0x5A)));
        assert_eq!(field(rec, "after").offset, 19);
        assert_eq!(field(rec, "after").value, Some(TemplateValue::UInt(0x3C)));
    }

    #[test]
    fn bitfield_members_usable_in_expressions() {
        let src = "
bitfield Flags { n : 4; rest : 4; };
struct Rec {
    Flags flags;
    u8 payload[flags.n];
};
Rec r;
";
        // first byte low nibble n=3 -> 3 payload bytes follow.
        let data = [0x03, 10, 20, 30];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let rec = &tree.fields[0];
        assert_eq!(field(field(rec, "flags"), "n").value, Some(TemplateValue::UInt(3)));
        let payload = field(rec, "payload");
        assert_eq!(payload.offset, 1);
        assert_eq!(payload.children.len(), 3);
        assert_eq!(payload.children[2].value, Some(TemplateValue::UInt(30)));
    }

    #[test]
    fn placement_seeks_forward_and_backward_and_continues_after() {
        let src = "u8 first;\n u8 jumped @ 0x3;\n u8 next;\n u8 back @ 0x1;\n u8 tail;\n";
        let data = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields.len(), 5);
        let at = |i: usize| (tree.fields[i].offset, tree.fields[i].value.clone());
        assert_eq!(at(0), (0, Some(TemplateValue::UInt(0xA0))));
        assert_eq!(at(1), (3, Some(TemplateValue::UInt(0xA3))));
        // Cursor continues after the placed field, not where it was.
        assert_eq!(at(2), (4, Some(TemplateValue::UInt(0xA4))));
        assert_eq!(at(3), (1, Some(TemplateValue::UInt(0xA1))));
        assert_eq!(at(4), (2, Some(TemplateValue::UInt(0xA2))));
    }

    #[test]
    fn placement_on_comma_declarators() {
        let src = "u8 a @ 2, b @ 0;\n u8 after;\n";
        let data = [0xB0, 0xB1, 0xA2, 0xA3];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!((tree.fields[0].offset, tree.fields[0].value.clone()), (2, Some(TemplateValue::UInt(0xA2))));
        assert_eq!((tree.fields[1].offset, tree.fields[1].value.clone()), (0, Some(TemplateValue::UInt(0xB0))));
        // Cursor continues after b (offset 1).
        assert_eq!((tree.fields[2].offset, tree.fields[2].value.clone()), (1, Some(TemplateValue::UInt(0xB1))));
    }

    #[test]
    fn placement_expression_and_placement_inside_struct() {
        let src = "u8 target;\n u16 value @ target;\n u8 after;\n";
        let data = [6, 0, 0, 0, 0, 0, 0xEF, 0xBE, 0x5A];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[1].offset, 6);
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(0xBEEF)));
        assert_eq!(tree.fields[2].offset, 8);
        assert_eq!(tree.fields[2].value, Some(TemplateValue::UInt(0x5A)));

        // Calculated-pointer style: a struct member placed at the
        // offset stored in an earlier member (stream-absolute here).
        let src = "struct Entry { u8 tag; };\n struct Holder { u32 off; Entry entry @ off; u8 tail; };\n Holder holder;\n";
        let data = [5, 0, 0, 0, 0x99, 0x77, 0x66, 0];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let holder = &tree.fields[0];
        let entry = field(holder, "entry");
        assert_eq!(entry.offset, 5);
        assert_eq!(field(entry, "tag").value, Some(TemplateValue::UInt(0x77)));
        // Cursor continued after the placed member.
        assert_eq!(field(holder, "tail").offset, 6);
        assert_eq!(field(holder, "tail").value, Some(TemplateValue::UInt(0x66)));
        assert_eq!(holder.len, 7);
    }

    #[test]
    fn placement_on_struct_array_and_padding() {
        let src = "struct Point { u8 x; u8 y; };\n Point p @ 2;\n u16 arr[2] @ 6;\n padding[2] @ 10;\n u8 after;\n";
        let data = [0xE0, 0xE1, 0x11, 0x22, 0xE4, 0xE5, 0x44, 0x33, 0x66, 0x55, 0xC0, 0xC1, 0x5A];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let p = &tree.fields[0];
        assert_eq!((p.offset, p.len), (2, 2));
        assert_eq!(field(p, "x").value, Some(TemplateValue::UInt(0x11)));
        assert_eq!(field(p, "y").value, Some(TemplateValue::UInt(0x22)));
        let arr = &tree.fields[1];
        assert_eq!(arr.offset, 6);
        assert_eq!(arr.children[0].value, Some(TemplateValue::UInt(0x3344)));
        assert_eq!(arr.children[1].value, Some(TemplateValue::UInt(0x5566)));
        let pad = &tree.fields[2];
        assert_eq!(pad.name, "_pad_1");
        assert_eq!((pad.offset, pad.len), (10, 2));
        let after = &tree.fields[3];
        assert_eq!(after.offset, 12);
        assert_eq!(after.value, Some(TemplateValue::UInt(0x5A)));
    }

    #[test]
    fn placement_out_of_bounds_is_a_field_error() {
        let tree = parse_hexpat("u8 a;\n u32 b @ 0x40;\n u8 c;\n")
            .unwrap()
            .apply(&[1, 2, 3, 4]);
        assert_eq!(tree.fields.len(), 2, "c must not be decoded");
        let b = &tree.fields[1];
        assert_eq!(b.name, "b");
        assert_eq!(b.offset, 0x40);
        assert_eq!(b.len, 0);
        assert!(b.error.as_deref().is_some_and(|e| e.contains("out of bounds")), "{:?}", b.error);
        assert_eq!(tree.errors.len(), 1);
        assert!(tree.errors[0].contains("b"), "{:?}", tree.errors);

        // Partially out of bounds uses the usual read error shape.
        let tree = parse_hexpat("u16 x @ 3;\n").unwrap().apply(&[1, 2, 3, 4]);
        assert_eq!(tree.fields.len(), 1);
        assert_eq!(tree.fields[0].offset, 3);
        assert_eq!(
            tree.fields[0].error.as_deref(),
            Some("out of bounds: need 2 bytes at 0x00000003, have 1")
        );
    }

    #[test]
    fn pointer_placement_and_dereference_follow_stored_offset() {
        // Real form: u32 storage at 0 holds the target offset 8.
        let src = "u16 *ptr : u32 @ 0x0;\n u8 after;\n";
        let data = [8, 0, 0, 0, 0xEE, 0xEE, 0xEE, 0xEE, 0xEF, 0xBE];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let ptr = &tree.fields[0];
        assert_eq!((ptr.offset, ptr.len), (0, 4));
        assert_eq!(ptr.type_name, "u16 * : u32");
        assert_eq!(ptr.value, Some(TemplateValue::UInt(8)));
        assert!(ptr.error.is_none());
        let deref = field(ptr, "*ptr");
        assert_eq!((deref.offset, deref.len), (8, 2));
        assert_eq!(deref.value, Some(TemplateValue::UInt(0xBEEF)));
        // Cursor advanced past the storage, not past the target.
        assert_eq!(tree.fields[1].offset, 4);
        assert_eq!(tree.fields[1].value, Some(TemplateValue::UInt(0xEE)));

        // Shorthand without ':' defaults to u32 storage, sequential.
        let src = "u32 addr;\n u16 *p;\n u8 after;\n";
        let data = [12, 0, 0, 0, 12, 0, 0, 0, 0xEE, 0, 0, 0, 0x34, 0x12];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let p = &tree.fields[1];
        assert_eq!((p.offset, p.len), (4, 4));
        assert_eq!(p.value, Some(TemplateValue::UInt(12)));
        let deref = field(p, "*p");
        assert_eq!(deref.offset, 12);
        assert_eq!(deref.value, Some(TemplateValue::UInt(0x1234)));
        assert_eq!(tree.fields[2].offset, 8);
    }

    #[test]
    fn pointer_to_struct_and_pointer_to_array() {
        let src = "struct Val { u8 x; u8 y; };\n Val *v : u32 @ 0x0;\n u32 *arr[3] : u16 @ 0x8;\n";
        let mut data = vec![0u8; 32];
        data[0] = 16; // v storage (u32) -> Val at 16
        data[8] = 20; // arr storage (u16) -> u32[3] at 20
        data[16] = 0x41;
        data[17] = 0x42;
        data[20..24].copy_from_slice(&0x11223344u32.to_le_bytes());
        data[24..28].copy_from_slice(&0x55667788u32.to_le_bytes());
        data[28..32].copy_from_slice(&0x99AABBCCu32.to_le_bytes());
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let v = &tree.fields[0];
        assert_eq!(v.value, Some(TemplateValue::UInt(16)));
        let deref = field(v, "*v");
        assert_eq!((deref.offset, deref.type_name.as_str()), (16, "Val"));
        assert_eq!(field(deref, "x").value, Some(TemplateValue::UInt(0x41)));
        assert_eq!(field(deref, "y").value, Some(TemplateValue::UInt(0x42)));
        let arr = &tree.fields[1];
        assert_eq!((arr.offset, arr.len), (8, 2));
        assert_eq!(arr.type_name, "u32[3] * : u16");
        assert_eq!(arr.value, Some(TemplateValue::UInt(20)));
        let deref = field(arr, "*arr");
        assert_eq!((deref.offset, deref.len), (20, 12));
        assert_eq!(names(deref), vec!["arr[0]", "arr[1]", "arr[2]"] );
        assert_eq!(deref.children[0].value, Some(TemplateValue::UInt(0x11223344)));
        assert_eq!(deref.children[2].value, Some(TemplateValue::UInt(0x99AABBCC)));
    }

    #[test]
    fn pointer_bad_target_errors_the_child_not_the_pointer() {
        let tree = parse_hexpat("u16 *p : u32;\n").unwrap().apply(&[0xFF, 0, 0, 0]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let p = &tree.fields[0];
        assert_eq!(p.value, Some(TemplateValue::UInt(255)));
        assert!(p.error.is_none());
        let deref = field(p, "*p");
        assert_eq!(deref.offset, 255);
        assert!(deref.error.as_deref().is_some_and(|e| e.contains("out of bounds")), "{:?}", deref.error);

        // A negative signed storage value errors the child as well.
        let tree = parse_hexpat("u16 *p : s16;\n").unwrap().apply(&[0xFF, 0xFF]);
        let p = &tree.fields[0];
        assert_eq!(p.value, Some(TemplateValue::Int(-1)));
        let deref = field(p, "*p");
        assert!(deref.error.as_deref().is_some_and(|e| e.contains("negative")), "{:?}", deref.error);
    }

    #[test]
    fn dollar_is_the_current_offset() {
        let src = "u32 hdr;\n u8 data[$];\n u8 one @ $;\n u8 two @ $ + 2;\n";
        let data = [0x44, 0x33, 0x22, 0x11, 10, 11, 12, 13, 0xA8, 0xEE, 0xEE, 0xB1];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        // After the 4-byte header, $ is 4: four payload bytes follow.
        let payload = &tree.fields[1];
        assert_eq!((payload.offset, payload.len), (4, 4));
        assert_eq!(payload.children.len(), 4);
        assert_eq!(payload.children[3].value, Some(TemplateValue::UInt(13)));
        // Placing at $ keeps the cursor where decoding already is.
        assert_eq!(tree.fields[2].offset, 8);
        assert_eq!(tree.fields[2].value, Some(TemplateValue::UInt(0xA8)));
        // $ in the seek expression sees the pre-seek cursor (9) + 2.
        assert_eq!(tree.fields[3].offset, 11);
        assert_eq!(tree.fields[3].value, Some(TemplateValue::UInt(0xB1)));

        let err = parse_hexpat("u8 x[$[0]];\n").unwrap_err();
        assert!(err.message.contains("$[n]"), "{}", err.message);
    }

    #[test]
    fn using_alias_for_primitive_struct_and_enum() {
        let src = "using MyU32 = u32;\n using Word = MyU32;\n using BE16 = be u16;\n struct Point { u8 x; u8 y; };\n using P2 = Point;\n enum Mode : u8 { Off = 0, On = 1 };\n using Kind = Mode;\n struct Rec { Word a; MyU32 b; BE16 c; P2 p; Kind k; };\n Rec r;\n";
        let data = [0x78, 0x56, 0x34, 0x12, 0xEF, 0xBE, 0x00, 0x00, 0x12, 0x34, 0x41, 0x42, 0x01];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let rec = &tree.fields[0];
        assert_eq!(field(rec, "a").type_name, "Word");
        assert_eq!(field(rec, "a").value, Some(TemplateValue::UInt(0x12345678)));
        assert_eq!(field(rec, "b").type_name, "MyU32");
        assert_eq!(field(rec, "b").value, Some(TemplateValue::UInt(0xBEEF)));
        // The alias carries its forced endianness.
        assert_eq!(field(rec, "c").value, Some(TemplateValue::UInt(0x1234)));
        let p = field(rec, "p");
        assert_eq!(p.type_name, "P2");
        assert_eq!(field(p, "x").value, Some(TemplateValue::UInt(0x41)));
        assert_eq!(field(p, "y").value, Some(TemplateValue::UInt(0x42)));
        let k = field(rec, "k");
        assert_eq!(k.type_name, "Kind");
        assert_eq!(k.enum_label.as_deref(), Some("On"));
    }

    #[test]
    fn using_forward_declaration_and_alias_reuse() {
        let src = "using Later;\n struct S { Later x; };\n struct Later { u8 v; };\n using Addr = u32;\n using Sz = u8;\n enum E : Sz { A = 1 };\n u16 *p : Addr @ 0x0;\n S s @ 0x8;\n E e @ 0xd;\n u8 buf[sizeof(Addr)];\n";
        let mut data = vec![0u8; 19];
        data[0] = 8; // p storage -> S at 8
        data[8] = 0x77;
        data[13] = 1;
        data[14..18].copy_from_slice(&[1, 2, 3, 4]);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let p = &tree.fields[0];
        assert_eq!(p.value, Some(TemplateValue::UInt(8)));
        let deref = field(p, "*p");
        assert_eq!(deref.offset, 8);
        assert_eq!(deref.value, Some(TemplateValue::UInt(0x77)));
        assert_eq!(tree.fields[1].offset, 8);
        assert_eq!(field(field(&tree.fields[1], "x"), "v").value, Some(TemplateValue::UInt(0x77)));
        assert_eq!(tree.fields[2].enum_label.as_deref(), Some("A"));
        // sizeof(alias-to-u32) sizes the array with 4 elements.
        let buf = &tree.fields[3];
        assert_eq!((buf.offset, buf.len, buf.children.len()), (14, 4, 4));
    }

    #[test]
    fn alias_cycle_pointer_to_pointer_and_placed_bit_slice_errors() {
        let cycle = parse_hexpat("using A = B;\n using B = A;\n A x;\n").unwrap_err();
        assert!(cycle.message.contains("alias cycle"), "{}", cycle.message);
        let pp = parse_hexpat("u8 **p;\n").unwrap_err();
        assert!(pp.message.contains("pointer to pointer"), "{}", pp.message);
        let slice = parse_hexpat("struct S { u8 a : 3 @ 0; };\n S s;\n").unwrap_err();
        assert!(slice.message.contains("bit slice"), "{}", slice.message);
        let alias_ptr = parse_hexpat("using P = u16 * : u32;\n").unwrap_err();
        assert!(alias_ptr.message.contains("pointer"), "{}", alias_ptr.message);
    }

    #[test]
    fn deferred_constructs_fail_with_clear_errors() {
        // Pointers and placement are supported now (dedicated tests
        // above); the snippets they used to reject must parse.
        assert!(parse_hexpat("struct S { u8 *p; };\nS s;\n").is_ok());
        assert!(parse_hexpat("struct S { u8 x; };\nS s @ 0x0;\n").is_ok());

        // Unions are supported now; an empty one is invalid, not deferred.
        let union = parse_hexpat("union U { };
").unwrap_err();
        assert!(union.message.contains("union"), "{}", union.message);
        assert!(parse_hexpat("union U { u8 a; };
U u;
").is_ok());

        let include = parse_hexpat("#include <std/mem.pat>
u8 x;
").unwrap_err();
        assert_eq!(include.line, 1);
        assert!(include.message.contains("#include"), "{}", include.message);
        assert!(include.message.contains("system"), "{}", include.message);

        let include_str = parse_hexpat("#include \"other.hexpat\"
u8 x;
").unwrap_err();
        assert_eq!(include_str.line, 1);
        assert!(
            include_str.message.contains("parse_hexpat_from_file"),
            "{}",
            include_str.message
        );

        let bitfield = parse_hexpat("struct S { float flags : 3; };
S s;
").unwrap_err();
        assert!(
            bitfield.message.contains("bit slices"),
            "{}",
            bitfield.message
        );

        let std_name = parse_hexpat("struct S { u8 x[std::mem::nope()]; };
S s;
").unwrap_err();
        assert!(
            std_name.message.contains("not supported"),
            "{}",
            std_name.message
        );
    }
}
