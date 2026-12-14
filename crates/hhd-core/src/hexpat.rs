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
//! - Per-declaration endianness prefixes, which are real `.hexpat` syntax:
//!   `be u32 x;` / `le u16 y;` override the pragma default for that field.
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
//! construct and its line): placement (`Type var @ offset;`) and
//! pointers (`*` declarators, `$`), unions, bitfields (`bitfield`
//! types and `u8 x : 3;`), `match` statements, `#include` and other
//! preprocessor directives besides `#pragma`, the standard library
//! (`std::...` names and functions), user functions (`fn`/`auto`),
//! loops and other statements, namespaces and scoped type names,
//! templates/generics (`Type<...>`), attributes (`[[...]]`), `using`
//! aliases, field initializers/assignments, unsized arrays (`Type x[];`),
//! enum ranges (`A = 0x00 ... 0x7F`), 96/128-bit integers and
//! `sizeof(type)` (the engine's integer primitives are at most 8 bytes).
//! Because placement is deferred, endian-prefixed non-struct types must
//! be declared sequentially (inside a struct or at the top level), not
//! placed with `@`.

use crate::expr::{parse_expr, Env, Value as ExprValue};
use crate::inspector::Endian;
use crate::template::{Count, FieldSpec, Kind, Prim, StrEnc, Template, TemplateError, TypeDef};
use std::collections::{HashMap, HashSet};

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
            // Other pragmas are ignored.
            _ => Ok(()),
        },
        Some("include") => Err(err(
            line,
            "#include is not supported in this hexpat subset yet (includes are deferred)",
        )),
        Some(other) => Err(err(
            line,
            format!("unsupported preprocessor directive '#{other}' (only '#pragma endian' is supported)"),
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
    /// The first pragma seen (the template-level endianness).
    template_endian: Option<Endian>,
    types: HashMap<String, TypeDef>,
    type_order: Vec<String>,
    enums: HashMap<String, EnumDef>,
    /// Enum names from a pre-scan, for forward references in messages.
    enum_names: HashSet<String>,
    pad_counter: usize,
    depth: usize,
}

impl Parser {
    fn new(toks: Vec<Token>) -> Self {
        Self {
            toks,
            pos: 0,
            endian: Endian::Little,
            template_endian: None,
            types: HashMap::new(),
            type_order: Vec::new(),
            enums: HashMap::new(),
            enum_names: HashSet::new(),
            pad_counter: 0,
            depth: 0,
        }
    }

    fn prescan(&mut self) {
        for w in self.toks.windows(2) {
            if let (Some(name), Some(next)) = (w[0].ident(), w[1].ident()) {
                if name == "enum" {
                    self.enum_names.insert(next.to_string());
                }
            }
        }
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
        while let TokKind::PragmaEndian(endian) = self.peek().kind {
            self.bump();
            if self.template_endian.is_none() {
                self.template_endian = Some(endian);
            }
            self.endian = endian;
        }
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
            let def = parser.enums.get(enum_name)?;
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
                                        "scoped name '{name}::{member}' is not supported (namespaces and the std library are deferred)"
                                    ),
                                ));
                            }
                        }
                    }
                    match name.as_str() {
                        "true" => out.push_str("1 "),
                        "false" => out.push_str("0 "),
                        "sizeof" if toks.get(i + 1).is_some_and(|t| t.is_sym("(")) => {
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
                        return Err(err(
                            tok.line,
                            "'$' (current address) is not supported in this hexpat subset yet",
                        ))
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
        let tok = self.peek().clone();
        match &tok.kind {
            TokKind::Ident(name) => match name.as_str() {
                "struct" => self.parse_struct_def()?,
                "enum" => self.parse_enum_def()?,
                "padding" => {
                    out.push(self.parse_padding(cond_stack)?);
                }
                "if" => self.parse_if(out, cond_stack, Vec::new())?,
                "else" => {
                    return Err(err(tok.line, "unexpected 'else' without a matching 'if'"))
                }
                "union" => {
                    return Err(err(tok.line, "union types are not supported in this hexpat subset yet (deferred)"))
                }
                "bitfield" => {
                    return Err(err(tok.line, "bitfield types are not supported in this hexpat subset yet (deferred)"))
                }
                "namespace" => {
                    return Err(err(tok.line, "namespaces are not supported in this hexpat subset yet (deferred)"))
                }
                "using" => {
                    return Err(err(tok.line, "'using' type aliases are not supported in this hexpat subset yet (deferred)"))
                }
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
                return Err(err(tok.line, "'$' (current address) is not supported in this hexpat subset yet (deferred)"))
            }
            TokKind::Sym(s) if s == "@" => {
                return Err(err(tok.line, "placement with '@' is not supported in this hexpat subset yet (deferred); declare fields sequentially"))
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
        self.expect_sym(";", "after the padding declaration")?;
        Ok(field_spec(
            name,
            type_name,
            Kind::Bytes {
                count,
                terminator: None,
            },
            None,
            condition,
            line,
        ))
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
        if self.at_sym("*") {
            return Err(err(
                type_line,
                "pointers ('*') are not supported in this hexpat subset yet (deferred)",
            ));
        }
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
        let ty = classify_type(&type_name, type_line)?;
        if explicit_endian.is_some() && matches!(ty, TyInfo::User(_)) {
            return Err(err(
                type_line,
                format!(
                    "an endian prefix cannot be applied to user type '{type_name}' in this subset; set '#pragma endian' for its fields instead"
                ),
            ));
        }
        let effective_endian = explicit_endian.unwrap_or(self.endian);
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
                return Err(err(
                    name_line,
                    "pointers ('*') are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if self.at_sym(":") {
                return Err(err(
                    name_line,
                    "bitfield declarations ('name : bits') are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if self.at_sym("=") {
                return Err(err(
                    name_line,
                    "field initializers and assignments are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if self.at_sym("@") {
                return Err(err(
                    name_line,
                    "placement with '@' is not supported in this hexpat subset yet (deferred); declare fields sequentially",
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
                return Err(err(
                    name_line,
                    "bitfield declarations ('name : bits') are not supported in this hexpat subset yet (deferred)",
                ));
            }
            if self.at_sym("@") {
                return Err(err(
                    name_line,
                    "placement with '@' is not supported in this hexpat subset yet (deferred); declare fields sequentially",
                ));
            }
            if self.at_sym("=") {
                return Err(err(
                    name_line,
                    "field initializers and assignments are not supported in this hexpat subset yet (deferred)",
                ));
            }
            specs.push(self.make_field_spec(
                &ty,
                &base_type_name,
                effective_endian,
                name,
                &dims,
                cond_stack,
                name_line,
            )?);
            if self.eat_sym(",") {
                continue;
            }
            break;
        }
        self.expect_sym(";", "after the field declaration")?;
        Ok(specs)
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
            },
        );
        Ok(())
    }

    /// Parse an optional `le`/`be` prefix plus the enum underlying type.
    fn parse_enum_base(&mut self) -> Result<(Prim, Endian), TemplateError> {
        let mut endian = self.endian;
        if self.at_ident("le") || self.at_ident("be") {
            let word = self.peek().text();
            self.bump();
            endian = if word == "le" {
                Endian::Little
            } else {
                Endian::Big
            };
        }
        let (base, line) = self.expect_ident("an enum underlying type")?;
        match classify_type(&base, line)? {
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
        is_builtin_type_name(first) && self.peek_at(1).is_sym("{")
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
    let toks = lex(src)?;
    let mut parser = Parser::new(toks);
    parser.prescan();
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
    fn deferred_constructs_fail_with_clear_errors() {
        let pointer = parse_hexpat("struct S { u8 *p; };\nS s;\n").unwrap_err();
        assert!(pointer.message.contains("pointer"), "{}", pointer.message);

        let placement = parse_hexpat("struct S { u8 x; };\nS s @ 0x0;\n").unwrap_err();
        assert_eq!(placement.line, 2);
        assert!(
            placement.message.contains("placement"),
            "{}",
            placement.message
        );

        let union = parse_hexpat("union U { u8 a; };\n").unwrap_err();
        assert!(union.message.contains("union"), "{}", union.message);

        let include = parse_hexpat("#include <std/mem.pat>\nu8 x;\n").unwrap_err();
        assert_eq!(include.line, 1);
        assert!(include.message.contains("#include"), "{}", include.message);

        let bitfield = parse_hexpat("struct S { u8 flags : 3; };\nS s;\n").unwrap_err();
        assert!(
            bitfield.message.contains("bitfield"),
            "{}",
            bitfield.message
        );
    }
}
