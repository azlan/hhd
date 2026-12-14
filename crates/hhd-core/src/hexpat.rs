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
//!   and nesting is capped. Angle-bracket system includes under the
//!   built-in '<std/...>' / '<type/...>' modules are provided by the
//!   subset below (other system paths resolve relative to the file
//!   when present, else error). 'import std.mem;' / 'import type.x;'
//!   statements are likewise accepted.
//! - Preprocessor macros: object-like and function-like '#define'
//!   (applied to uses after the definition) and '#undef'. Expansion
//!   is token-level (arguments are parenthesized on substitution).
//! - '[[...]]' attributes are consumed and ignored, except
//!   '[[... no_unique_address ...]]', which marks the field as an
//!   overlay: it decodes at the current offset but the scope cursor
//!   is restored afterwards (visualizer fields over the whole file).
//! - Std subset in expressions: 'std::mem::size_of(x)' (same as
//!   'sizeof(x)'; a built-in or fixed-size user type name gives its
//!   byte size, a variable gives its decoded size),
//!   'std::mem::size()' (data size), 'std::mem::eof()',
//!   'std::mem::read_unsigned(offset, size[, endian])' /
//!   'read_signed' / 'read_string' (peek at stream-relative offsets;
//!   unsigned reads take 1..16 bytes, signed 1..8; endian 0 = big,
//!   1/little/native = little),
//!   'std::mem::find_sequence_in_range(occurrence, from, to, ...bytes)' /
//!   'find_sequence(occurrence, ...bytes)' (and the 'find_string' /
//!   'find_string_in_range' string siblings): the occurrence-th match
//!   in the stream-relative range, or -1 when absent,
//!   'std::core::member_count(x)' (list/bytes/struct size),
//!   'std::core::array_index()' (current array element index),
//!   'std::math::pow' /
//!   'min' / 'max' / 'abs', 'std::string::to_string' / 'length' /
//!   'substr' / 'starts_with' / 'ends_with' / 'contains' (plus the
//!   'str(x)' cast for integer-to-character conversion),
//!   'std::endian::little'/'big' (= 1/0) and
//!   'std::mem::Endian::Little'/'Big'/'Native' (= 1/0/2, the std
//!   enum order), 'builtin::std::...' (prefix dropped) and
//!   'addressof(field)'. All other 'std::...' names are deferred.
//! - The top level is an implicit struct body: declarations decode
//!   sequentially from offset 0, so both plain top-level fields and a
//!   single placed-type declaration such as `Header header;` work.
//! - Type definitions: `struct Name { ... };` and
//!   `enum Name : u8 { A = 1, B = 0x10 };` (the colon and base may be
//!   dropped, in which case the underlying type defaults to `u8`).
//!   Enum members without a value continue from the previous member
//!   (the first member is 0). Enum-typed fields decode their underlying
//!   integer and carry the member label on the node (`enum_label`).
//!   The base may also be a user type resolving to an integer: an alias
//!   chain to a built-in, another enum, a single-integer-field wrapper
//!   struct/union, a byte-aligned bitfield, or a `[[transform("fn")]]`
//!   type whose transform function returns an integer-typed local or
//!   parameter (the base must be defined before the enum). For transform
//!   types the enum decodes as the transform *value's* fixed-width
//!   integer, not by running the transform over the (possibly
//!   variable-length) encoding - the RAR `vint` enum case.
//! - Transform types on ordinary fields: a field whose type carries
//!   `[[transform("fn")]]` decodes as its struct (children stay in the
//!   tree) and binds the transform function's return value into
//!   expressions, so `vint size;` can size a following array. Requires
//!   the fn to be runtime-compilable; otherwise the struct value is
//!   bound instead (previous behavior).
//! - Fields: `u8`/`s8`/`u16`/`s16`/`u24`/`s24`/`u32`/`s32`/`u48`/`s48`/
//!   `u64`/`s64`/`u96`/`s96`/`u128`/`s128`, `float`, `double` (also
//!   `f32`/`f64` spellings), `bool`,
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
//!   at the top level). At the top level the cursor advances past the
//!   placed field; inside a struct/union body it is a calculated-pointer
//!   view that does not contribute to the struct's size (cursor
//!   restored), matching ImHex. An out-of-bounds placement is a field
//!   error node, like other out-of-bounds reads.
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
//! - Namespaces: `namespace a::b { ... }` registers types, enums and
//!   functions under the qualified name; unqualified references inside
//!   (or anywhere) resolve through a suffix fallback, and
//!   `ns::Type` / `ns::Enum::Member` / `ns::fn(...)` work in type
//!   and expression position. `using namespace ns;` is accepted.
//! - Scoped/generic built-in types: `type::time32_t`/`time64_t`,//!   `std::time::EpochTime`/`FileTime`, `type::byte` (fixed-size
//!   integer spellings), `type::GUID` (16 raw bytes),
//!   `type::DOSTime`/`type::DOSDate`/`type::DOSDateTime` (also
//!   `std::time::` spellings) as real 16-bit bitfield structs with the
//!   documented MS-DOS packing (members `seconds`/`minutes`/`hours`,
//!   `day`/`month`/`year`; `year` is an offset from 1980 and available
//!   to expressions via member access);
//!   `type::Magic<"GIF">` / `type::Magic<u8[N]>` (raw bytes of the
//!   given size) and `type::Size<T>` (decodes as T);
//!   `std::string::SizedString<SizeType>` / `SizedString16<SizeType>`
//!   (a size field plus that many char/char16 elements). Other
//!   generics are deferred.
//! - Functions: `fn name(params) { ... }` definitions are inlined at
//!   call sites. Pure straight-line bodies (`Type local = expr;`
//!   locals plus one final `return expr;`) are substituted into the
//!   call expression. Bodies that assign variables other than their
//!   own parameters/locals (globals), use compound assignments, or
//!   call such fns are compiled to runtime bodies executed at the
//!   call site, so global mutations take effect; other side-effect
//!   statements are skipped. Bodies with control flow - 'if'/'else'
//!   (early 'return' included), 'while', 'do'-'while' and 'for' loops
//!   in both the ImHex comma form '(init, cond, step)' and the C
//!   semicolon form, plus 'break'/'continue' - always run as runtime
//!   bodies on a capped executor (1,000,000 iterations per loop
//!   execution, then a clear error). Definitions are collected before
//!   parsing, so a call may precede its 'fn'.
//! - 'match': `match (expr) { (pat): decls ... (_): decls }` with
//!   `|` alternatives; arm fields carry `expr == pat` (plus the
//!   negation of earlier arms). 'if (c) break;' in a statement list
//!   guards the remaining fields in that list with `not (c)` (the
//!   enclosing 'while' array does not stop early - approximation).
//! - Struct inheritance: `struct Child : Parent { ... }` prepends
//!   the parent's fields (the parent must be defined first).
//! - Unsized and while arrays: `char name[];` reads a
//!   NUL-terminated string, `T name[];` repeats to the stream end,
//!   and `T name[while (cond)]` decodes elements while cond holds
//!   (evaluated before each element). Enum ranges
//!   (`A = 0 ... 7`) label every value in the range.
//! - Mutable pattern variables: `Type name = expr;` inside a struct,
//!   union or fn body (and `auto name = expr;`) declares a local
//!   variable instead of a decoded field - it produces no node, per
//!   the ImHex docs, and later expressions in the same scope see its
//!   current value. `name op= expr;` assignments ('=', '+=', '-=',
//!   and the member/element forms `a.b op= expr;` / `arr[i] op= expr;`
//!   (chains such as `arr[i].b op= expr;` included; struct/union
//!   bodies and fn bodies, updating the target's decoded binding),
//!   '*=', '/=', '%=', '&=', '|=', '^=', '<<=', '>>=') update the
//!   innermost visible declaration (the live scope stack): an
//!   unplaced top-level `Type name;` whose name is assigned anywhere
//!   is a global variable (default 0), visible to nested scopes and
//!   to inlined fns; a shadowing local captures assignments made in
//!   its scope. Declared types are checked at evaluation: assigning
//!   to an unknown variable, a value of the wrong kind, or a value
//!   outside the declared width is a line-numbered error, never a
//!   panic. Call statements (`std::error("...");` and friends) stay
//!   parsed-and-ignored, except calls to side-effectful user fns,
//!   which execute for their assignments.
//! - Type aliases: `using Alias = [le|be] Type;` (chains allowed;
//!   alias targets may be built-ins, enums or structs) and the forward
//!   declaration `using Name;`. Aliases are file-global wherever the
//!   statement appears and are usable as any field type, enum base,
//!   bitfield member type, pointer (pointee or storage) type and in
//!   `sizeof(...)` for built-in targets.
//! - `$` in expressions is the current stream-relative offset
//!   (`_io.pos` here), evaluated at the field/seek point; `$[expr]`
//!   reads the byte at that absolute stream address. `$ = expr;` moves
//!   the cursor (a struct's used size when it seeks past its fields).
//! - Pattern-level loops: `for (init; cond; step) { ... }` (both the
//!   C semicolon form and the ImHex comma form, empty condition =
//!   always true), `while (cond) { ... }` and `do { ... } while (cond);`
//!   at the top level and inside structs/unions. Init/step segments are
//!   declarations, assignments, `++`/`--` or calls to side-effectful
//!   user fns; the condition is re-evaluated before every iteration in
//!   the loop scope (capped at 1,000,000 iterations, then a clear
//!   error). `repeat: while(...)` arrays are unaffected. Inside a loop
//!   body `_parent` denotes the loop/iteration scope (like `for-in`
//!   bodies), so enclosing fields are reached by plain name there.
//! - Conditionals: `if (expr) { ... }` blocks, single-statement forms
//!   (`if (expr) u8 x;`), `else if` chains and `else`, at the top level
//!   and inside structs. The condition is evaluated once at the branch
//!   point into a hidden bool (so a later field's cursor or a mutated
//!   variable cannot change it); earlier conditions are negated for
//!   `else` branches. A field whose condition is false produces no node.
//! - `Type name in;` / `Type name out;`: configurable variables (the
//!   ImHex settings tab) that decode nothing; they default to the
//!   type's zero value.
//! - Globals: top-level fields are visible by plain name from nested
//!   structs and fn bodies (ImHex pattern semantics), innermost wins.
//! - Expressions are translated token-wise into the shared expression
//!   subset ([`crate::expr`]): `&&` -> `and`, `||` -> `or`, prefix `!`
//!   -> `not`, `true`/`false` -> `1`/`0`, `Enum::Member` -> its numeric
//!   value, `parent.field` -> `_parent.field` (multi-level chains
//!   `parent.parent.field` / `_parent._parent.field` step up one live
//!   scope per segment), `sizeof(x)` ->
//!   `_sizeof(x)`, `addressof(x)` -> `_offsetof(x)`, and prefix
//!   `~x` -> `(-(x) - 1)`. Member access,
//!   indexing, arithmetic, comparison, bitwise/shift operators,
//!   parentheses and the ternary operator are supported.
//!
//! Type-name rendering follows the template DSL convention: a field
//! whose endianness was forced with a `le`/`be` prefix that differs
//! from the pragma default is spelled e.g. `u16le`/`u32be`; arrays keep
//! their written dimensions (`u8[4]`, `Point[count]`).
//!
//! Deliberately deferred (each produces a clear parse error naming the
//! construct and its line unless noted): 'try'/'catch' statements in
//! pattern bodies, 'match' in fn bodies, array/pointer/bit-slice and
//! anonymous-type instance initializers, locals inside bitfield
//! bodies, '++'/'--' inside expressions, the rest of the standard
//! library beyond the subset above, string formatting
//! ('std::format' in evaluated positions; inside '[[...]]' it is
//! simply skipped with the attribute), templates/generics beyond
//! the built-in 'type::Size'/'type::Magic' spellings, struct
//! parameters, pointer dereference in expressions ('*p', 'p->f'),
//! the comma operator. 96/128-bit fields decode as 12/16 raw bytes in
//! the tree and WideInt values in expressions; comparison (signed
//! wide fields are sign-extended for equality with negative integers)
//! and `to_s` work, `to_i` works when the value fits an i128, and
//! arithmetic is reported as unsupported. Bitfield approximations:
//! nested bitfields and regular interleaved fields start at the
//! next byte boundary, a bitfield's size rounds up to whole bytes,
//! and bit slices cannot be placed.

use crate::expr::{
    parse_expr, AssignOp, AssignTarget, Env, FnBody, FnParam, FnStmt, PlacedDecl,
    Value as ExprValue, VarType,
};
use crate::inspector::Endian;
use crate::template::{Count, FieldSpec, Kind, Prim, StrEnc, Template, TemplateError, TypeDef};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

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
    /// '#define NAME body' (params None) or '#define NAME(a, b) body'.
    MacroDef(String, Option<Vec<String>>, String),
    MacroUndef(String),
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
            TokKind::MacroDef(name, _, _) => format!("#define {name}"),
            TokKind::MacroUndef(name) => format!("#undef {name}"),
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
        Some(keyword @ ("define" | "undef")) => {
            let rest = body[keyword.len()..].trim_start();
            if keyword == "undef" {
                let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                    return Err(err(line, "malformed #undef (expected #undef NAME)"));
                }
                out.push(Token { kind: TokKind::MacroUndef(name), line });
                return Ok(());
            }
            let name_len = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
            let name = &rest[..name_len];
            if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                return Err(err(line, format!("malformed #define (expected #define NAME [body], found '{rest}')")));
            }
            let after = &rest[name_len..];
            let (params, replacement) = if let Some(paren) = after.strip_prefix('(') {
                let close = paren.find(')').ok_or_else(|| err(line, "unterminated parameter list in #define"))?;
                let params: Vec<String> = paren[..close].split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
                (Some(params), paren[close + 1..].trim().to_string())
            } else {
                (None, after.trim().to_string())
            };
            out.push(Token { kind: TokKind::MacroDef(name.to_string(), params, replacement), line });
            Ok(())
        }
        Some(other) => Err(err(
            line,
            format!("unsupported preprocessor directive '#{other}' (only '#pragma endian', '#pragma bitfield_order', '#include', '#define' and '#undef' are supported)"),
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
    let mut out = expand_macros(out)?;
    out.push(Token {
        kind: TokKind::Eof,
        line,
    });
    Ok(out)
}

/// Expand object-like and function-like `#define` macros sequentially:
/// a macro only applies to uses after its definition (and until `#undef`).
fn expand_macros(out: Vec<Token>) -> Result<Vec<Token>, TemplateError> {
    let mut macros: HashMap<String, (Option<Vec<String>>, Vec<Token>)> = HashMap::new();
    let mut toks = out;
    let mut result: Vec<Token> = Vec::new();
    let mut i = 0usize;
    let mut expansions = 0usize;
    while i < toks.len() {
        let tok = toks[i].clone();
        match &tok.kind {
            TokKind::MacroDef(name, params, replacement) => {
                let mut rt = lex(replacement).map_err(|e| {
                    err(
                        tok.line,
                        format!("in replacement of '#define {name}': {}", e.message),
                    )
                })?;
                if matches!(rt.last().map(|t| &t.kind), Some(TokKind::Eof)) {
                    rt.pop();
                }
                macros.insert(name.clone(), (params.clone(), rt));
            }
            TokKind::MacroUndef(name) => {
                macros.remove(name);
            }
            TokKind::Ident(name) if macros.contains_key(name) => {
                let (params, repl) = macros.get(name).unwrap().clone();
                expansions += 1;
                if expansions > 10000 {
                    return Err(err(
                        tok.line,
                        format!("macro expansion limit exceeded at '{name}' (recursive macro?)"),
                    ));
                }
                let with_line = |ts: &[Token]| -> Vec<Token> {
                    ts.iter()
                        .map(|t| Token {
                            kind: t.kind.clone(),
                            line: tok.line,
                        })
                        .collect()
                };
                match params {
                    None => {
                        let sub = with_line(&repl);
                        toks.splice(i..i + 1, sub);
                        continue;
                    }
                    Some(param_names) => {
                        if toks.get(i + 1).is_some_and(|t| t.is_sym("(")) {
                            let mut depth = 0i32;
                            let mut close = None;
                            for j in (i + 1)..toks.len() {
                                if toks[j].is_sym("(") {
                                    depth += 1;
                                } else if toks[j].is_sym(")") {
                                    depth -= 1;
                                    if depth == 0 {
                                        close = Some(j);
                                        break;
                                    }
                                }
                            }
                            let close = close.ok_or_else(|| {
                                err(tok.line, format!("unterminated call to macro '{name}'"))
                            })?;
                            let inner = &toks[i + 2..close];
                            let mut args: Vec<Vec<Token>> = Vec::new();
                            if !inner.is_empty() || !param_names.is_empty() {
                                let mut cur: Vec<Token> = Vec::new();
                                let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
                                for t in inner {
                                    match &t.kind {
                                        TokKind::Sym(s) if s == "(" => p += 1,
                                        TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
                                        TokKind::Sym(s) if s == "[" => b += 1,
                                        TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
                                        TokKind::Sym(s) if s == "{" => br += 1,
                                        TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
                                        TokKind::Sym(s) if s == "," && p == 0 && b == 0 && br == 0 => {
                                            args.push(std::mem::take(&mut cur));
                                            continue;
                                        }
                                        _ => {}
                                    }
                                    cur.push(t.clone());
                                }
                                args.push(cur);
                            }
                            if args.len() != param_names.len() {
                                return Err(err(
                                    tok.line,
                                    format!(
                                        "macro '{name}' expects {} argument(s), got {}",
                                        param_names.len(),
                                        args.len()
                                    ),
                                ));
                            }
                            let mut sub: Vec<Token> = Vec::new();
                            for t in &repl {
                                if let Some(p) = t
                                    .ident()
                                    .and_then(|id| param_names.iter().position(|pn| pn == id))
                                {
                                    sub.push(Token {
                                        kind: TokKind::Sym("(".to_string()),
                                        line: tok.line,
                                    });
                                    sub.extend(with_line(&args[p]));
                                    sub.push(Token {
                                        kind: TokKind::Sym(")".to_string()),
                                        line: tok.line,
                                    });
                                } else {
                                    sub.push(Token {
                                        kind: t.kind.clone(),
                                        line: tok.line,
                                    });
                                }
                            }
                            toks.splice(i..=close, sub);
                            continue;
                        }
                        result.push(tok);
                    }
                }
            }
            _ => result.push(tok),
        }
        i += 1;
    }
    Ok(result)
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
    "le",
    "be",
    "true",
    "false",
    "and",
    "or",
    "not",
    "padding",
    "import",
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
    /// Fixed-count raw bytes (`type::guid`, `type::Magic<...>`): base byte
    /// count plus its translated expression source when not a literal.
    RawBytes(Count, Option<String>),
}

fn classify_type(name: &str, line: usize) -> Result<TyInfo, TemplateError> {
    match name {
        "bool" => return Ok(TyInfo::Bool),
        "char" => return Ok(TyInfo::Char(1)),
        "char16" => return Ok(TyInfo::Char(2)),
        "float" | "f32" => return Ok(TyInfo::Prim(Prim::Float(4))),
        "double" | "f64" => return Ok(TyInfo::Prim(Prim::Float(8))),
        // Built-in scoped types from the imported std/type modules.
        "type::time32_t" | "std::time::time32_t" => return Ok(TyInfo::Prim(Prim::UInt(4))),
        "type::time64_t" | "std::time::time64_t" => return Ok(TyInfo::Prim(Prim::UInt(8))),
        "type::time_t" | "type::EpochTime" | "std::time::EpochTime" => {
            return Ok(TyInfo::Prim(Prim::UInt(8)))
        }
        "std::time::FileTime" | "type::FileTime" | "type::FILETIME" | "std::time::FILETIME" => {
            return Ok(TyInfo::Prim(Prim::UInt(8)))
        }
        "type::byte" => return Ok(TyInfo::Prim(Prim::UInt(1))),
        "type::guid" | "type::Guid" | "type::GUID" => {
            return Ok(TyInfo::RawBytes(Count::Literal(16), None))
        }
        "std::core::BitfieldOrder" => return Ok(TyInfo::Prim(Prim::UInt(1))),
        _ => {}
    }
    // 'type::Size<T>' written as an alias target string: classify as T.
    if let Some(inner) = name
        .strip_prefix("type::Size<")
        .or_else(|| name.strip_prefix("std::type::Size<"))
        .and_then(|rest| rest.strip_suffix('>'))
    {
        if !inner.is_empty() {
            return classify_type(inner, line);
        }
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
        96 => 12,
        128 => 16,
        _ => return Ok(TyInfo::User(name.to_string())),
    };
    let prim = if signed {
        Prim::Int(size)
    } else {
        Prim::UInt(size)
    };
    Ok(TyInfo::Prim(prim))
}

/// Definitions contributed by the built-in `type.time` module.
///
/// The two DOS values are the documented MS-DOS packed 16-bit format
/// (0-4 day / 5-8 month / 9-15 year-1980, and 0-4 seconds/2 / 5-10 minute /
/// 11-15 hour); ImHex exposes the members as raw packed fields, so `year`
/// stays an offset from 1980 and `seconds` counts two-second units.
/// `DOSDateTime` pairs the two halves in packed order (time low, date high).
/// Both the `type::` and `std::time::` spellings are registered.
/// The packed word is read with least-significant-bit-first order (the
/// little-endian ZIP/FAT case); a `be` prefix does not flip the built-in
/// bit order yet, so big-endian DOS timestamps are a known approximation.
fn builtin_type_defs() -> (HashMap<String, TypeDef>, Vec<String>) {
    let bit = |name: &str, bits: usize| {
        field_spec(
            name.to_string(),
            format!("u16:{bits}"),
            Kind::Bits(bits, Endian::Little, false),
            None,
            None,
            1,
        )
    };
    let dostime = TypeDef {
        fields: vec![bit("seconds", 5), bit("minutes", 6), bit("hours", 5)],
        instances: Vec::new(),
        params: Vec::new(),
        is_union: false,
    };
    let dosdate = TypeDef {
        fields: vec![bit("day", 5), bit("month", 4), bit("year", 7)],
        instances: Vec::new(),
        params: Vec::new(),
        is_union: false,
    };
    let member = |name: &str, ty: &str| {
        field_spec(
            name.to_string(),
            ty.to_string(),
            Kind::User(ty.to_string()),
            None,
            None,
            1,
        )
    };
    let dosdatetime = TypeDef {
        fields: vec![
            member("time", "type::DOSTime"),
            member("date", "type::DOSDate"),
        ],
        instances: Vec::new(),
        params: Vec::new(),
        is_union: false,
    };
    let mut types = HashMap::new();
    let mut order = Vec::new();
    for prefix in ["type::", "std::time::"] {
        for (name, def) in [
            ("DOSTime", &dostime),
            ("DOSDate", &dosdate),
            ("DOSDateTime", &dosdatetime),
        ] {
            let key = format!("{prefix}{name}");
            types.insert(key.clone(), def.clone());
            order.push(key);
        }
    }
    (types, order)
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
                "96" => 12,
                "128" => 16,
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
    /// Inside a `match` arm: ends at the next arm's '(' or the closing '}'.
    MatchArm,
}

#[derive(Debug, Clone)]
struct Dim {
    count: Count,
    /// Translated expression source (for type names and char sizing).
    src: String,
    line: usize,
    /// `Type name[];`: no size written.
    unsized_dim: bool,
    /// `Type name[while (cond)]`: translated condition source.
    while_src: Option<String>,
}

/// A parsed `fn name(params) { body }` definition: the body is kept as
/// tokens and inlined at call sites by the expression translator.
#[derive(Debug, Clone)]
struct FnDef {
    params: Vec<FnParamDef>,
    body: Vec<Token>,
}

/// One 'fn' parameter as written: name, joined type-name tokens ('' or
/// 'auto' when untyped) and the 'ref' marker.
#[derive(Debug, Clone)]
struct FnParamDef {
    name: String,
    ty_name: String,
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
    /// Unique names for branch-condition snapshot variables.
    cond_counter: usize,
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
    /// User `fn` definitions by plain and namespace-qualified name.
    fns: HashMap<String, FnDef>,
    /// Active parameter/local substitution while translating a `fn` body.
    fn_subst: std::cell::RefCell<Option<HashMap<String, String>>>,
    /// Nested `fn` inlining depth (recursion guard).
    fn_depth: std::cell::Cell<usize>,
    /// Enclosing `namespace a::b { ... }` segments, outermost first.
    ns_stack: Vec<String>,
    /// Set while consuming an attribute that contains `no_unique_address`.
    attr_no_unique: bool,
    /// `transform("fn")` name seen in the attribute currently being
    /// consumed (see `skip_attributes`); captured onto type definitions.
    attr_transform: Option<String>,
    /// Type name (qualified) -> transform function name, from
    /// `[[transform("fn")]]` on a struct/union/bitfield definition.
    /// Used only to resolve such a type as an enum underlying type.
    transforms: HashMap<String, String>,
    /// Per-statement-list `if (c) break;` guards: fields after the break
    /// in the same list carry `not (c)` as an extra condition.
    break_guards: Vec<Vec<String>>,
    /// Names assigned anywhere in the source (pre-scanned): a top-level
    /// declaration of such a name without placement is a global variable,
    /// not a decoded field (the wav 'paddedChunkSize' pattern).
    assigned_names: HashSet<String>,
    /// True only while parsing the root statement list (see
    /// parse_statements).
    in_top_level: bool,
    /// Runtime-compiled fn bodies for side-effectful fns, keyed by the
    /// call-site name, plus the set currently being compiled (recursion).
    compiled_fns: std::cell::RefCell<HashMap<String, Rc<FnBody>>>,
    compiling_fns: std::cell::RefCell<HashSet<String>>,
}

impl Parser {
    fn new(toks: Vec<Token>) -> Self {
        let (builtin_types, builtin_order) = builtin_type_defs();
        Self {
            toks,
            pos: 0,
            endian: Endian::Little,
            bitfield_order: Endian::Little,
            template_endian: None,
            types: builtin_types,
            type_order: builtin_order,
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
            fns: HashMap::new(),
            fn_subst: std::cell::RefCell::new(None),
            fn_depth: std::cell::Cell::new(0),
            ns_stack: Vec::new(),
            attr_no_unique: false,
            attr_transform: None,
            transforms: HashMap::new(),
            break_guards: Vec::new(),
            assigned_names: HashSet::new(),
            cond_counter: 0,
            in_top_level: false,
            compiled_fns: std::cell::RefCell::new(HashMap::new()),
            compiling_fns: std::cell::RefCell::new(HashSet::new()),
        }
    }

    fn prescan(&mut self) -> Result<(), TemplateError> {
        self.prescan_fn_defs();
        // Assignment targets at statement starts (after ';' / '{' / '}'),
        // for recognizing top-level global variables.
        for i in 0..self.toks.len() {
            let Some(name) = self.toks[i].ident() else {
                continue;
            };
            let at_stmt_start = i == 0
                || self.toks[i - 1].is_sym(";")
                || self.toks[i - 1].is_sym("{")
                || self.toks[i - 1].is_sym("}");
            if at_stmt_start {
                if let Some(TokKind::Sym(op)) = self.toks.get(i + 1).map(|t| &t.kind) {
                    if assign_op_of(op).is_some() {
                        self.assigned_names.insert(name.to_string());
                    }
                }
            }
        }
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
                        // Target may be qualified ('std::time::EpochTime')
                        // and/or generic, and may carry attributes.
                        if let Some(first) = name_at(j) {
                            let mut target = first;
                            let mut k = j + 1;
                            while self.toks.get(k).is_some_and(|t| t.is_sym("::"))
                                && name_at(k + 1).is_some()
                            {
                                target.push_str("::");
                                target.push_str(&name_at(k + 1).unwrap());
                                k += 2;
                            }
                            if self.toks.get(k).is_some_and(|t| t.is_sym("<")) {
                                let mut depth = 0i32;
                                let mut m = k;
                                target.push('<');
                                while m < self.toks.len() {
                                    let t = &self.toks[m];
                                    if t.is_sym("<") {
                                        depth += 1;
                                        if m > k { target.push_str(&t.text()); }
                                    } else if t.is_sym(">") {
                                        depth -= 1;
                                        if depth == 0 { break; }
                                        target.push_str(&t.text());
                                    } else if t.is_sym(">>") {
                                        depth -= 2;
                                        if depth <= 0 { break; }
                                        target.push_str(&t.text());
                                    } else {
                                        if m > k { target.push(' '); }
                                        target.push_str(&t.text());
                                    }
                                    m += 1;
                                }
                                target.push('>');
                                k = m + 1;
                            }
                            if self.toks.get(k).is_some_and(|t| t.is_sym(";") || t.is_sym("[")) {
                                self.register_alias(name, Some(target), endian, line)?;
                                i = k + 1;
                                continue;
                            }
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
    /// Register every 'fn' definition up front (token scan, tracking
    /// namespace nesting), so calls may precede their definition - ImHex
    /// collects definitions before evaluating (zip calls
    /// get_file_data_size before its definition). Definitions are stored
    /// exactly as parse_fn_def parses them later (first wins).
    fn prescan_fn_defs(&mut self) {
        fn skip_attrs(toks: &[Token], mut j: usize) -> usize {
            while toks.get(j).is_some_and(|t| t.is_sym("[")) {
                let mut depth = 0i32;
                while j < toks.len() {
                    if toks[j].is_sym("[") {
                        depth += 1;
                    } else if toks[j].is_sym("]") {
                        depth -= 1;
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    j += 1;
                }
            }
            j
        }
        let mut ns_stack: Vec<String> = Vec::new();
        let mut ns_depths: Vec<usize> = Vec::new();
        let mut depth: i64 = 0;
        let mut i = 0usize;
        while i < self.toks.len() {
            let tok = self.toks[i].clone();
            if tok.ident() == Some("namespace") {
                let mut segs: Vec<String> = Vec::new();
                let mut j = i + 1;
                while let Some(seg) = self.toks.get(j).and_then(|t| t.ident()) {
                    segs.push(seg.to_string());
                    j += 1;
                    if self.toks.get(j).is_some_and(|t| t.is_sym("::")) {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if !segs.is_empty() && self.toks.get(j).is_some_and(|t| t.is_sym("{")) {
                    depth += 1;
                    ns_stack.push(segs.join("::"));
                    ns_depths.push(depth as usize);
                    i = j + 1;
                    continue;
                }
                i += 1;
                continue;
            }
            if tok.is_sym("{") {
                depth += 1;
                i += 1;
                continue;
            }
            if tok.is_sym("}") {
                depth -= 1;
                while ns_depths.last().is_some_and(|&d| d as i64 == depth + 1) {
                    ns_depths.pop();
                    ns_stack.pop();
                }
                i += 1;
                continue;
            }
            let is_fn = tok.ident() == Some("fn")
                || (tok.ident() == Some("auto")
                    && self.toks.get(i + 1).and_then(|t| t.ident()).is_some()
                    && matches!(
                        self.toks.get(i + 2).map(|t| &t.kind),
                        Some(TokKind::Sym(s)) if s == "(" || s == "->"
                    ));
            if !is_fn {
                i += 1;
                continue;
            }
            // 'fn'/'auto' Name [-> Type] ( params ) { body }
            let mut j = skip_attrs(&self.toks, i + 1);
            let Some(name) = self.toks.get(j).and_then(|t| t.ident()).map(|s| s.to_string()) else {
                i += 1;
                continue;
            };
            j += 1;
            let mut open = None;
            let mut k = j;
            while k < self.toks.len() && k < j + 64 {
                if self.toks[k].is_sym("(") {
                    open = Some(k);
                    break;
                }
                if self.toks[k].is_sym("{") || self.toks[k].is_sym(";") {
                    break;
                }
                k += 1;
            }
            let Some(open) = open else {
                i += 1;
                continue;
            };
            let mut pdepth = 0i32;
            let mut close = None;
            for m in open..self.toks.len() {
                if self.toks[m].is_sym("(") {
                    pdepth += 1;
                } else if self.toks[m].is_sym(")") {
                    pdepth -= 1;
                    if pdepth == 0 {
                        close = Some(m);
                        break;
                    }
                }
            }
            let Some(close) = close else {
                i += 1;
                continue;
            };
            // Parameters, split exactly as parse_fn_def splits them.
            let mut params: Vec<FnParamDef> = Vec::new();
            {
                let inner = &self.toks[open + 1..close];
                let mut seg: Vec<Token> = Vec::new();
                let mut angle = 0i32;
                let mut segs: Vec<Vec<Token>> = Vec::new();
                for t in inner {
                    if angle == 0 && t.is_sym(",") {
                        segs.push(std::mem::take(&mut seg));
                        continue;
                    }
                    if t.is_sym("<") {
                        angle += 1;
                    } else if t.is_sym(">") {
                        angle -= 1;
                    } else if t.is_sym(">>") {
                        angle -= 2;
                    }
                    seg.push(t.clone());
                }
                if !inner.is_empty() {
                    segs.push(seg);
                }
                for seg in &segs {
                    match seg.iter().rposition(|t| t.ident().is_some()) {
                        Some(name_idx) => {
                            let pname = seg[name_idx].ident().unwrap().to_string();
                            let mut ty_name = String::new();
                            for t in &seg[..name_idx] {
                                if t.ident() == Some("ref") {
                                    continue;
                                }
                                ty_name.push_str(&t.text());
                            }
                            params.push(FnParamDef { name: pname, ty_name });
                        }
                        None => params.push(FnParamDef {
                            name: String::new(),
                            ty_name: String::new(),
                        }),
                    }
                }
            }
            let mut body_open = skip_attrs(&self.toks, close + 1);
            if !self.toks.get(body_open).is_some_and(|t| t.is_sym("{")) {
                i = close + 1;
                continue;
            }
            body_open += 1;
            let mut bdepth = 1i32;
            let mut m = body_open;
            let mut body_end = None;
            while m < self.toks.len() {
                if self.toks[m].is_sym("{") {
                    bdepth += 1;
                } else if self.toks[m].is_sym("}") {
                    bdepth -= 1;
                    if bdepth == 0 {
                        body_end = Some(m);
                        break;
                    }
                }
                m += 1;
            }
            let Some(body_end) = body_end else {
                i += 1;
                continue;
            };
            let def = FnDef {
                params,
                body: self.toks[body_open..body_end].to_vec(),
            };
            let qualified = if ns_stack.is_empty() {
                name.clone()
            } else {
                format!("{}::{name}", ns_stack.join("::"))
            };
            self.fns.entry(qualified.clone()).or_insert_with(|| def.clone());
            if qualified != name {
                self.fns.entry(name).or_insert(def);
            }
            i = body_end + 1;
        }
    }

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

    /// `name` qualified by the enclosing namespaces, if any.
    fn qualified_name(&self, name: &str) -> String {
        if self.ns_stack.is_empty() {
            name.to_string()
        } else {
            format!("{}::{name}", self.ns_stack.join("::"))
        }
    }

    /// Registered type key for `name`: exact, or the unique
    /// namespace-qualified key ending in `::name`.
    fn find_type_key(&self, name: &str) -> Option<String> {
        if self.types.contains_key(name) {
            return Some(name.to_string());
        }
        let suffix = format!("::{name}");
        self.types.keys().find(|k| k.ends_with(&suffix)).cloned()
    }

    fn find_enum_key(&self, name: &str) -> Option<String> {
        if self.enums.contains_key(name) {
            return Some(name.to_string());
        }
        let suffix = format!("::{name}");
        self.enums.keys().find(|k| k.ends_with(&suffix)).cloned()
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

    /// Consume one `[[...]]` attribute (balanced brackets) if present.
    /// Attributes carry presentation/metadata only in this engine.
    fn skip_attributes(&mut self) -> Result<bool, TemplateError> {
        if !(self.at_sym("[") && self.peek_at(1).is_sym("[")) {
            return Ok(false);
        }
        let line = self.bump().line;
        self.bump(); // second '['
        let mut depth = 2i32;
        // 'transform("fn")' capture: after the keyword, expect '(' then
        // the function-name string.
        let mut want_transform_paren = false;
        let mut want_transform_name = false;
        while depth > 0 {
            let tok = self.bump();
            if matches!(tok.kind, TokKind::Eof) {
                return Err(err(line, "unterminated attribute '[[...]]'"));
            }
            if tok.is_sym("[") {
                depth += 1;
            } else if tok.is_sym("]") {
                depth -= 1;
            }
            if tok.ident() == Some("no_unique_address") {
                self.attr_no_unique = true;
            }
            if want_transform_name {
                if let TokKind::Str(s) = &tok.kind {
                    self.attr_transform = Some(s.clone());
                }
                want_transform_name = false;
            } else if want_transform_paren {
                want_transform_name = tok.is_sym("(");
                want_transform_paren = false;
            } else if tok.ident() == Some("transform") {
                want_transform_paren = true;
            }
        }
        Ok(true)
    }

    fn skip_all_attributes(&mut self) -> Result<(), TemplateError> {
        while self.skip_attributes()? {}
        Ok(())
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
                // Built-in ImHex modules are provided by the front-end
                // subset itself; other system includes are resolved
                // relative to the including file when present.
                if path.starts_with("std/") || path.starts_with("type/") {
                    continue;
                }
                let exists = self
                    .include_base_dir()
                    .is_some_and(|b| b.join(&path).exists());
                if !exists {
                    return Err(err(
                        line,
                        format!("#include <{path}> system includes are not supported in this hexpat subset yet (deferred, except the built-in <std/...> and <type/...> modules); use a quoted relative #include resolved by parse_hexpat_from_file"),
                    ));
                }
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

    /// Static byte size of a type name (built-in, enum, alias or struct
    /// with only fixed-size fields), for `sizeof(TypeName)`.
    fn static_type_size(&self, name: &str) -> Option<i128> {
        let mut visited: Vec<String> = Vec::new();
        self.static_size_inner(name, &mut visited)
    }

    fn static_size_inner(&self, name: &str, visited: &mut Vec<String>) -> Option<i128> {
        let ultimate = self.alias_ultimate(name).unwrap_or_else(|| name.to_string());
        if let Some(size) = builtin_type_size(&ultimate) {
            return Some(size);
        }
        let enum_prim = |prim: &Prim| match prim {
            Prim::UInt(n) | Prim::Int(n) | Prim::Float(n) => *n as i128,
            Prim::Bool => 1,
        };
        if let Some(def) = self.enums.get(&ultimate) {
            return Some(enum_prim(&def.prim));
        }
        if ultimate.contains("::") {
            if let Some(def) = self.enums.get(&ultimate) {
                return Some(enum_prim(&def.prim));
            }
        }
        let suffix = format!("::{ultimate}");
        if let Some((_, def)) = self.enums.iter().find(|(k, _)| k.ends_with(&suffix)) {
            return Some(enum_prim(&def.prim));
        }
        let def = self.types.get(&ultimate).or_else(|| {
            self.types
                .iter()
                .find(|(k, _)| k.ends_with(&suffix))
                .map(|(_, v)| v)
        })?;
        if visited.contains(&ultimate) {
            return None;
        }
        visited.push(ultimate.clone());
        let field_size =
            |parser: &Self, f: &FieldSpec, visited: &mut Vec<String>| -> Option<i128> {
                let elem: i128 = match &f.kind {
                    Kind::Prim(p, _) => match p {
                        Prim::UInt(n) | Prim::Int(n) | Prim::Float(n) => *n as i128,
                        Prim::Bool => 1,
                    },
                    Kind::Bytes {
                        count: Some(Count::Literal(n)),
                        ..
                    } => *n as i128,
                    Kind::Str {
                        size: Some(Count::Literal(n)),
                        ..
                    } => *n as i128,
                    Kind::User(u) => parser.static_size_inner(u, visited)?,
                    Kind::Bits(bits, _, _) => return Some(((*bits as i128) + 7) / 8),
                    _ => return None,
                };
                if f.condition.is_some()
                    || f.repeat_eos
                    || f.repeat_while.is_some()
                    || f.repeat_until.is_some()
                    || f.repeat_count.is_some()
                {
                    return None;
                }
                let cnt: i128 = match &f.count {
                    None => 1,
                    Some(Count::Literal(n)) => *n as i128,
                    Some(_) => return None,
                };
                Some(elem * cnt)
            };
        if def.is_union {
            let mut best: Option<i128> = None;
            for f in &def.fields {
                let s = field_size(self, f, visited)?;
                best = Some(best.map_or(s, |b: i128| b.max(s)));
            }
            return best;
        }
        let mut total: i128 = 0;
        let mut bit_run: i128 = 0;
        for f in &def.fields {
            if let Kind::Bits(bits, _, _) = &f.kind {
                bit_run += *bits as i128;
                continue;
            }
            if bit_run > 0 {
                total += (bit_run + 7) / 8;
                bit_run = 0;
            }
            total += field_size(self, f, visited)?;
        }
        if bit_run > 0 {
            total += (bit_run + 7) / 8;
        }
        Some(total)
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
            let def = parser.enums.get(&ultimate).or_else(|| {
                parser
                    .find_enum_key(&ultimate)
                    .and_then(|k| parser.enums.get(&k))
            })?;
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
                    // `fn` parameter/local substitution while inlining.
                    if let Some(map) = self.fn_subst.borrow().as_ref() {
                        if let Some(value) = map.get(name.as_str()).cloned() {
                            out.push_str(&value);
                            out.push(' ');
                            i += 1;
                            continue;
                        }
                    }
                    if name == "addressof" && sym_at(i + 1, "(") {
                        out.push_str("_offsetof ");
                        i += 1;
                        continue;
                    }
                    // 'str(expr)' cast (ImHex C-like cast syntax): the
                    // evaluator turns an integer into its little-endian
                    // character bytes and passes strings/bytes through.
                    if name == "str" && sym_at(i + 1, "(") {
                        out.push_str("_to_str ");
                        i += 1;
                        continue;
                    }
                    // `builtin::std::...` is the same std subset.
                    if name == "builtin" && sym_at(i + 1, "::") && ident_at(i + 2) == Some("std") {
                        let rest = self.tokens_to_src(&toks[i + 2..], local_enum)?;
                        out.push_str(&rest);
                        out.push(' ');
                        i = toks.len();
                        continue;
                    }
                    // User `fn` call (plain or namespace-qualified): inline.
                    {
                        let mut segs: Vec<String> = vec![name.clone()];
                        let mut j = i;
                        while toks.get(j + 1).is_some_and(|t| t.is_sym("::"))
                            && toks.get(j + 2).and_then(|t| t.ident()).is_some()
                        {
                            segs.push(toks[j + 2].ident().unwrap().to_string());
                            j += 2;
                        }
                        if toks.get(j + 1).is_some_and(|t| t.is_sym("(")) {
                            let qualified = segs.join("::");
                            if let Some(def) = self.fns.get(&qualified).cloned() {
                                let open = j + 1;
                                let close = find_close_paren(toks, open).ok_or_else(|| {
                                    err(tok.line, format!("unterminated call to function '{qualified}'"))
                                })?;
                                let inner = &toks[open + 1..close];
                                let mut arg_sets: Vec<Vec<Token>> = Vec::new();
                                if !inner.is_empty() {
                                    let mut cur: Vec<Token> = Vec::new();
                                    let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
                                    for t in inner {
                                        match &t.kind {
                                            TokKind::Sym(s) if s == "(" => p += 1,
                                            TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
                                            TokKind::Sym(s) if s == "[" => b += 1,
                                            TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
                                            TokKind::Sym(s) if s == "{" => br += 1,
                                            TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
                                            TokKind::Sym(s) if s == "," && p == 0 && b == 0 && br == 0 => {
                                                arg_sets.push(std::mem::take(&mut cur));
                                                continue;
                                            }
                                            _ => {}
                                        }
                                        cur.push(t.clone());
                                    }
                                    arg_sets.push(cur);
                                }
                                let mut arg_srcs: Vec<String> = Vec::with_capacity(arg_sets.len());
                                for a in &arg_sets {
                                    arg_srcs.push(self.tokens_to_src(a, local_enum)?);
                                }
                                if self.fn_is_side_effectful(&qualified, &def) {
                                    self.compile_fn_body(&qualified, &def, tok.line)?;
                                    if arg_srcs.is_empty() {
                                        out.push_str(&format!("_call_fn(\"{qualified}\") "));
                                    } else {
                                        out.push_str(&format!(
                                            "_call_fn(\"{qualified}\", {}) ",
                                            arg_srcs.join(", ")
                                        ));
                                    }
                                    i = close + 1;
                                    continue;
                                }                                let expanded = self.expand_fn_call(&qualified, &def, &arg_srcs, tok.line)?;
                                out.push_str(&expanded);
                                out.push(' ');
                                i = close + 1;
                                continue;
                            }
                        }
                    }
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
                                                if sym_at(i + 7, ")") {
                                                    if let Some(size) = self.static_type_size(arg) {
                                                        out.push_str(&format!("{size} "));
                                                        i += 8;
                                                        continue;
                                                    }
                                                    if self.types.contains_key(arg)
                                                        || self.enums.contains_key(arg)
                                                        || self.alias_ultimate(arg).is_some_and(|u| {
                                                            self.types.contains_key(&u)
                                                                || self.enums.contains_key(&u)
                                                        })
                                                    {
                                                        return Err(err(
                                                            tok.line,
                                                            format!("std::mem::size_of({arg}) needs a fixed-size type; '{arg}' has variable-size fields"),
                                                        ));
                                                    }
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
                                    (Some("mem"), "eof")
                                        if sym_at(i + 5, "(") && sym_at(i + 6, ")") =>
                                    {
                                        out.push_str("_io.eof ");
                                        i += 7;
                                        continue;
                                    }
                                    (Some("mem"), "find_sequence" | "find_sequence_in_range" | "find_string" | "find_string_in_range")
                                        if sym_at(i + 5, "(") =>
                                    {
                                        let close = find_close_paren(toks, i + 5).ok_or_else(|| {
                                            err(tok.line, format!("unterminated call to std::mem::{last}"))
                                        })?;
                                        let inner = self.tokens_to_src(&toks[i + 6..close], local_enum)?;
                                        out.push_str(&format!("_{last}({inner}) "));
                                        i = close + 1;
                                        continue;
                                    }
                                    (Some("core"), "array_index")
                                        if sym_at(i + 5, "(") && sym_at(i + 6, ")") =>
                                    {
                                        // Index of the current array element
                                        // (the Kaitai-style _index binding
                                        // repeat decoding installs).
                                        out.push_str("_index ");
                                        i += 7;
                                        continue;
                                    }
                                    (Some("core"), "member_count")
                                        if sym_at(i + 5, "(") =>
                                    {
                                        let close = find_close_paren(toks, i + 5).ok_or_else(|| {
                                            err(tok.line, "unterminated call to std::core::member_count")
                                        })?;
                                        let inner = self.tokens_to_src(&toks[i + 6..close], local_enum)?;
                                        out.push_str(&format!("_member_count({inner}) "));
                                        i = close + 1;
                                        continue;
                                    }
                                    (Some("mem"), "read_unsigned" | "read_signed" | "read_string")
                                        if sym_at(i + 5, "(") =>
                                    {
                                        let close = find_close_paren(toks, i + 5).ok_or_else(|| {
                                            err(tok.line, format!("unterminated call to std::mem::{last}"))
                                        })?;
                                        let inner = self.tokens_to_src(&toks[i + 6..close], local_enum)?;
                                        let fname = match last.as_str() {
                                            "read_signed" => "_read_signed",
                                            "read_string" => "_read_string",
                                            _ => "_read_unsigned",
                                        };
                                        out.push_str(&format!("{fname}({inner}) "));
                                        i = close + 1;
                                        continue;
                                    }
                                    (Some("math"), "pow" | "min" | "max" | "abs")
                                        if sym_at(i + 5, "(") =>
                                    {
                                        let close = find_close_paren(toks, i + 5).ok_or_else(|| {
                                            err(tok.line, format!("unterminated call to std::math::{last}"))
                                        })?;
                                        let inner = self.tokens_to_src(&toks[i + 6..close], local_enum)?;
                                        let fname = match last.as_str() {
                                            "pow" => "_pow",
                                            "min" => "_min",
                                            "max" => "_max",
                                            _ => "_abs",
                                        };
                                        out.push_str(&format!("{fname}({inner}) "));
                                        i = close + 1;
                                        continue;
                                    }
                                    (
                                        Some("string"),
                                        "length" | "substr" | "starts_with" | "ends_with"
                                        | "contains",
                                    ) if sym_at(i + 5, "(") => {
                                        let close = find_close_paren(toks, i + 5).ok_or_else(|| {
                                            err(tok.line, format!("unterminated call to std::string::{last}"))
                                        })?;
                                        let inner = self.tokens_to_src(&toks[i + 6..close], local_enum)?;
                                        let fname = match last.as_str() {
                                            "length" => "_strlen",
                                            "substr" => "_substr",
                                            "starts_with" => "_starts_with",
                                            "ends_with" => "_ends_with",
                                            _ => "_contains",
                                        };
                                        out.push_str(&format!("{fname}({inner}) "));
                                        i = close + 1;
                                        continue;
                                    }
                                    (Some("string"), "to_string")
                                        if sym_at(i + 5, "(") =>
                                    {
                                        let close = find_close_paren(toks, i + 5).ok_or_else(|| {
                                            err(tok.line, "unterminated call to std::string::to_string")
                                        })?;
                                        let inner = self.tokens_to_src(&toks[i + 6..close], local_enum)?;
                                        out.push_str(&format!("({inner}).to_s "));
                                        i = close + 1;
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
                            if sym_at(i + 3, ")") {
                                if let Some(size) = self.static_type_size(arg) {
                                    out.push_str(&format!("{size} "));
                                    i += 4;
                                    continue;
                                }
                                if self.types.contains_key(arg)
                                    || self.enums.contains_key(arg)
                                    || self.alias_ultimate(arg).is_some_and(|u| {
                                        self.types.contains_key(&u) || self.enums.contains_key(&u)
                                    })
                                {
                                    return Err(err(
                                        tok.line,
                                        format!("sizeof({arg}) needs a fixed-size type; '{arg}' has variable-size fields"),
                                    ));
                                }
                            }
                        }
                        // sizeof(ns::Type) for namespace-qualified types
                        // such as 'type::DOSTime'.
                        {
                            let mut j = i + 2;
                            if let Some(first) = ident_at(j) {
                                let mut qualified = first.to_string();
                                while sym_at(j + 1, "::") && ident_at(j + 2).is_some() {
                                    qualified.push_str("::");
                                    qualified.push_str(ident_at(j + 2).unwrap_or(""));
                                    j += 2;
                                }
                                if j > i + 2 && sym_at(j + 1, ")") {
                                    if let Some(size) = self.static_type_size(&qualified) {
                                        out.push_str(&format!("{size} "));
                                        i = j + 2;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    // Scoped name: [ns::]Enum::Member (any segment count).
                    {
                        let mut segs: Vec<String> = vec![name.clone()];
                        let mut j = i;
                        while toks.get(j + 1).is_some_and(|t| t.is_sym("::"))
                            && toks.get(j + 2).and_then(|t| t.ident()).is_some()
                        {
                            segs.push(toks[j + 2].ident().unwrap().to_string());
                            j += 2;
                        }
                        if segs.len() >= 2 {
                            let mut resolved: Option<i128> = None;
                            let mut first_unknown: Option<String> = None;
                            for k in (1..segs.len()).rev() {
                                let enum_name = segs[..k].join("::");
                                let member = &segs[k];
                                if let Some(v) = lookup_member(self, &enum_name, member, local_enum) {
                                    resolved = Some(v);
                                    break;
                                }
                                if first_unknown.is_none()
                                    && (self.find_enum_key(&enum_name).is_some()
                                        || self.enum_names.contains(&enum_name)
                                        || local_enum.is_some_and(|(n, _)| n == enum_name))
                                {
                                    first_unknown = Some(format!("{enum_name}::{member}"));
                                }
                            }
                            match resolved {
                                Some(v) => {
                                    out.push_str(&v.to_string());
                                    out.push(' ');
                                    i = j + 1;
                                    continue;
                                }
                                None => {
                                    if let Some(u) = first_unknown {
                                        return Err(err(
                                            tok.line,
                                            format!("unknown enum member '{u}'"),
                                        ));
                                    }
                                    return Err(err(
                                        tok.line,
                                        format!(
                                            "scoped name '{}' is not supported (only Enum::Member, std::mem::size_of(...), std::mem::size(), std::endian::little|big, std::mem::Endian::*, std::mem::find_sequence/find_string(_in_range), std::core::member_count and the std::mem/read/math subset are supported)",
                                            segs.join("::")
                                        ),
                                    ));
                                }
                            }
                        }
                    }
                    match name.as_str() {
                        "true" => out.push_str("1 "),
                        "false" => out.push_str("0 "),
                        "sizeof" | "size_of" if toks.get(i + 1).is_some_and(|t| t.is_sym("(")) => {
                            out.push_str("_sizeof ")
                        }
                        "parent" => {
                            // Bare `parent` also denotes the enclosing
                            // scope (member chains become _parent.…).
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
                            // `$[expr]` reads one byte at $ + expr.
                            let mut depth = 0i32;
                            let mut close = None;
                            for idx in (i + 1)..toks.len() {
                                if toks[idx].is_sym("[") {
                                    depth += 1;
                                } else if toks[idx].is_sym("]") {
                                    depth -= 1;
                                    if depth == 0 {
                                        close = Some(idx);
                                        break;
                                    }
                                }
                            }
                            let close = close.ok_or_else(|| {
                                err(tok.line, "unterminated '$[...]' byte read")
                            })?;
                            let inner = self.tokens_to_src(&toks[i + 2..close], local_enum)?;
                            // '$[addr]' reads the byte at that absolute address
                            // (docs: '$[0]' is the byte at address 0x00).
                            out.push_str(&format!("_read_unsigned(({inner}), 1) "));
                            i = close + 1;
                            continue;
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
                TokKind::MacroDef(_, _, _) | TokKind::MacroUndef(_) => {
                    return Err(err(tok.line, "unexpected macro directive inside an expression"))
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
                self.skip_attributes()?;
                continue;
            }
            if !self.at_sym("[") {
                break;
            }
            let bracket_line = self.bump().line;
            let toks = self.collect_until(&["]"])?;
            if toks.is_empty() {
                self.expect_sym("]", "to close the array size")?;
                dims.push(Dim {
                    count: Count::Literal(0),
                    src: String::new(),
                    line: bracket_line,
                    unsized_dim: true,
                    while_src: None,
                });
                continue;
            }
            self.expect_sym("]", "to close the array size")?;
            dims.push(self.make_dim(toks, bracket_line)?);
        }
        Ok(dims)
    }

    fn make_dim(&self, toks: Vec<Token>, line: usize) -> Result<Dim, TemplateError> {
        // `while (cond)` dimension: repeat the element while cond holds.
        if toks.first().is_some_and(|t| t.ident() == Some("while"))
            && toks.get(1).is_some_and(|t| t.is_sym("("))
        {
            let mut depth = 0i32;
            let mut close = None;
            for (idx, t) in toks.iter().enumerate().skip(1) {
                if t.is_sym("(") { depth += 1; }
                else if t.is_sym(")") {
                    depth -= 1;
                    if depth == 0 { close = Some(idx); break; }
                }
            }
            if close == Some(toks.len() - 1) {
                let close = close.unwrap();
                let cond_toks = &toks[2..close];
                if cond_toks.is_empty() {
                    return Err(err(line, "empty 'while' condition in array size"));
                }
                let cond_src = self.tokens_to_src(cond_toks, None)?;
                let raw: Vec<String> = cond_toks.iter().map(|t| t.text()).collect();
                return Ok(Dim {
                    count: Count::Literal(0),
                    src: format!("while({})", raw.join(" ")),
                    line,
                    unsized_dim: false,
                    while_src: Some(cond_src),
                });
            }
            return Err(err(
                line,
                "'while(...)' in an array size must be the whole dimension",
            ));
        }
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
                        unsized_dim: false,
                        while_src: None,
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
            unsized_dim: false,
            while_src: None,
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
        if dims.len() == 1 && (dims[0].unsized_dim || dims[0].while_src.is_some()) {
            return Ok((None, format!("[{}]", dims[0].src), None));
        }
        if dims.iter().any(|d| d.unsized_dim || d.while_src.is_some()) {
            return Err(err(
                dims[0].line,
                "an unsized ('[]') or 'while(...)' dimension must be the only dimension",
            ));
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
        self.break_guards.push(Vec::new());
        let was_top = self.in_top_level;
        self.in_top_level = matches!(end, BlockEnd::Eof);
        let result = self.parse_statements_body(out, cond_stack, end);
        self.in_top_level = was_top;
        self.break_guards.pop();
        result
    }

    fn parse_statements_body(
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
                BlockEnd::MatchArm if self.at_sym("(") || self.at_sym("}") => break,
                BlockEnd::MatchArm if self.at_eof() => {
                    return Err(err(
                        self.peek().line,
                        "expected '}' to close the 'match', found end of input",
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
        self.skip_all_attributes()?;
        let tok = self.peek().clone();
        if tok.ident() == Some("if") {
            if let Some(guard) = self.try_break_if(cond_stack)? {
                self.push_break_guard(guard);
                return Ok(());
            }
        }
        let mut extended_stack: Vec<String> = cond_stack.to_vec();
        if let Some(top) = self.break_guards.last() {
            extended_stack.extend(top.iter().cloned());
        }
        let owned_stack = extended_stack;
        let cond_stack: &[String] = &owned_stack;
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
                "namespace" => self.parse_namespace_stmt(out, cond_stack)?,
                "using" => self.parse_using_stmt()?,
                "import" => self.parse_import_stmt()?,
                "fn" => self.parse_fn_def()?,
                "auto" => {
                    if self.peek_at(1).ident().is_some() && self.peek_at(2).is_sym("=") {
                        self.parse_auto_decl(out, cond_stack)?
                    } else {
                        self.parse_fn_def()?
                    }
                }
                "match" => self.parse_match(out, cond_stack)?,
                "try" => self.parse_try_catch(out, cond_stack)?,
                "for" => self.parse_top_for_in(out, cond_stack)?,
                "while" | "do" => self.parse_pattern_loop_stmt(out, cond_stack)?,
                "break" => {
                    self.bump();
                    self.expect_sym(";", "after 'break'")?;
                    self.push_break_guard("0".to_string());
                }
                "return" | "continue" => {
                    return Err(err(tok.line, format!("'{name}' statements are not supported in this hexpat subset yet (deferred)")))
                }
                "const" | "static" | "let" | "typedef" | "template" => {
                    return Err(err(tok.line, format!("'{name}' declarations are not supported in this hexpat subset yet (deferred)")))
                }
                _ => {
                    if self.looks_like_assignment() {
                        // 'name op= expr;', 'a.b op= expr;' or
                        // 'arr[i] op= expr;': mutable pattern variable /
                        // struct member / array element assignment;
                        // unknown targets fail at evaluation with a
                        // line-numbered error.
                        self.parse_assignment_stmt(out, cond_stack)?;
                    } else if self.looks_like_call_statement() {
                        // 'std::error("...");' and friends are parsed and
                        // ignored; a call to a side-effectful user fn is
                        // emitted as a runtime call action.
                        self.parse_call_statement(out, cond_stack)?;
                    } else {
                        let fields = self.parse_field_decl(cond_stack, seen)?;
                        out.extend(fields);
                    }
                }
            },
            TokKind::Sym(s) if s == ";" => {
                self.bump();
            }
            TokKind::Sym(s) if s == "*" => {
                return Err(err(tok.line, "pointers ('*') are not supported in this hexpat subset yet (deferred)"))
            }
            TokKind::Sym(s) if s == "$" => {
                self.parse_seek_stmt(out, cond_stack)?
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

    /// `for (x in iterable) { fields }` in a pattern body: the iterable is
    /// evaluated at decode time and the body fields are decoded once per
    /// element with `x` bound in a fresh scope.
    fn parse_top_for_in(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.bump().line; // 'for'
        self.expect_sym("(", "after 'for'")?;
        let open = self.pos - 1;
        let close = find_close_paren(&self.toks, open).ok_or_else(|| {
            err(line, "unterminated 'for' header")
        })?;
        let header = self.toks[open + 1..close].to_vec();
        self.pos = close + 1;
        let Some((var, iterable)) = self.split_for_in(&header, line, "pattern")? else {
            return self.finish_pattern_for(out, cond_stack, &header, line);
        };
        self.expect_sym("{", "to open the range-for body")?;
        let mut body = Vec::new();
        self.parse_statements(&mut body, cond_stack, BlockEnd::Brace)?;
        self.expect_sym("}", "after the range-for body")?;
        let condition = self.build_condition(cond_stack, line)?;
        let spec = field_spec(
            format!("for_{var}"),
            "for".to_string(),
            Kind::ForIn {
                var,
                iterable,
                body,
            },
            None,
            condition,
            line,
        );
        out.push(spec);
        Ok(())
    }

    /// Finish a C-style pattern `for (init; cond; step)` (or the ImHex
    /// comma form `(init, cond, step)`) whose header tokens were already
    /// collected by parse_top_for_in.
    fn finish_pattern_for(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        header: &[Token],
        line: usize,
    ) -> Result<(), TemplateError> {
        let semi_parts = split_top_level(header, &[";"]);
        let (init_toks, cond_toks, step_segs): (Vec<Token>, Vec<Token>, Vec<Vec<Token>>) =
            if semi_parts.len() > 1 {
                let mut parts = semi_parts;
                if parts.len() == 4 && parts[3].is_empty() {
                    parts.pop();
                }
                if parts.len() != 3 {
                    return Err(err(
                        line,
                        "'for' loop needs init, condition and step parts separated by ';' (or ',')",
                    ));
                }
                let step = split_top_level(&parts[2], &[","]);
                (parts[0].clone(), parts[1].clone(), step)
            } else {
                let parts = split_top_level(header, &[","]);
                if parts.len() < 3 {
                    return Err(err(
                        line,
                        "'for' loop needs init, condition and step parts separated by ';' (or ',')",
                    ));
                }
                (parts[0].clone(), parts[1].clone(), parts[2..].to_vec())
            };
        let cond = if cond_toks.is_empty() {
            None
        } else {
            let src = self.tokens_to_src(&cond_toks, None)?;
            Some(self.parse_expr_src(&src, line, "for-loop condition")?)
        };
        let init = self.pattern_loop_segment_specs(&init_toks, line, "for-loop init")?;
        let mut step = Vec::new();
        for seg in &step_segs {
            step.extend(self.pattern_loop_segment_specs(seg, line, "for-loop step")?);
        }
        let mut body = Vec::new();
        self.parse_branch(&mut body, cond_stack)?;
        let condition = self.build_condition(cond_stack, line)?;
        out.push(field_spec(
            "for".to_string(),
            "for".to_string(),
            Kind::PatternLoop {
                init,
                cond,
                step,
                body,
                do_while: false,
            },
            None,
            condition,
            line,
        ));
        Ok(())
    }

    /// `while (cond) { ... }` / `do { ... } while (cond);` in a pattern
    /// body: the body fields decode repeatedly while the condition holds
    /// (evaluated in the loop scope before each iteration; do-while runs
    /// the body once first).
    fn parse_pattern_loop_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.bump().line; // 'while' / 'do'
        let keyword = if self.toks[self.pos - 1].ident() == Some("do") {
            "do"
        } else {
            "while"
        };
        let mut body = Vec::new();
        let cond_toks: Vec<Token> = if keyword == "do" {
            self.parse_branch(&mut body, cond_stack)?;
            if !self.eat_ident("while") {
                let tok = self.peek().clone();
                return Err(err(
                    tok.line,
                    "expected 'while' after the 'do' body in a pattern loop",
                ));
            }
            let toks = self.collect_paren_cond(line, "do-while condition")?;
            self.eat_sym(";");
            toks
        } else {
            let toks = self.collect_paren_cond(line, "while condition")?;
            self.parse_branch(&mut body, cond_stack)?;
            toks
        };
        let src = self.tokens_to_src(&cond_toks, None)?;
        let cond = self.parse_expr_src(&src, line, "pattern-loop condition")?;
        let condition = self.build_condition(cond_stack, line)?;
        out.push(field_spec(
            keyword.to_string(),
            keyword.to_string(),
            Kind::PatternLoop {
                init: Vec::new(),
                cond: Some(cond),
                step: Vec::new(),
                body,
                do_while: keyword == "do",
            },
            None,
            condition,
            line,
        ));
        Ok(())
    }

    /// `( expr )` at the cursor as raw tokens (condition must be non-empty).
    fn collect_paren_cond(
        &mut self,
        line: usize,
        what: &str,
    ) -> Result<Vec<Token>, TemplateError> {
        if !self.at_sym("(") {
            let tok = self.peek().clone();
            return Err(err(
                tok.line,
                format!("expected '(' before the {what}, found '{}'", tok.text()),
            ));
        }
        self.bump();
        let toks = self.collect_until(&[")"])?;
        if toks.is_empty() {
            return Err(err(line, format!("empty {what} in pattern loop")));
        }
        self.expect_sym(")", "to close the pattern-loop condition")?;
        Ok(toks)
    }

    /// One loop init/step segment as zero or one variable-action spec:
    /// a declaration (`Type name [= expr]`), an assignment or `++`/`--`
    /// (`i = expr`, `i += 1`, `i++`, `++i`), or a call to a side-effectful
    /// user fn. Anything else is a clear parse error.
    fn pattern_loop_segment_specs(
        &mut self,
        seg: &[Token],
        line: usize,
        what: &str,
    ) -> Result<Vec<FieldSpec>, TemplateError> {
        if seg.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(word) = seg.first().and_then(|t| t.ident()) {
            if matches!(word, "return" | "break" | "continue") {
                return Err(err(
                    line,
                    format!("'{word}' is not supported in a pattern-loop {what}"),
                ));
            }
        }
        let one = self.parse_expr_src("1", line, "increment")?;
        // Prefix '++x' / '--x'.
        if seg.len() == 2 && seg[1].ident().is_some() && (seg[0].is_sym("++") || seg[0].is_sym("--")) {
            let op = if seg[0].is_sym("++") { AssignOp::Add } else { AssignOp::Sub };
            let name = seg[1].ident().unwrap().to_string();
            return Ok(vec![field_spec(
                name.clone(),
                name,
                Kind::VarAssign {
                    target: AssignTarget::Var(seg[1].ident().unwrap().to_string()),
                    op,
                    expr: one,
                },
                None,
                None,
                line,
            )]);
        }
        // Postfix 'x++' / 'a.b--' / 'arr[i]++'.
        if let Some(last) = seg.last() {
            if last.is_sym("++") || last.is_sym("--") {
                if let Some(target) = self.target_from_tokens(&seg[..seg.len() - 1], line)? {
                    let op = if last.is_sym("++") { AssignOp::Add } else { AssignOp::Sub };
                    let name = target.describe();
                    return Ok(vec![field_spec(
                        name.clone(),
                        name,
                        Kind::VarAssign { target, op, expr: one },
                        None,
                        None,
                        line,
                    )]);
                }
            }
        }
        if let Some((idx, op)) = find_assign_op(seg) {
            let lhs = &seg[..idx];
            if let Some(target) = self.target_from_tokens(lhs, line)? {
                if seg.len() < idx + 2 {
                    return Err(err(line, format!("malformed assignment in pattern-loop {what}")));
                }
                let src = self.tokens_to_src(&seg[idx + 1..], None)?;
                let expr = self.parse_expr_src(&src, line, "pattern-loop assignment")?;
                let name = target.describe();
                return Ok(vec![field_spec(
                    name.clone(),
                    name,
                    Kind::VarAssign { target, op, expr },
                    None,
                    None,
                    line,
                )]);
            }
            // 'Type name = expr;' declaration.
            if op != AssignOp::Set {
                return Err(err(line, format!("compound assignment in a declaration in pattern-loop {what} is not supported")));
            }
            if lhs.iter().any(|t| t.is_sym("[")) {
                return Err(err(line, format!("array declarations in a pattern-loop {what} are not supported")));
            }
            let name_idx = lhs.iter().rposition(|t| t.ident().is_some()).ok_or_else(|| {
                err(line, format!("malformed local declaration in pattern-loop {what}"))
            })?;
            let name = lhs[name_idx].ident().unwrap().to_string();
            let ty_name = fn_decl_ty_name(&lhs[..name_idx]);
            if ty_name.is_empty() || seg.len() < idx + 2 {
                return Err(err(line, format!("malformed local declaration in pattern-loop {what}")));
            }
            let ty = self.var_type_of_name(&ty_name, line)?;
            let src = self.tokens_to_src(&seg[idx + 1..], None)?;
            let init_expr = self.parse_expr_src(&src, line, "pattern-loop initializer")?;
            return Ok(vec![field_spec(
                name.clone(),
                ty_name,
                Kind::VarDecl { ty, init: Some(init_expr) },
                None,
                None,
                line,
            )]);
        }
        // Call to a side-effectful user fn (other calls are ignored,
        // like call statements in pattern bodies).
        if let Some(qual) = leading_call_qual(seg) {
            if let Some(def) = self.fns.get(&qual).cloned() {
                if self.fn_is_side_effectful(&qual, &def) {
                    self.compile_fn_body(&qual, &def, line)?;
                    let src = self.tokens_to_src(seg, None)?;
                    let expr = self.parse_expr_src(&src, line, "pattern-loop call")?;
                    let short = qual.rsplit("::").next().unwrap_or(&qual).to_string();
                    return Ok(vec![field_spec(
                        short.clone(),
                        "fn".to_string(),
                        Kind::FnCall(expr),
                        None,
                        None,
                        line,
                    )]);
                }
            }
            return Ok(Vec::new());
        }
        // 'Type name;' declaration without an initializer.
        if seg.len() >= 2 && seg.iter().all(|t| t.ident().is_some() || t.is_sym("::")) {
            let name_idx = seg.iter().rposition(|t| t.ident().is_some()).unwrap();
            let name = seg[name_idx].ident().unwrap().to_string();
            let ty_name = fn_decl_ty_name(&seg[..name_idx]);
            let ty = self.var_type_of_name(&ty_name, line)?;
            return Ok(vec![field_spec(
                name.clone(),
                ty_name,
                Kind::VarDecl { ty, init: None },
                None,
                None,
                line,
            )]);
        }
        Err(err(
            line,
            format!(
                "unsupported statement in pattern-loop {what}: expected a declaration, assignment, '++'/'--', or call"
            ),
        ))
    }

    /// Split a `for` header into its range variable and iterable expression
    /// when it uses `in`; `None` means a C/ImHex three-part loop header.
    fn split_for_in(
        &self,
        header: &[Token],
        line: usize,
        where_: &str,
    ) -> Result<Option<(String, crate::expr::Expr)>, TemplateError> {
        let mut depth = 0i32;
        let mut in_at = None;
        for (idx, tok) in header.iter().enumerate() {
            match &tok.kind {
                TokKind::Sym(s) if matches!(s.as_str(), "(" | "[" | "{") => depth += 1,
                TokKind::Sym(s) if matches!(s.as_str(), ")" | "]" | "}") => depth -= 1,
                _ => {}
            }
            if depth == 0 && tok.ident() == Some("in") {
                in_at = Some(idx);
                break;
            }
        }
        let Some(in_at) = in_at else {
            return Ok(None);
        };
        let lhs = &header[..in_at];
        let var = lhs
            .iter()
            .rposition(|t| t.ident().is_some())
            .and_then(|idx| lhs[idx].ident())
            .ok_or_else(|| err(line, format!("range-for in {where_} is missing its loop variable")))?
            .to_string();
        if in_at + 1 >= header.len() {
            return Err(err(line, format!("range-for in {where_} is missing its iterable expression")));
        }
        let iter_toks = &header[in_at + 1..];
        // A bare enum name iterates its member values in declaration
        // order, like iterating an enum's members in ImHex.
        let enum_values = match iter_toks {
            [tok] => tok.ident().and_then(|name| self.find_enum_key(name)).and_then(
                |key| self.enums.get(&key).map(|def| {
                    let mut values: Vec<_> = def.labels.keys().copied().collect();
                    values.sort_unstable();
                    values
                }),
            ),
            _ => None,
        };
        let src = match enum_values {
            Some(values) if !values.is_empty() => format!(
                "[{}]",
                values
                    .iter()
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            _ => self.tokens_to_src(iter_toks, None)?,
        };
        let iterable = self.parse_expr_src(&src, line, "range-for iterable")?;
        Ok(Some((var, iterable)))
    }

    /// '$ = expr;': move the current scope cursor (sets the size of the
    /// enclosing struct when it seeks past the fields already decoded).
    fn parse_seek_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.peek().line;
        self.bump(); // '$'
        self.expect_sym("=", "after '$' in a cursor assignment")?;
        let toks = self.collect_until(&[";"])?;
        if toks.is_empty() {
            return Err(err(line, "'$' assignment is missing its offset value"));
        }
        self.expect_sym(";", "after the '$' assignment")?;
        let src = self.tokens_to_src(&toks, None)?;
        let expr = self.parse_expr_src(&src, line, "'$' assignment offset")?;
        let condition = self.build_condition(cond_stack, line)?;
        out.push(field_spec(
            "$".to_string(),
            "$".to_string(),
            Kind::Seek(expr),
            None,
            condition,
            line,
        ));
        Ok(())
    }

    /// 'auto name = expr;': a local variable whose kind is inferred from
    /// the initializer. ('auto' starting a function definition is handled
    /// by parse_fn_def; this form is recognized by the '=' lookahead.)
    fn parse_auto_decl(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.bump().line; // 'auto'
        let (name, name_line) = self.expect_ident("a variable name after 'auto'")?;
        self.check_name(&name, name_line, "variable")?;
        if !self.eat_sym("=") {
            return Err(err(
                name_line,
                format!("'auto' variable '{name}' requires an initializer ('auto {name} = expr;')"),
            ));
        }
        let toks = self.collect_until(&[";"])?;
        if toks.is_empty() {
            return Err(err(
                line,
                format!("'auto' variable '{name}' is missing its initializer value"),
            ));
        }
        self.expect_sym(";", "after the 'auto' variable declaration")?;
        let src = self.tokens_to_src(&toks, None)?;
        let expr = self.parse_expr_src(&src, line, "variable initializer")?;
        let condition = self.build_condition(cond_stack, line)?;
        out.push(field_spec(
            name,
            "auto".to_string(),
            Kind::VarDecl {
                ty: VarType::Any,
                init: Some(expr),
            },
            None,
            condition,
            line,
        ));
        Ok(())
    }

    /// 'name op= expr;': assignment to a pattern variable (local, global
    /// or field). Emitted as a variable action in the current scope,
    /// guarded by the enclosing branch conditions.
    fn parse_assignment_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.peek().line;
        let seg = self.collect_until(&[";"])?;
        self.expect_sym(";", "after the assignment statement")?;
        let (idx, op) = find_assign_op(&seg).ok_or_else(|| {
            err(
                line,
                "expected an assignment operator in the assignment statement",
            )
        })?;
        let lhs = &seg[..idx];
        if lhs.is_empty() {
            return Err(err(line, "assignment is missing its target"));
        }
        let target = self.target_from_tokens(lhs, line)?.ok_or_else(|| {
            err(
                line,
                format!(
                    "malformed assignment target '{}'",
                    lhs.iter().map(|t| t.text()).collect::<String>()
                ),
            )
        })?;
        let display = match &target {
            AssignTarget::Var(name) => name.clone(),
            _ => lhs.iter().map(|t| t.text()).collect::<String>(),
        };
        if seg.len() < idx + 2 {
            return Err(err(
                line,
                format!("assignment to '{display}' is missing a value"),
            ));
        }
        let src = self.tokens_to_src(&seg[idx + 1..], None)?;
        let expr = self.parse_expr_src(&src, line, "assignment value")?;
        let condition = self.build_condition(cond_stack, line)?;
        out.push(field_spec(
            display.clone(),
            display,
            Kind::VarAssign { target, op, expr },
            None,
            condition,
            line,
        ));
        Ok(())
    }

    /// Whether the cursor starts with an assignment target chain
    /// ('name', 'a.b.c', 'arr[i].b') followed by an assignment operator.
    fn looks_like_assignment(&self) -> bool {
        if self.peek().ident().is_none() {
            return false;
        }
        let mut i = 1usize;
        loop {
            if self.peek_at(i).is_sym(".") && self.peek_at(i + 1).ident().is_some() {
                i += 2;
            } else if self.peek_at(i).is_sym("[") {
                let mut depth = 0i32;
                let mut close = None;
                let mut j = i;
                while let Some(tok) = Some(self.peek_at(j)).filter(|t| !matches!(t.kind, TokKind::Eof)) {
                    if tok.is_sym("[") {
                        depth += 1;
                    } else if tok.is_sym("]") {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    j += 1;
                    if j > 1000 {
                        break;
                    }
                }
                match close {
                    Some(close) => i = close + 1,
                    None => return false,
                }
            } else {
                break;
            }
        }
        matches!(&self.peek_at(i).kind, TokKind::Sym(s) if assign_op_of(s).is_some())
    }

    /// Parse an assignment target from statement tokens: a plain name, a
    /// member chain ('a.b.c') and/or element chain ('arr[i].b'), consuming
    /// every token. Returns None for declaration shapes ('Type name').
    fn target_from_tokens(
        &self,
        toks: &[Token],
        line: usize,
    ) -> Result<Option<AssignTarget>, TemplateError> {
        let Some(first) = toks.first().and_then(|t| t.ident()) else {
            return Ok(None);
        };
        let mut target = AssignTarget::Var(first.to_string());
        let mut i = 1usize;
        while i < toks.len() {
            if toks[i].is_sym(".") && toks.get(i + 1).and_then(|t| t.ident()).is_some() {
                target = AssignTarget::Member {
                    base: Box::new(target),
                    name: toks[i + 1].ident().unwrap().to_string(),
                };
                i += 2;
            } else if toks[i].is_sym("[") {
                let mut depth = 0i32;
                let mut close = None;
                for j in i..toks.len() {
                    if toks[j].is_sym("[") {
                        depth += 1;
                    } else if toks[j].is_sym("]") {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                }
                let Some(close) = close else {
                    return Ok(None);
                };
                if close == i + 1 {
                    return Ok(None);
                }
                let src = self.tokens_to_src(&toks[i + 1..close], None)?;
                let index = self.parse_expr_src(&src, line, "assignment index")?;
                target = AssignTarget::Element {
                    base: Box::new(target),
                    index,
                };
                i = close + 1;
            } else {
                return Ok(None);
            }
        }
        Ok(Some(target))
    }

    /// A call statement ('setGlobal(value);'): emitted as a runtime fn
    /// call action when the callee is a side-effectful user fn; every
    /// other call statement (std hooks, pure fns) is parsed and ignored,
    /// as before.
    fn parse_call_statement(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.peek().line;
        let seg = self.collect_until(&[";"])?;
        self.expect_sym(";", "after the call statement")?;
        let Some(qual) = leading_call_qual(&seg) else {
            return Ok(());
        };
        let Some(def) = self.fns.get(&qual).cloned() else {
            return Ok(());
        };
        if !self.fn_is_side_effectful(&qual, &def) {
            return Ok(());
        }
        self.compile_fn_body(&qual, &def, line)?;
        let src = self.tokens_to_src(&seg, None)?;
        let expr = self.parse_expr_src(&src, line, "fn call statement")?;
        let condition = self.build_condition(cond_stack, line)?;
        let short = qual.rsplit("::").next().unwrap_or(&qual).to_string();
        out.push(field_spec(
            short,
            "fn".to_string(),
            Kind::FnCall(expr),
            None,
            condition,
            line,
        ));
        Ok(())
    }
    fn push_break_guard(&mut self, guard: String) {
        if let Some(top) = self.break_guards.last_mut() {
            top.push(guard);
        }
    }

    /// Lookahead for `if (cond) break;`: consumes it and returns the
    /// guard condition applying to the rest of the statement list.
    fn try_break_if(&mut self, cond_stack: &[String]) -> Result<Option<String>, TemplateError> {
        if !self.at_ident("if") || !self.peek_at(1).is_sym("(") {
            return Ok(None);
        }
        let bound = self.toks.len() - self.pos;
        let mut depth = 0i32;
        let mut close = None;
        for m in 1..bound {
            let t = self.peek_at(m);
            if t.is_sym("(") {
                depth += 1;
            } else if t.is_sym(")") {
                depth -= 1;
                if depth == 0 {
                    close = Some(m);
                    break;
                }
            }
        }
        let Some(close) = close else {
            return Ok(None);
        };
        if self.peek_at(close + 1).ident() != Some("break")
            || !self.peek_at(close + 2).is_sym(";")
        {
            return Ok(None);
        }
        self.bump(); // 'if'
        self.bump(); // '('
        let toks = self.collect_until(&[")"])?;
        self.expect_sym(")", "to close the 'if' condition")?;
        self.bump(); // 'break'
        self.expect_sym(";", "after 'break'")?;
        let cond_src = self.tokens_to_src(&toks, None)?;
        let mut parts: Vec<String> =
            cond_stack.iter().map(|c| format!("({c})")).collect();
        parts.push(format!("({cond_src})"));
        Ok(Some(format!("not ({})", parts.join(" and "))))
    }

    /// `import std.mem;` / `import type.time;`: built-in module imports.
    /// The subset of those modules is implemented in the expression
    /// translator; unknown modules are accepted and simply provide nothing.
    fn parse_import_stmt(&mut self) -> Result<(), TemplateError> {
        let tok = self.bump(); // 'import'
        if self.peek().ident().is_none() {
            let found = self.peek().clone();
            return Err(err(
                found.line,
                format!(
                    "expected a module name after 'import', found '{}'",
                    found.text()
                ),
            ));
        }
        let toks = self.collect_until(&[";"])?;
        if toks.is_empty() {
            return Err(err(tok.line, "empty 'import' statement"));
        }
        self.expect_sym(";", "after the 'import' statement")?;
        Ok(())
    }

    /// Whether the cursor starts `name(::name)*(` - a call statement.
    fn looks_like_call_statement(&self) -> bool {
        let mut i = 0usize;
        if self.peek_at(i).ident().is_none() {
            return false;
        }
        i += 1;
        while self.peek_at(i).is_sym("::") && self.peek_at(i + 1).ident().is_some() {
            i += 2;
        }
        self.peek_at(i).is_sym("(")
    }

    /// `fn name(params) { ... }` (optional `-> Type`): stored for
    /// call-site inlining by tokens_to_src.
    /// Declared variable type for a classified type.
    fn var_type_of_ty(&self, ty: &TyInfo) -> VarType {
        match ty {
            TyInfo::Prim(prim) => match prim {
                // 96/128-bit variables keep the engine's i128; the full
                // unsigned range is only available to decoded fields.
                Prim::UInt(12) | Prim::UInt(16) | Prim::Int(12) | Prim::Int(16) => {
                    VarType::Any
                }
                Prim::UInt(n) => VarType::UInt((*n * 8) as u32),
                Prim::Int(n) => VarType::SInt((*n * 8) as u32),
                Prim::Float(n) => VarType::Float((*n * 8) as u32),
                Prim::Bool => VarType::Bool,
            },
            TyInfo::Bool => VarType::Bool,
            TyInfo::Char(_) => VarType::Str,
            TyInfo::RawBytes(_, _) => VarType::Bytes,
            TyInfo::User(user) => {
                let ultimate = self.alias_ultimate(user).unwrap_or_else(|| user.clone());
                let enum_def = self.enums.get(&ultimate).or_else(|| {
                    self.find_enum_key(&ultimate)
                        .and_then(|k| self.enums.get(&k))
                });
                match enum_def {
                    Some(def) => match def.prim {
                        Prim::UInt(n) => VarType::UInt((n * 8) as u32),
                        Prim::Int(n) => VarType::SInt((n * 8) as u32),
                        Prim::Float(n) => VarType::Float((n * 8) as u32),
                        Prim::Bool => VarType::Bool,
                    },
                    None => VarType::Struct,
                }
            }
        }
    }

    /// Variable type for a written type name (''/'auto' mean inferred).
    fn var_type_of_name(&self, type_name: &str, line: usize) -> Result<VarType, TemplateError> {
        if type_name.is_empty() || type_name == "auto" {
            return Ok(VarType::Any);
        }
        // 96/128-bit *variables* (zip's find_eocd offsets) hold plain
        // engine integers here; 96/128-bit *fields* decode as wide
        // integers (raw bytes in the tree, WideInt in expressions).
        if matches!(
            type_name,
            "u96" | "s96" | "u128" | "s128" | "leu96" | "les96" | "leu128" | "les128" | "beu96"
                | "bes96" | "beu128" | "bes128"
        ) {
            return Ok(VarType::Any);
        }
        let (ty, _) = self.classify_named(type_name, line)?;
        Ok(self.var_type_of_ty(&ty))
    }

    /// Whether a written type name denotes an enum (for global detection).
    fn is_enum_type_name(&self, user: &str) -> bool {
        let ultimate = self
            .alias_ultimate(user)
            .unwrap_or_else(|| user.to_string());
        self.enums.contains_key(&ultimate) || self.find_enum_key(&ultimate).is_some()
    }

    /// Whether inlining this fn by substitution would lose a side effect:
    /// assignments to anything that is not a parameter or an earlier local
    /// (globals), compound assignments, and calls to side-effectful fns.
    /// Such fns are compiled to runtime bodies instead (see
    /// compile_fn_body). Plain reassignments of parameters/locals stay on
    /// the substitution path, which computes the same return value.
    fn fn_is_side_effectful(&self, display: &str, def: &FnDef) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        self.fn_side_effectful_inner(display, def, &mut seen)
    }

    fn fn_side_effectful_inner(
        &self,
        display: &str,
        def: &FnDef,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(display.to_string()) {
            return false;
        }
        // Control flow and ++/-- cannot go through substitution inlining:
        // route the whole body through the runtime executor.
        if def.body.iter().any(|t| {
            matches!(t.ident(), Some("if" | "while" | "for" | "do" | "match"))
                || t.is_sym("++")
                || t.is_sym("--")
                // A placed declaration decodes a pattern at runtime: it
                // cannot be substituted as a plain expression.
                || t.is_sym("@")
        }) {
            return true;
        }
        let mut locals: HashSet<String> = def
            .params
            .iter()
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty())
            .collect();
        for seg in split_fn_segments(&def.body) {
            if seg.is_empty() {
                continue;
            }
            let first = seg.first().and_then(|t| t.ident()).unwrap_or("");
            if matches!(
                first,
                "if" | "else" | "while" | "for" | "do" | "match" | "return"
            ) {
                continue;
            }
            if let Some((idx, op)) = find_assign_op(&seg) {
                if idx == 1 {
                    if op != AssignOp::Set {
                        return true;
                    }
                    if let Some(target) = seg[0].ident() {
                        if !locals.contains(target) {
                            return true;
                        }
                    }
                } else if idx >= 2 {
                    if lhs_is_path(&seg[..idx]) {
                        // Member/element assignment ('a.b = ...',
                        // 'arr[i] += ...'): substitution would lose it.
                        return true;
                    }
                    if let Some(name) = seg[..idx].iter().rev().find_map(|t| t.ident()) {
                        locals.insert(name.to_string());
                    }
                }
                continue;
            }
            if let Some(qual) = leading_call_qual(&seg) {
                if let Some(callee) = self.fns.get(&qual).cloned() {
                    if self.fn_side_effectful_inner(&qual, &callee, seen) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Compile a side-effectful (or control-flow) fn body into a runtime
    /// FnBody and register it under its call-site name. Statements are
    /// parsed recursively (declarations, assignments incl. member/element
    /// forms, calls, blocks, if/else, while/do/for loops, return/break/
    /// continue); 'match' in a body is a clear deferred error at the call
    /// site. Compiling an already-compiling body (recursion) is a no-op:
    /// the outer compilation registers it when done.
    fn compile_fn_body(
        &self,
        display: &str,
        def: &FnDef,
        line: usize,
    ) -> Result<(), TemplateError> {
        if self.compiled_fns.borrow().contains_key(display) {
            return Ok(());
        }
        if !self.compiling_fns.borrow_mut().insert(display.to_string()) {
            return Ok(());
        }
        let result = self.compile_fn_body_inner(display, def, line);
        self.compiling_fns.borrow_mut().remove(display);
        match result {
            Ok(body) => {
                self.compiled_fns
                    .borrow_mut()
                    .insert(display.to_string(), Rc::new(body));
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn compile_fn_body_inner(
        &self,
        display: &str,
        def: &FnDef,
        line: usize,
    ) -> Result<FnBody, TemplateError> {
        let previous_subst = self.fn_subst.borrow_mut().take();
        let mut params: Vec<FnParam> = Vec::new();
        let mut outcome: Result<(), TemplateError> = Ok(());
        for p in &def.params {
            match self.var_type_of_name(&p.ty_name, line) {
                Ok(ty) => params.push(FnParam {
                    name: p.name.clone(),
                    ty,
                }),
                Err(e) => {
                    outcome = Err(e);
                    break;
                }
            }
        }
        let mut stmts: Vec<FnStmt> = Vec::new();
        if outcome.is_ok() {
            let mut pos = 0usize;
            match self.parse_fn_stmt_list(&def.body, &mut pos, display, line, false) {
                Ok(parsed) => stmts = parsed,
                Err(e) => outcome = Err(e),
            }
        }
        *self.fn_subst.borrow_mut() = previous_subst;
        outcome?;
        Ok(FnBody { params, stmts })
    }

    /// Parse a whole fn body (or a '{ ... }' block when in_block) into
    /// runtime statements, at statement-list level of the token slice.
    fn parse_fn_stmt_list(
        &self,
        toks: &[Token],
        pos: &mut usize,
        display: &str,
        line: usize,
        in_block: bool,
    ) -> Result<Vec<FnStmt>, TemplateError> {
        let mut out: Vec<FnStmt> = Vec::new();
        while *pos < toks.len() {
            if in_block && toks[*pos].is_sym("}") {
                break;
            }
            if toks[*pos].is_sym(";") {
                *pos += 1;
                continue;
            }
            let mut stmts = self.parse_fn_one_stmt(toks, pos, display, line)?;
            out.append(&mut stmts);
        }
        Ok(out)
    }

    /// A branch/loop body: a '{ ... }' block's statements, or one statement.
    fn parse_fn_body_or_one(
        &self,
        toks: &[Token],
        pos: &mut usize,
        display: &str,
        line: usize,
    ) -> Result<Vec<FnStmt>, TemplateError> {
        if toks.get(*pos).is_some_and(|t| t.is_sym("{")) {
            *pos += 1;
            let inner = self.parse_fn_stmt_list(toks, pos, display, line, true)?;
            self.fn_expect_sym(toks, pos, "}", display, line)?;
            Ok(inner)
        } else {
            self.parse_fn_one_stmt(toks, pos, display, line)
        }
    }

    fn fn_expect_sym(
        &self,
        toks: &[Token],
        pos: &mut usize,
        sym: &str,
        display: &str,
        line: usize,
    ) -> Result<(), TemplateError> {
        if toks.get(*pos).is_some_and(|t| t.is_sym(sym)) {
            *pos += 1;
            Ok(())
        } else {
            let found = toks
                .get(*pos)
                .map(|t| t.text())
                .unwrap_or_else(|| "end of body".to_string());
            Err(err(
                line,
                format!("expected '{sym}' in function '{display}', found '{found}'"),
            ))
        }
    }

    /// '( expr )' at the cursor: the parenthesized tokens as an expression.
    fn parse_fn_paren_expr(
        &self,
        toks: &[Token],
        pos: &mut usize,
        display: &str,
        line: usize,
        what: &str,
    ) -> Result<crate::expr::Expr, TemplateError> {
        if !toks.get(*pos).is_some_and(|t| t.is_sym("(")) {
            return Err(err(
                line,
                format!("expected '(' before the {what} in function '{display}'"),
            ));
        }
        let open = *pos;
        let mut depth = 0i32;
        let mut close = None;
        for j in open..toks.len() {
            if toks[j].is_sym("(") {
                depth += 1;
            } else if toks[j].is_sym(")") {
                depth -= 1;
                if depth == 0 {
                    close = Some(j);
                    break;
                }
            }
        }
        let Some(close) = close else {
            return Err(err(
                line,
                format!("unterminated {what} in function '{display}'"),
            ));
        };
        *pos = close + 1;
        self.fn_expr_from_tokens(&toks[open + 1..close], line, what)
    }

    fn fn_expr_from_tokens(
        &self,
        toks: &[Token],
        line: usize,
        what: &str,
    ) -> Result<crate::expr::Expr, TemplateError> {
        let src = self.tokens_to_src(toks, None)?;
        self.parse_expr_src(&src, line, what)
    }

    /// One statement starting at the cursor (control flow, block, or a
    /// simple ';'-terminated statement).
    fn parse_fn_one_stmt(
        &self,
        toks: &[Token],
        pos: &mut usize,
        display: &str,
        line: usize,
    ) -> Result<Vec<FnStmt>, TemplateError> {
        let tok = toks[*pos].clone();
        match tok.ident() {
            Some("if") => {
                *pos += 1;
                let cond = self.parse_fn_paren_expr(toks, pos, display, line, "if condition")?;
                let then = self.parse_fn_body_or_one(toks, pos, display, line)?;
                let mut otherwise: Vec<FnStmt> = Vec::new();
                if toks.get(*pos).and_then(|t| t.ident()) == Some("else") {
                    *pos += 1;
                    otherwise = self.parse_fn_body_or_one(toks, pos, display, line)?;
                }
                Ok(vec![FnStmt::If { cond, then, otherwise }])
            }
            Some("while") => {
                *pos += 1;
                let cond = self.parse_fn_paren_expr(toks, pos, display, line, "while condition")?;
                let body = self.parse_fn_body_or_one(toks, pos, display, line)?;
                Ok(vec![FnStmt::While { cond, body }])
            }
            Some("do") => {
                *pos += 1;
                let body = self.parse_fn_body_or_one(toks, pos, display, line)?;
                if toks.get(*pos).and_then(|t| t.ident()) != Some("while") {
                    return Err(err(
                        line,
                        format!("expected 'while' after the 'do' body in function '{display}'"),
                    ));
                }
                *pos += 1;
                let cond =
                    self.parse_fn_paren_expr(toks, pos, display, line, "do-while condition")?;
                let _ = self.scan_fn_segment(toks, pos);
                Ok(vec![FnStmt::DoWhile { cond, body }])
            }
            Some("for") => {
                *pos += 1;
                if !toks.get(*pos).is_some_and(|t| t.is_sym("(")) {
                    return Err(err(
                        line,
                        format!("expected '(' after 'for' in function '{display}'"),
                    ));
                }
                let open = *pos;
                let mut depth = 0i32;
                let mut close = None;
                for j in open..toks.len() {
                    if toks[j].is_sym("(") {
                        depth += 1;
                    } else if toks[j].is_sym(")") {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                }
                let Some(close) = close else {
                    return Err(err(
                        line,
                        format!("unterminated 'for' header in function '{display}'"),
                    ));
                };
                *pos = close + 1;
                if let Some((var, iterable)) =
                    self.split_for_in(&toks[open + 1..close], line, "function")?
                {
                    let body = self.parse_fn_body_or_one(toks, pos, display, line)?;
                    return Ok(vec![FnStmt::ForIn { var, iterable, body }]);
                }
                // Both the C form '(init; cond; step)' and the ImHex form
                // '(init, cond, step)' split into three top-level parts.
                let mut parts = split_top_level(&toks[open + 1..close], &[",", ";"]);
                if parts.len() == 4 && parts[3].is_empty() {
                    parts.pop();
                }
                if parts.len() != 3 {
                    return Err(err(
                        line,
                        format!(
                            "'for' loop in function '{display}' needs init, condition and step parts"
                        ),
                    ));
                }
                let init = self.fn_segment_stmt(&parts[0], display, line)?.map(Box::new);
                let cond = if parts[1].is_empty() {
                    None
                } else {
                    Some(self.fn_expr_from_tokens(&parts[1], line, "for condition")?)
                };
                let step = self.fn_segment_stmt(&parts[2], display, line)?.map(Box::new);
                let body = self.parse_fn_body_or_one(toks, pos, display, line)?;
                Ok(vec![FnStmt::For { init, cond, step, body }])
            }
            Some("match") => Err(err(
                line,
                format!(
                    "function '{display}' uses 'match' in its body, which is not supported in this hexpat subset yet (deferred)"
                ),
            )),
            Some("return") => {
                *pos += 1;
                let seg = self.scan_fn_segment(toks, pos).to_vec();
                let expr = if seg.is_empty() {
                    None
                } else {
                    Some(self.fn_expr_from_tokens(&seg, line, "function return")?)
                };
                Ok(vec![FnStmt::Return(expr)])
            }
            Some("break") => {
                *pos += 1;
                let _ = self.scan_fn_segment(toks, pos);
                Ok(vec![FnStmt::Break])
            }
            Some("continue") => {
                *pos += 1;
                let _ = self.scan_fn_segment(toks, pos);
                Ok(vec![FnStmt::Continue])
            }
            _ if tok.is_sym("{") => {
                *pos += 1;
                let inner = self.parse_fn_stmt_list(toks, pos, display, line, true)?;
                self.fn_expect_sym(toks, pos, "}", display, line)?;
                Ok(vec![FnStmt::Block(inner)])
            }
            _ => {
                let seg = self.scan_fn_segment(toks, pos).to_vec();
                match self.fn_segment_stmt(&seg, display, line)? {
                    Some(stmt) => Ok(vec![stmt]),
                    None => Ok(Vec::new()),
                }
            }
        }
    }

    /// Consume one ';'-terminated simple statement (also stopping before
    /// a block-closing '}' or at the end of the body) and return its tokens.
    fn scan_fn_segment<'a>(&self, toks: &'a [Token], pos: &mut usize) -> &'a [Token] {
        let start = *pos;
        let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
        let mut j = *pos;
        while j < toks.len() {
            let t = &toks[j];
            if p == 0 && b == 0 && br == 0 {
                if t.is_sym(";") {
                    *pos = j + 1;
                    return &toks[start..j];
                }
                if t.is_sym("}") {
                    break;
                }
            }
            match &t.kind {
                TokKind::Sym(s) if s == "(" => p += 1,
                TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
                TokKind::Sym(s) if s == "[" => b += 1,
                TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
                TokKind::Sym(s) if s == "{" => br += 1,
                TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
                _ => {}
            }
            j += 1;
        }
        *pos = j;
        &toks[start..j]
    }

    /// One simple fn statement (no trailing ';'): a declaration, a plain,
    /// member or element assignment (compound forms included), an
    /// increment/decrement, or a call statement. Segments the runtime
    /// cannot represent (field declarations with placement/dimensions)
    /// contribute nothing, as before.
    fn fn_segment_stmt(
        &self,
        seg: &[Token],
        display: &str,
        line: usize,
    ) -> Result<Option<FnStmt>, TemplateError> {
        if seg.is_empty() {
            return Ok(None);
        }
        match seg.first().and_then(|t| t.ident()) {
            Some("return") => {
                let expr = if seg.len() < 2 {
                    None
                } else {
                    Some(self.fn_expr_from_tokens(&seg[1..], line, "function return")?)
                };
                return Ok(Some(FnStmt::Return(expr)));
            }
            Some("break") => return Ok(Some(FnStmt::Break)),
            Some("continue") => return Ok(Some(FnStmt::Continue)),
            _ => {}
        }
        // 'x++', '++x', 'a.b--', 'arr[i]++' and friends.
        let one = match self.parse_expr_src("1", line, "increment") {
            Ok(e) => e,
            Err(e) => return Err(e),
        };
        if seg.len() == 2 && seg[1].ident().is_some() && (seg[0].is_sym("++") || seg[0].is_sym("--")) {
            let op = if seg[0].is_sym("++") { AssignOp::Add } else { AssignOp::Sub };
            return Ok(Some(FnStmt::Assign {
                target: AssignTarget::Var(seg[1].ident().unwrap().to_string()),
                op,
                expr: one,
            }));
        }
        if let Some(last) = seg.last() {
            if last.is_sym("++") || last.is_sym("--") {
                if let Some(target) = self.target_from_tokens(&seg[..seg.len() - 1], line)? {
                    let op = if last.is_sym("++") { AssignOp::Add } else { AssignOp::Sub };
                    return Ok(Some(FnStmt::Assign { target, op, expr: one }));
                }
            }
        }
        if let Some((idx, op)) = find_assign_op(seg) {
            let lhs = &seg[..idx];
            if let Some(target) = self.target_from_tokens(lhs, line)? {
                if seg.len() < idx + 2 {
                    return Err(err(
                        line,
                        format!("malformed assignment in function '{display}'"),
                    ));
                }
                let expr = self.fn_expr_from_tokens(&seg[idx + 1..], line, "assignment")?;
                return Ok(Some(FnStmt::Assign { target, op, expr }));
            }
            // 'Type name = expr;': a local declaration.
            if op != AssignOp::Set {
                return Err(err(
                    line,
                    format!("compound assignment in a declaration in function '{display}' is not supported"),
                ));
            }
            let name_idx = match lhs.iter().rposition(|t| t.ident().is_some()) {
                Some(n) => n,
                None => {
                    return Err(err(
                        line,
                        format!("malformed local declaration in function '{display}'"),
                    ))
                }
            };
            let name = lhs[name_idx].ident().unwrap().to_string();
            let ty_name = fn_decl_ty_name(&lhs[..name_idx]);
            if seg.len() < idx + 2 {
                return Err(err(
                    line,
                    format!("malformed local declaration in function '{display}'"),
                ));
            }
            let ty = self.var_type_of_name(&ty_name, line)?;
            let init = self.fn_expr_from_tokens(&seg[idx + 1..], line, "local initializer")?;
            return Ok(Some(FnStmt::Decl { name, ty, init: Some(init) }));
        }
        // 'Type name @ expr;': decode a pattern at a placement into a
        // local struct variable. The runtime hook in the template engine
        // performs the decode and binds the node's children as its members.
        if let Some(at) = seg.iter().position(|t| t.is_sym("@")) {
            let lhs = &seg[..at];
            if let Some(name_idx) = lhs.iter().rposition(|t| t.ident().is_some()) {
                let name = lhs[name_idx].ident().unwrap().to_string();
                let ty_name = fn_decl_ty_name(&lhs[..name_idx]);
                if !ty_name.is_empty() && at + 1 < seg.len() {
                    let place =
                        self.fn_expr_from_tokens(&seg[at + 1..], line, "pattern placement")?;
                    let user_type = self
                        .var_type_of_name(&ty_name, line)
                        .map(|ty| ty == VarType::Struct)
                        .unwrap_or(true);
                    return Ok(Some(FnStmt::PlacedDecl(PlacedDecl {
                        name,
                        type_name: ty_name,
                        place,
                        user_type,
                        line,
                    })));
                }
            }
        }
        if let Some(qual) = leading_call_qual(seg) {
            return match self.tokens_to_src(seg, None) {
                Ok(src) => match self.parse_expr_src(&src, line, "fn call statement") {
                    Ok(e) => Ok(Some(FnStmt::Expr(e))),
                    Err(e) if self.fns.contains_key(&qual) => Err(e),
                    Err(_) => Ok(None),
                },
                Err(e) if self.fns.contains_key(&qual) => Err(e),
                Err(_) => Ok(None),
            };
        }
        // 'Type name;' declaration without initializer.
        if seg.len() >= 2
            && seg.iter().all(|t| t.ident().is_some() || t.is_sym("::"))
        {
            if let Some(name_idx) = seg.iter().rposition(|t| t.ident().is_some()) {
                let name = seg[name_idx].ident().unwrap().to_string();
                let ty_name = fn_decl_ty_name(&seg[..name_idx]);
                let ty = self.var_type_of_name(&ty_name, line)?;
                return Ok(Some(FnStmt::Decl { name, ty, init: None }));
            }
        }
        Ok(None)
    }
    fn parse_fn_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'fn' / 'auto'
        self.skip_all_attributes()?;
        let (name, line) = self.expect_ident("a function name")?;
        self.check_name(&name, line, "function")?;
        if self.eat_sym("->") {
            // Return type: consume type tokens up to the parameter list.
            loop {
                if self.at_sym("(") || self.at_eof() {
                    break;
                }
                self.bump();
            }
        }
        self.expect_sym("(", "after the function name")?;
        let mut params: Vec<FnParamDef> = Vec::new();
        loop {
            if self.eat_sym(")") {
                break;
            }
            if self.at_eof() {
                return Err(err(
                    line,
                    format!("unterminated parameter list of function '{name}'"),
                ));
            }
            let mut seg: Vec<Token> = Vec::new();
            let mut angle = 0i32;
            loop {
                if self.at_eof() {
                    return Err(err(
                        line,
                        format!("unterminated parameter list of function '{name}'"),
                    ));
                }
                if angle == 0 && (self.at_sym(",") || self.at_sym(")")) {
                    break;
                }
                let t = self.bump();
                if t.is_sym("<") {
                    angle += 1;
                } else if t.is_sym(">") {
                    angle -= 1;
                } else if t.is_sym(">>") {
                    angle -= 2;
                }
                seg.push(t);
            }
            match seg.iter().rposition(|t| t.ident().is_some()) {
                Some(name_idx) => {
                    let pname = seg[name_idx].ident().unwrap().to_string();
                    let mut ty_name = String::new();
                    for t in &seg[..name_idx] {
                        if t.ident() == Some("ref") {
                            continue;
                        }
                        ty_name.push_str(&t.text());
                    }
                    params.push(FnParamDef {
                        name: pname,
                        ty_name,
                    });
                }
                None => params.push(FnParamDef {
                    name: String::new(),
                    ty_name: String::new(),
                }),
            }
            if self.eat_sym(",") {
                continue;
            }
            if self.eat_sym(")") {
                break;
            }
            let tok = self.peek().clone();
            return Err(err(
                tok.line,
                format!(
                    "expected ',' or ')' in parameter list of '{name}', found '{}'",
                    tok.text()
                ),
            ));
        }
        self.expect_sym("{", "to open the function body")?;
        let mut body: Vec<Token> = Vec::new();
        let mut depth = 1i32;
        loop {
            let tok = self.bump();
            if matches!(tok.kind, TokKind::Eof) {
                return Err(err(line, format!("unterminated body of function '{name}'")));
            }
            if tok.is_sym("{") {
                depth += 1;
                body.push(tok);
            } else if tok.is_sym("}") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                body.push(tok);
            } else {
                body.push(tok);
            }
        }
        self.skip_all_attributes()?;
        self.eat_sym(";");
        let def = FnDef { params, body };
        let qualified = self.qualified_name(&name);
        self.fns.entry(qualified.clone()).or_insert_with(|| def.clone());
        if qualified != name {
            self.fns.entry(name).or_insert(def);
        }
        Ok(())
    }

    /// Inline a `fn` call: straight-line `Type name = expr;` locals plus a
    /// final `return expr;` are substituted into the return expression.
    /// Bodies with control flow never reach here (fn_is_side_effectful
    /// routes them to the runtime executor); the inliner still rejects
    /// them defensively.
    fn expand_fn_call(
        &self,
        display: &str,
        def: &FnDef,
        arg_srcs: &[String],
        line: usize,
    ) -> Result<String, TemplateError> {
        if arg_srcs.len() != def.params.len() {
            return Err(err(
                line,
                format!(
                    "function '{display}' expects {} argument(s), got {}",
                    def.params.len(),
                    arg_srcs.len()
                ),
            ));
        }
        let depth = self.fn_depth.get() + 1;
        if depth > 32 {
            return Err(err(
                line,
                format!("function '{display}' expands too deeply (recursive?)"),
            ));
        }
        self.fn_depth.set(depth);
        let result = self.expand_fn_call_inner(display, def, arg_srcs, line);
        self.fn_depth.set(depth - 1);
        result
    }

    fn expand_fn_call_inner(
        &self,
        display: &str,
        def: &FnDef,
        arg_srcs: &[String],
        line: usize,
    ) -> Result<String, TemplateError> {
        let segments = split_fn_segments(&def.body);
        let mut subst: HashMap<String, String> = HashMap::new();
        for (param, arg) in def.params.iter().zip(arg_srcs.iter()) {
            if !param.name.is_empty() {
                subst.insert(param.name.clone(), format!("({arg})"));
            }
        }
        let previous = self.fn_subst.borrow_mut().replace(subst);
        let mut returned: Option<String> = None;
        let mut outcome: Result<(), TemplateError> = Ok(());
        for seg in &segments {
            if seg.is_empty() {
                continue;
            }
            if returned.is_some() {
                outcome = Err(err(line, format!("function '{display}' has statements after its 'return' (only straight-line locals and a final return are supported)")));
                break;
            }
            let first = seg.first().and_then(|t| t.ident()).unwrap_or("");
            match first {
                "return" => match self.tokens_to_src(&seg[1..], None) {
                    Ok(src) => returned = Some(src),
                    Err(e) => {
                        outcome = Err(e);
                        break;
                    }
                },
                "if" | "else" | "while" | "for" | "do" | "match" => {
                    outcome = Err(err(line, format!("function '{display}' uses '{first}' in its body, which is not supported in this hexpat subset yet (deferred); only straight-line locals and a final 'return' can be inlined")));
                    break;
                }
                _ => {
                    // Local 'Type name = expr;' / 'name = expr;' at depth 0.
                    let (mut p2, mut b2, mut br2) = (0i32, 0i32, 0i32);
                    let mut eq_at = None;
                    for (idx, t) in seg.iter().enumerate() {
                        match &t.kind {
                            TokKind::Sym(s) if s == "(" => p2 += 1,
                            TokKind::Sym(s) if s == ")" => p2 = (p2 - 1).max(0),
                            TokKind::Sym(s) if s == "[" => b2 += 1,
                            TokKind::Sym(s) if s == "]" => b2 = (b2 - 1).max(0),
                            TokKind::Sym(s) if s == "{" => br2 += 1,
                            TokKind::Sym(s) if s == "}" => br2 = (br2 - 1).max(0),
                            TokKind::Sym(s) if s == "=" && p2 == 0 && b2 == 0 && br2 == 0 => {
                                eq_at = Some(idx);
                                break;
                            }
                            _ => {}
                        }
                    }
                    if let Some(eq) = eq_at {
                        match seg[..eq].iter().rev().find_map(|t| t.ident()) {
                            Some(local) => match self.tokens_to_src(&seg[eq + 1..], None) {
                                Ok(src) => {
                                    self.fn_subst
                                        .borrow_mut()
                                        .as_mut()
                                        .unwrap()
                                        .insert(local.to_string(), format!("({src})"));
                                }
                                Err(e) => {
                                    outcome = Err(e);
                                    break;
                                }
                            },
                            None => {
                                outcome = Err(err(
                                    line,
                                    format!("malformed local declaration in function '{display}'"),
                                ));
                                break;
                            }
                        }
                    }
                    // Other statements (declarations without initializer,
                    // side-effect calls) contribute no substitution.
                }
            }
        }
        *self.fn_subst.borrow_mut() = previous;
        outcome?;
        match returned {
            Some(src) => Ok(format!("({src})")),
            None => Err(err(line, format!("function '{display}' has no 'return' statement (unsupported in this hexpat subset)"))),
        }
    }

    /// `namespace a::b { ... }`: type and function definitions inside are
    /// registered under the qualified name; unqualified references resolve
    /// through the fix-up suffix fallback.
    fn parse_namespace_stmt(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.bump().line; // 'namespace'
        let (first, _) = self.expect_ident("a namespace name")?;
        let mut joined = first;
        while self.at_sym("::") && self.peek_at(1).ident().is_some() {
            self.bump();
            let (seg, _) = self.expect_ident("a namespace name segment after '::'")?;
            joined.push_str("::");
            joined.push_str(&seg);
        }
        self.expect_sym("{", "after the namespace name")?;
        if self.depth >= 32 {
            return Err(err(line, "namespaces are nested too deeply"));
        }
        self.depth += 1;
        self.ns_stack.push(joined);
        let mut inner: Vec<FieldSpec> = Vec::new();
        let result = self.parse_statements(&mut inner, cond_stack, BlockEnd::Brace);
        self.ns_stack.pop();
        self.depth -= 1;
        result?;
        self.expect_sym("}", "to close the namespace body")?;
        self.skip_all_attributes()?;
        self.eat_sym(";");
        out.extend(inner);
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

    fn parse_try_catch(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let try_line = self.peek().line;
        self.bump(); // 'try'
        if !self.at_sym("{") {
            return Err(err(
                self.peek().line,
                format!("expected '{{' after 'try', found '{}'", self.peek().text()),
            ));
        }
        self.parse_branch(out, cond_stack)?;
        if !self.eat_ident("catch") {
            return Err(err(try_line, "expected 'catch' after the 'try' block"));
        }
        if self.at_sym("(") {
            self.collect_until(&[")"])?;
            self.expect_sym(")", "to close the 'catch' parameter list")?;
        }
        if !self.at_sym("{") {
            return Err(err(
                self.peek().line,
                format!("expected '{{' after 'catch', found '{}'", self.peek().text()),
            ));
        }
        // The catch body decodes like the try body: field errors are
        // isolated on their nodes in this engine, so nothing needs to
        // run it conditionally (documented divergence).
        self.parse_branch(out, cond_stack)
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
        // Snapshot the condition once at the branch point: attachment to
        // each field must not re-evaluate it with a later '$' or mutated
        // variable (ImHex evaluates the branch condition once).
        let cond_var = self.branch_condition_var(&cond_src, cond_stack, out, open_line)?;
        let mut then_stack: Vec<String> = cond_stack.to_vec();
        then_stack.push(cond_var.clone());
        self.parse_branch(out, &then_stack)?;
        if self.eat_ident("else") {
            let mut guards = prior_guards;
            guards.push(cond_var);
            if self.at_ident("if") {
                // An else-if arm is guarded by the negations of every
                // earlier arm as well as its own condition.
                let mut nested_stack: Vec<String> = cond_stack.to_vec();
                nested_stack.extend(guards.iter().map(|g| format!("not ({g})")));
                self.parse_if(out, &nested_stack, guards)?;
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

    /// Emit a hidden bool variable holding a branch condition evaluated
    /// at the branch point, and return its name for use as a condition.
    fn branch_condition_var(
        &mut self,
        cond_src: &str,
        cond_stack: &[String],
        out: &mut Vec<FieldSpec>,
        line: usize,
    ) -> Result<String, TemplateError> {
        self.cond_counter += 1;
        let name = format!("__cond_{}", self.cond_counter);
        let expr = self.parse_expr_src(cond_src, line, "branch condition")?;
        let condition = self.build_condition(cond_stack, line)?;
        out.push(field_spec(
            name.clone(),
            "bool".to_string(),
            Kind::VarDecl {
                ty: VarType::Bool,
                init: Some(expr),
            },
            None,
            condition,
            line,
        ));
        Ok(name)
    }

    /// `match (expr) { (pat): decls ... (_): decls }`: each arm's fields
    /// carry the condition `expr == pat` (alternatives joined by `|`)
    /// plus the negation of every earlier arm; `_` is the wildcard.
    fn parse_match(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
    ) -> Result<(), TemplateError> {
        let line = self.bump().line; // 'match'
        if !self.eat_sym("(") {
            return Err(err(
                self.peek().line,
                format!("expected '(' after 'match', found '{}'", self.peek().text()),
            ));
        }
        let subj_toks = self.collect_until(&[")"])?;
        if subj_toks.is_empty() {
            return Err(err(line, "empty 'match' subject"));
        }
        self.expect_sym(")", "to close the 'match' subject")?;
        let subj_src = self.tokens_to_src(&subj_toks, None)?;
        self.expect_sym("{", "after the 'match' subject")?;
        if self.depth >= 32 {
            return Err(err(line, "'match' blocks are nested too deeply"));
        }
        self.depth += 1;
        let mut guards: Vec<String> = Vec::new();
        let mut result: Result<(), TemplateError> = Ok(());
        loop {
            self.skip_pragmas();
            if let Err(e) = self.skip_all_attributes() {
                result = Err(e);
                break;
            }
            if self.eat_sym("}") {
                break;
            }
            if self.at_eof() {
                result = Err(err(
                    line,
                    "expected '}' to close the 'match', found end of input",
                ));
                break;
            }
            if let Err(e) = self.parse_match_arm(out, cond_stack, &subj_src, &mut guards) {
                result = Err(e);
                break;
            }
        }
        self.depth -= 1;
        result
    }

    fn parse_match_arm(
        &mut self,
        out: &mut Vec<FieldSpec>,
        cond_stack: &[String],
        subj_src: &str,
        guards: &mut Vec<String>,
    ) -> Result<(), TemplateError> {
        let arm_line = self.peek().line;
        if !self.eat_sym("(") {
            let tok = self.peek().clone();
            return Err(err(
                tok.line,
                format!(
                    "expected '(' at the start of a 'match' arm, found '{}'",
                    tok.text()
                ),
            ));
        }
        let pat_toks = self.collect_until(&[")"])?;
        self.expect_sym(")", "to close the 'match' arm pattern")?;
        self.expect_sym(":", "after the 'match' arm pattern")?;
        if pat_toks.is_empty() {
            return Err(err(arm_line, "empty 'match' arm pattern"));
        }
        // Alternatives split by '|' at depth 0.
        let mut alts: Vec<Vec<Token>> = Vec::new();
        {
            let mut cur: Vec<Token> = Vec::new();
            let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
            for t in &pat_toks {
                match &t.kind {
                    TokKind::Sym(s) if s == "(" => p += 1,
                    TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
                    TokKind::Sym(s) if s == "[" => b += 1,
                    TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
                    TokKind::Sym(s) if s == "{" => br += 1,
                    TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
                    TokKind::Sym(s) if s == "|" && p == 0 && b == 0 && br == 0 => {
                        alts.push(std::mem::take(&mut cur));
                        continue;
                    }
                    _ => {}
                }
                cur.push(t.clone());
            }
            alts.push(cur);
        }
        let is_wildcard = alts.len() == 1
            && alts[0].len() == 1
            && alts[0][0].ident() == Some("_");
        let arm_cond: Option<String> = if is_wildcard {
            None
        } else {
            let mut parts: Vec<String> = Vec::new();
            for alt in &alts {
                if alt.is_empty() {
                    return Err(err(arm_line, "empty alternative in 'match' arm pattern"));
                }
                let alt_src = self.tokens_to_src(alt, None)?;
                parts.push(format!("({subj_src} == {alt_src})"));
            }
            Some(parts.join(" or "))
        };
        let mut stack: Vec<String> = cond_stack.to_vec();
        let mut parts: Vec<String> = Vec::new();
        if let Some(c) = &arm_cond {
            parts.push(format!("({c})"));
        }
        for g in guards.iter() {
            parts.push(format!("(not ({g}))"));
        }
        if !parts.is_empty() {
            stack.push(parts.join(" and "));
        }
        guards.push(arm_cond.unwrap_or_else(|| "1".to_string()));
        if self.eat_sym("{") {
            if self.depth >= 32 {
                return Err(err(arm_line, "'match' arm blocks are nested too deeply"));
            }
            self.depth += 1;
            let result = self.parse_statements(out, &stack, BlockEnd::Brace);
            self.depth -= 1;
            result?;
            self.expect_sym("}", "to close the 'match' arm block")?;
        } else {
            self.parse_statements(out, &stack, BlockEnd::MatchArm)?;
        }
        Ok(())
    }

    /// `using Alias = [le|be] Type;` or forward `using Name;`.
    fn parse_using_stmt(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'using'
        if self.eat_ident("namespace") {
            // `using namespace ns;`: names resolve unqualified already
            // via the suffix fallbacks, so the statement is consumed.
            let _ = self.expect_ident("a namespace name after 'using namespace'")?;
            while self.at_sym("::") && self.peek_at(1).ident().is_some() {
                self.bump();
                let _ = self.expect_ident("a namespace name segment after '::'")?;
            }
            self.expect_sym(";", "after the 'using namespace' statement")?;
            return Ok(());
        }
        let (name, name_line) = self.expect_ident("an alias name after 'using'")?;
        self.check_name(&name, name_line, "alias")?;
        if self.types.contains_key(&name) || self.enums.contains_key(&name) {
            return Err(err(
                name_line,
                format!("duplicate type name '{name}': a type with this name is already defined"),
            ));
        }
        if self.eat_sym(";") {
            let qualified = self.qualified_name(&name);
            self.register_alias(name.clone(), None, None, name_line)?;
            if qualified != name {
                self.register_alias(qualified, None, None, name_line)?;
            }
            return Ok(());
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
        let (raw_target, generics, target_line) = self.parse_type_ref()?;
        let target = match &generics {
            Some(gen) => {
                let inner: Vec<String> = gen.iter().map(|t| t.text()).collect();
                format!("{raw_target}<{}>", inner.join(" "))
            }
            None => raw_target.clone(),
        };
        if raw_target == "padding" {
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
        self.skip_all_attributes()?;
        self.expect_sym(";", "after the 'using' declaration")?;
        let qualified = self.qualified_name(&name);
        self.register_alias(name.clone(), Some(target.clone()), endian, target_line)?;
        if qualified != name {
            self.register_alias(qualified, Some(target), endian, target_line)?;
        }
        Ok(())
    }

    fn parse_padding(&mut self, cond_stack: &[String]) -> Result<FieldSpec, TemplateError> {
        let line = self.bump().line; // 'padding'
        let dims = self.parse_dims_impl()?;
        if dims.is_empty() {
            return Err(err(line, "'padding' requires a size: padding[N]"));
        }
        // 'padding[while (cond)]': one byte per iteration, repeated while
        // the condition holds (the condition sees each byte's offset).
        let while_dim = if dims.len() == 1 {
            dims[0].while_src.clone()
        } else {
            None
        };
        if dims.iter().any(|d| d.while_src.is_some()) && while_dim.is_none() {
            return Err(err(
                line,
                "'padding[while (...)]' only supports a single while dimension",
            ));
        }
        let (count, suffix) = if while_dim.is_some() {
            (Some(Count::Literal(1)), "[while]".to_string())
        } else {
            let (count, suffix, _) = self.combine_dims(&dims)?;
            (count, suffix)
        };
        self.pad_counter += 1;
        let name = format!("_pad_{}", self.pad_counter);
        let type_name = format!("padding{suffix}");
        let condition = self.build_condition(cond_stack, line)?;
        let place = self.parse_placement()?;
        self.skip_all_attributes()?;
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
        spec.repeat_while = match &while_dim {
            Some(src) => Some(self.parse_expr_src(src, line, "'while' padding condition")?),
            None => None,
        };
        Ok(spec)
    }

    /// Parse an `@ expr` placement if present (current token is `@`).
    /// The expression runs to the next top-level `,`, `;` or `}`.
    fn parse_placement(&mut self) -> Result<Option<crate::expr::Expr>, TemplateError> {
        if !self.at_sym("@") {
            return Ok(None);
        }
        let at_line = self.bump().line;
        // Like collect_until(&[",", ";", "}"]) but a trailing
        // `[[attribute]]` after the placement is not part of the offset.
        let mut toks: Vec<Token> = Vec::new();
        {
            let (mut parens, mut brackets, mut braces) = (0i32, 0i32, 0i32);
            loop {
                let tok = self.peek().clone();
                if matches!(tok.kind, TokKind::Eof) {
                    return Err(err(
                        tok.line,
                        "unexpected end of input inside a placement offset",
                    ));
                }
                if parens == 0 && brackets == 0 && braces == 0 {
                    if tok.is_sym(",")
                        || tok.is_sym(";")
                        || tok.is_sym("}")
                        || (tok.is_sym("[") && self.peek_at(1).is_sym("["))
                    {
                        break;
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
                toks.push(self.bump());
            }
        }
        if toks.is_empty() {
            return Err(err(at_line, "expected an offset expression after '@'"));
        }
        let src = self.tokens_to_src(&toks, None)?;
        Ok(Some(self.parse_expr_src(
            &src,
            at_line,
            "placement offset",
        )?))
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
            _ => return Err(err(
                name_line,
                format!(
                    "pointer storage type '{name}' must be an integer type (write e.g. ': u32')"
                ),
            )),
        };
        let endian = explicit_endian.or(alias_endian).unwrap_or(self.endian);
        let display = if explicit_endian.is_some() && endian != self.endian {
            format!(
                "{name}{}",
                if endian == Endian::Little { "le" } else { "be" }
            )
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

    /// Parse a (possibly qualified and/or generic) type reference:
    /// `u32`, `extra::Foo`, `type::Magic<"GIF">`. Returns the joined
    /// name, the generic argument tokens when `'<...>'` was present, and
    /// the starting line.
    fn parse_type_ref(&mut self) -> Result<(String, Option<Vec<Token>>, usize), TemplateError> {
        let (first, line) = self.expect_ident("a type name")?;
        let mut name = first;
        while self.at_sym("::") && self.peek_at(1).ident().is_some() {
            self.bump();
            let (seg, _) = self.expect_ident("a type name segment after '::'")?;
            name.push_str("::");
            name.push_str(&seg);
        }
        let mut generics: Option<Vec<Token>> = None;
        if self.at_sym("<") {
            self.bump();
            let mut args: Vec<Token> = Vec::new();
            let mut depth = 1i32;
            loop {
                if self.at_eof() {
                    return Err(err(line, format!("unterminated '<...>' in type '{name}'")));
                }
                let t = self.bump();
                if t.is_sym("<") {
                    depth += 1;
                    args.push(t);
                } else if t.is_sym(">") {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    args.push(t);
                } else if t.is_sym(">>") {
                    depth -= 2;
                    if depth <= 0 {
                        break;
                    }
                    args.push(t);
                } else {
                    args.push(t);
                }
            }
            generics = Some(args);
        }
        Ok((name, generics, line))
    }

    /// Byte count of a `type::Magic<...>` argument: a string literal's
    /// byte length, or the `[N]` / `[expr]` dimension inside.
    fn magic_count(
        &self,
        gen: &[Token],
        line: usize,
    ) -> Result<(Count, Option<String>), TemplateError> {
        if gen.len() == 1 {
            if let TokKind::Str(s) = &gen[0].kind {
                // Each char is one byte on the wire ('ÿ' is 1 byte even
                // though it occupies two UTF-8 bytes in a Rust String).
                return Ok((Count::Literal(s.chars().count() as u64), None));
            }
        }
        if let Some(open) = gen.iter().position(|t| t.is_sym("[")) {
            if let Some(close) = gen[open..].iter().position(|t| t.is_sym("]")).map(|p| p + open) {
                let inner = &gen[open + 1..close];
                if inner.len() == 1 {
                    if let TokKind::Int(v) = inner[0].kind {
                        if v < 0 {
                            return Err(err(line, "type::Magic size must not be negative"));
                        }
                        return Ok((Count::Literal(v as u64), None));
                    }
                }
                let src = self.tokens_to_src(inner, None)?;
                let expr = self.parse_expr_src(&src, line, "type::Magic size")?;
                return Ok((Count::Expr(expr), Some(src)));
            }
        }
        Err(err(line, "type::Magic expects a string literal or an array type argument (write type::Magic<\"GIF\"> or type::Magic<u8[3]>)"))
    }

    fn parse_field_decl(
        &mut self,
        cond_stack: &[String],
        seen: &mut HashSet<String>,
    ) -> Result<Vec<FieldSpec>, TemplateError> {
        let mut overlay = std::mem::take(&mut self.attr_no_unique);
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
        let (raw_name, generics, type_line) = self.parse_type_ref()?;
        let generic_text = match &generics {
            Some(gen) => {
                let inner: Vec<String> = gen.iter().map(|t| t.text()).collect();
                format!("<{}>", inner.join(" "))
            }
            None => String::new(),
        };
        let display_name = format!("{raw_name}{generic_text}");
        let mut type_name = raw_name.clone();
        let mut ty_override: Option<TyInfo> = None;
        if let Some(gen) = &generics {
            let last = raw_name.rsplit("::").next().unwrap_or(&raw_name);
            match last {
                "Size" => {
                    let mut inner_name = String::new();
                    for t in gen {
                        if let Some(id) = t.ident() {
                            inner_name.push_str(id);
                        } else if t.is_sym("::") {
                            inner_name.push_str("::");
                        }
                    }
                    if inner_name.is_empty() {
                        return Err(err(
                            type_line,
                            format!("generic type '{display_name}' needs a type argument"),
                        ));
                    }
                    type_name = inner_name;
                }
                "Magic" => {
                    let (count, src) = self.magic_count(gen, type_line)?;
                    ty_override = Some(TyInfo::RawBytes(count, src));
                }
                "SizedString" | "SizedString16" => {
                    // std.string::SizedString<SizeType> / SizedString16:
                    // a length field followed by that many chars. The
                    // synthetic struct is shared across uses.
                    let mut inner_name = String::new();
                    for t in gen {
                        if let Some(id) = t.ident() {
                            inner_name.push_str(id);
                        } else if t.is_sym("::") {
                            inner_name.push_str("::");
                        }
                    }
                    if inner_name.is_empty() {
                        return Err(err(
                            type_line,
                            format!("generic type '{display_name}' needs a size type argument"),
                        ));
                    }
                    let wide = last == "SizedString16";
                    let synthetic = self.make_sized_string_type(&inner_name, wide, type_line)?;
                    ty_override = Some(TyInfo::User(synthetic));
                }
                _ => {
                    return Err(err(
                        type_line,
                        format!("generic type '{display_name}' is not supported in this hexpat subset yet (deferred)"),
                    ));
                }
            }
        }
        // A '*' here starts the pointer declarator handled below.
        if type_name == "padding" && generics.is_none() {
            return Err(err(
                type_line,
                "'le'/'be' cannot be applied to 'padding'; write padding[N];",
            ));
        }
        let (ty, alias_endian) = match ty_override {
            Some(t) => (t, None),
            None => self.classify_named(&type_name, type_line)?,
        };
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
                    format!("{display_name}{suffix}")
                } else {
                    display_name.clone()
                }
            }
            TyInfo::Bool => "bool".to_string(),
            TyInfo::Char(_) => display_name.clone(),
            TyInfo::User(_) => display_name.clone(),
            TyInfo::RawBytes(_, _) => display_name.clone(),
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
                    // Attributes may sit between the type and the
                    // declarator (`Type [[inline]] x;`), and match arms
                    // use anonymous declarations (`Type [[inline]];`).
                    self.skip_all_attributes()?;
                    let next = self.peek().clone();
                    if let Some(n) = next.ident() {
                        let n = n.to_string();
                        self.bump();
                        (n, next.line)
                    } else if next.is_sym(";")
                        || next.is_sym("[")
                        || next.is_sym(":")
                        || next.is_sym("=")
                    {
                        let base = type_name
                            .rsplit("::")
                            .next()
                            .unwrap_or(&type_name)
                            .to_lowercase();
                        let mut generated = format!("_{base}");
                        let mut suffix = 2;
                        while seen.contains(&generated) {
                            generated = format!("_{base}_{suffix}");
                            suffix += 1;
                        }
                        (generated, name_tok.line)
                    } else {
                        return Err(err(
                            name_tok.line,
                            format!(
                                "expected a field name after type '{type_name}', found '{}'",
                                name_tok.text()
                            ),
                        ));
                    }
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
            // 'Type name in;' / 'Type name out;': a configurable variable
            // (ImHex settings tab) rather than a field; defaults to the
            // type's zero value here.
            let io_var = if self.at_ident("in") || self.at_ident("out") {
                self.bump();
                true
            } else {
                false
            };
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
            let mut init: Option<crate::expr::Expr> = None;
            if self.at_sym("=") {
                self.bump();
                let toks = self.collect_until(&[",", ";"])?;
                if toks.is_empty() {
                    return Err(err(
                        name_line,
                        format!("variable '{name}' is missing its initializer value"),
                    ));
                }
                let src = self.tokens_to_src(&toks, None)?;
                init = Some(self.parse_expr_src(&src, name_line, "variable initializer")?);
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
            self.skip_all_attributes()?;
            if self.at_sym("[") {
                return Err(err(
                    name_line,
                    "array dimensions must be written before '@' placement (write 'Type name[dims] @ offset;')",
                ));
            }
            if self.at_sym("=") {
                if init.is_some() {
                    return Err(err(
                        name_line,
                        format!("variable '{name}' has two initializers"),
                    ));
                }
                self.bump();
                let toks = self.collect_until(&[",", ";"])?;
                if toks.is_empty() {
                    return Err(err(
                        name_line,
                        format!("variable '{name}' is missing its initializer value"),
                    ));
                }
                let src = self.tokens_to_src(&toks, None)?;
                init = Some(self.parse_expr_src(&src, name_line, "variable initializer")?);
            }
            // A declaration with an initializer is a (non-decoding)
            // variable; so is an unplaced top-level declaration whose
            // name is assigned somewhere in the pattern (a global).
            let global_candidate = init.is_none()
                && self.in_top_level
                && cond_stack.is_empty()
                && place.is_none()
                && dims.is_empty()
                && !is_pointer
                && bit_slice.is_none()
                && self.assigned_names.contains(&name)
                && match &ty {
                    TyInfo::User(u) => self.is_enum_type_name(u),
                    _ => matches!(
                        ty,
                        TyInfo::Prim(_) | TyInfo::Bool | TyInfo::Char(_) | TyInfo::RawBytes(_, _)
                    ),
                };
            if io_var {
                if is_pointer || bit_slice.is_some() || !dims.is_empty() || place.is_some() {
                    return Err(err(
                        name_line,
                        format!("'in'/'out' variable '{name}' cannot be a pointer, array, bit slice or placed field"),
                    ));
                }
                let condition = self.build_condition(cond_stack, name_line)?;
                specs.push(field_spec(
                    name.clone(),
                    base_type_name.clone(),
                    Kind::VarDecl {
                        ty: self.var_type_of_ty(&ty),
                        init,
                    },
                    None,
                    condition,
                    name_line,
                ));
                if self.eat_sym(",") {
                    continue;
                }
                break;
            }
            if init.is_some() {
                if is_pointer {
                    return Err(err(name_line, "a pointer variable cannot have an initializer in this hexpat subset yet (deferred)"));
                }
                if bit_slice.is_some() {
                    return Err(err(
                        name_line,
                        "a bit slice cannot have an initializer; declare a plain variable instead",
                    ));
                }
                if !dims.is_empty() {
                    return Err(err(name_line, "array variable initializers are not supported in this hexpat subset yet (deferred); declare a scalar variable"));
                }
                if place.is_some() {
                    return Err(err(name_line, "a variable initializer cannot be combined with '@' placement; write 'Type name = expr;' or place the field without an initializer"));
                }
                let condition = self.build_condition(cond_stack, name_line)?;
                specs.push(field_spec(
                    name.clone(),
                    base_type_name.clone(),
                    Kind::VarDecl {
                        ty: self.var_type_of_ty(&ty),
                        init,
                    },
                    None,
                    condition,
                    name_line,
                ));
            } else if global_candidate {
                let condition = self.build_condition(cond_stack, name_line)?;
                specs.push(field_spec(
                    name.clone(),
                    base_type_name.clone(),
                    Kind::VarDecl {
                        ty: self.var_type_of_ty(&ty),
                        init: None,
                    },
                    None,
                    condition,
                    name_line,
                ));
            } else if let Some(bits) = bit_slice {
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
            self.skip_all_attributes()?;
            overlay |= std::mem::take(&mut self.attr_no_unique);
            if self.eat_sym(",") {
                continue;
            }
            break;
        }
        self.skip_all_attributes()?;
        overlay |= std::mem::take(&mut self.attr_no_unique);
        if overlay {
            for spec in &mut specs {
                spec.overlay = true;
            }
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
            TyInfo::RawBytes(_, _) => {
                return Err(err(
                    line,
                    "bit slices of raw byte types are not supported; use an integer type",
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
        let unsized_dim = dims.len() == 1 && dims[0].unsized_dim;
        let while_expr = match (dims.len(), dims.first()) {
            (1, Some(d)) if d.while_src.is_some() => Some(self.parse_expr_src(
                d.while_src.as_deref().unwrap(),
                line,
                "'while' array condition",
            )?),
            _ => None,
        };
        match ty {
            TyInfo::Prim(prim) => {
                let mut spec = field_spec(
                    name,
                    type_name,
                    Kind::Prim(*prim, effective_endian),
                    count,
                    condition,
                    line,
                );
                spec.repeat_eos = unsized_dim;
                spec.repeat_while = while_expr;
                Ok(spec)
            }
            TyInfo::Bool => {
                let mut spec = field_spec(
                    name,
                    type_name,
                    Kind::Prim(Prim::Bool, effective_endian),
                    count,
                    condition,
                    line,
                );
                spec.repeat_eos = unsized_dim;
                spec.repeat_while = while_expr;
                Ok(spec)
            }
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
                // Unsized `char x[]` reads a NUL-terminated string;
                // `char x[while (c)]` repeats single characters.
                let (kind, repeat_while) = if unsized_dim {
                    (
                        Kind::Str {
                            size: None,
                            terminator: Some(0),
                            encoding,
                        },
                        None,
                    )
                } else {
                    (
                        Kind::Str {
                            size: Some(size_count),
                            terminator: None,
                            encoding,
                        },
                        while_expr,
                    )
                };
                let mut spec = field_spec(name, type_name, kind, None, condition, line);
                spec.repeat_while = repeat_while;
                Ok(spec)
            }
            TyInfo::RawBytes(base_count, base_src) => {
                let raw_count = match (&count, base_count, base_src) {
                    (None, base, _) => Some(base.clone()),
                    (Some(Count::Literal(c)), Count::Literal(b), _) => Some(Count::Literal(
                        c.checked_mul(*b)
                            .ok_or_else(|| err(line, "array size overflow"))?,
                    )),
                    (Some(Count::Expr(_)), Count::Literal(b), _) => {
                        let src = expr_src.clone().unwrap_or_default();
                        let expr =
                            self.parse_expr_src(&format!("({src}) * {b}"), line, "array size")?;
                        Some(Count::Expr(expr))
                    }
                    (Some(Count::Literal(c)), Count::Expr(_), Some(bsrc)) => {
                        let expr =
                            self.parse_expr_src(&format!("({bsrc}) * {c}"), line, "array size")?;
                        Some(Count::Expr(expr))
                    }
                    (Some(Count::Expr(_)), Count::Expr(_), Some(bsrc)) => {
                        let src = expr_src.clone().unwrap_or_default();
                        let expr = self.parse_expr_src(
                            &format!("({src}) * ({bsrc})"),
                            line,
                            "array size",
                        )?;
                        Some(Count::Expr(expr))
                    }
                    _ => None,
                };
                let mut spec = field_spec(
                    name,
                    type_name,
                    Kind::Bytes {
                        count: raw_count,
                        terminator: None,
                    },
                    None,
                    condition,
                    line,
                );
                spec.repeat_eos = unsized_dim;
                spec.repeat_while = while_expr;
                Ok(spec)
            }
            TyInfo::User(user_name) => {
                let mut spec = field_spec(
                    name,
                    type_name,
                    Kind::User(user_name.clone()),
                    count,
                    condition,
                    line,
                );
                spec.repeat_eos = unsized_dim;
                spec.repeat_while = while_expr;
                Ok(spec)
            }
        }
    }

    /// Register (once) the synthetic struct behind
    /// `std::string::SizedString<SizeType>`/`SizedString16<SizeType>`:
    /// a `size` field and a char array of that many elements.
    fn make_sized_string_type(
        &mut self,
        size_name: &str,
        wide: bool,
        line: usize,
    ) -> Result<String, TemplateError> {
        let key = format!(
            "std::string::{}{}",
            if wide { "SizedString16" } else { "SizedString" },
            if size_name.is_empty() {
                String::new()
            } else {
                format!("<{size_name}>")
            }
        );
        if self.types.contains_key(&key) {
            return Ok(key);
        }
        let (size_ty, endian) = self.classify_named(size_name, line)?;
        let size_prim = match size_ty {
            TyInfo::Prim(p @ Prim::UInt(_)) => p,
            _ => {
                return Err(err(
                    line,
                    format!("SizedString size type '{size_name}' must be an unsigned integer type"),
                ))
            }
        };
        let elem = if wide { 2 } else { 1 };
        let size_field = field_spec(
            "size".to_string(),
            size_name.to_string(),
            Kind::Prim(size_prim, endian.unwrap_or(self.endian)),
            None,
            None,
            line,
        );
        let data_count = self.parse_expr_src(
            &format!("size * {elem}"),
            line,
            "SizedString data length",
        )?;
        let encoding = if !wide {
            StrEnc::Ascii
        } else if self.endian == Endian::Little {
            StrEnc::Utf16Le
        } else {
            StrEnc::Utf16Be
        };
        let data_field = field_spec(
            "data".to_string(),
            format!("char{}[size]", if wide { "16" } else { "" }),
            Kind::Str {
                size: Some(Count::Expr(data_count)),
                terminator: None,
                encoding,
            },
            None,
            None,
            line,
        );
        self.types.insert(
            key.clone(),
            TypeDef {
                fields: vec![size_field, data_field],
                instances: Vec::new(),
                params: Vec::new(),
                is_union: false,
            },
        );
        Ok(key)
    }

    fn parse_struct_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'struct'
        let (name, line) = self.expect_ident("a struct name")?;
        self.check_name(&name, line, "struct")?;
        let qualified = self.qualified_name(&name);
        if self.types.contains_key(&qualified) || self.enums.contains_key(&qualified) {
            return Err(err(line, format!("duplicate type name '{qualified}'")));
        }
        self.claim_type_name(&name, line)?;
        if qualified != name {
            self.claim_type_name(&qualified, line)?;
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
        // Optional single inheritance: 'struct Child : Parent { ... }'
        // prepends the parent's fields.
        let parent: Option<String> = if self.eat_sym(":") {
            let (pname, _, _) = self.parse_type_ref()?;
            Some(pname)
        } else {
            None
        };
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
        self.attr_transform = None;
        self.skip_all_attributes()?;
        if let Some(f) = self.attr_transform.take() {
            self.transforms.insert(qualified.clone(), f);
        }
        self.expect_sym(";", "after the struct definition")?;
        let (fields, instances) = match &parent {
            Some(p) => {
                let key = self.find_type_key(p).ok_or_else(|| {
                    err(line, format!("parent struct '{p}' of '{name}' must be defined before '{name}' in this hexpat subset"))
                })?;
                let pdef = self.types.get(&key).expect("find_type_key checked").clone();
                let mut all = pdef.fields.clone();
                all.extend(fields);
                (all, pdef.instances.clone())
            }
            None => (fields, Vec::new()),
        };
        self.type_order.push(qualified.clone());
        self.types.insert(
            qualified,
            TypeDef {
                fields,
                instances,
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
            self.skip_all_attributes()?;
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
        self.skip_all_attributes()?;
        self.expect_sym(";", &format!("after the anonymous {kind} declaration"))?;
        Ok(())
    }

    fn parse_union_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'union'
        let (name, line) = self.expect_ident("a union name")?;
        self.check_name(&name, line, "union")?;
        let qualified = self.qualified_name(&name);
        if self.types.contains_key(&qualified) || self.enums.contains_key(&qualified) {
            return Err(err(line, format!("duplicate type name '{qualified}'")));
        }
        self.claim_type_name(&name, line)?;
        if qualified != name {
            self.claim_type_name(&qualified, line)?;
        }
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
        self.attr_transform = None;
        self.skip_all_attributes()?;
        if let Some(f) = self.attr_transform.take() {
            self.transforms.insert(qualified.clone(), f);
        }
        self.expect_sym(";", "after the union definition")?;
        if fields.is_empty() {
            return Err(err(
                line,
                format!("union '{name}' must declare at least one member"),
            ));
        }
        self.type_order.push(qualified.clone());
        self.types.insert(
            qualified,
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
        let qualified = self.qualified_name(&name);
        if self.types.contains_key(&qualified) || self.enums.contains_key(&qualified) {
            return Err(err(line, format!("duplicate type name '{qualified}'")));
        }
        self.claim_type_name(&name, line)?;
        if qualified != name {
            self.claim_type_name(&qualified, line)?;
        }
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
        let result = self.parse_bitfield_body(qualified.clone());
        self.depth -= 1;
        let fields = result?;
        self.expect_sym("}", "to close the bitfield body")?;
        self.attr_transform = None;
        self.skip_all_attributes()?;
        if let Some(f) = self.attr_transform.take() {
            self.transforms.insert(qualified.clone(), f);
        }
        self.expect_sym(";", "after the bitfield definition")?;
        if fields.is_empty() {
            return Err(err(
                line,
                format!("bitfield '{name}' must declare at least one field"),
            ));
        }
        self.type_order.push(qualified.clone());
        self.types.insert(
            qualified,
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
                self.skip_all_attributes()?;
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

    /// Integer primitive a user type resolves to as an enum underlying
    /// type, with its endianness when the type itself carries one:
    /// another enum's primitive, a `[[transform("fn")]]` type whose
    /// transform function returns an integer-typed local/parameter, a
    /// wrapper struct/union with a single unconditional integer field,
    /// or a byte-aligned bitfield. `None` when the name is not a known
    /// user type or none of those shapes apply.
    ///
    /// Note the encoded size is not honoured for transform types: an
    /// enum over a transform type (RAR's variable-length `vint`) decodes
    /// as the transform *value's* fixed-width integer, not by running
    /// the transform over the variable-length encoding.
    fn user_type_integer_prim(&self, base: &str) -> Option<(Prim, Option<Endian>)> {
        let ultimate = self.alias_ultimate(base).unwrap_or_else(|| base.to_string());
        if let Some(key) = self.find_enum_key(&ultimate) {
            let def = self.enums.get(&key)?;
            return Some((def.prim, Some(def.endian)));
        }
        let key = self.find_type_key(&ultimate)?;
        let def = self.types.get(&key)?;
        // Transform type: infer the integer type from the transform fn.
        let transform_fn = self
            .transforms
            .get(&key)
            .or_else(|| self.transforms.get(&ultimate))
            .or_else(|| {
                self.transforms
                    .iter()
                    .find(|(k, _)| k.ends_with(&format!("::{ultimate}")))
                    .map(|(_, v)| v)
            });
        if let Some(fn_name) = transform_fn {
            let fn_def = self
                .fns
                .get(fn_name)
                .or_else(|| {
                    self.fns
                        .iter()
                        .find(|(k, _)| k.ends_with(&format!("::{fn_name}")))
                        .map(|(_, v)| v)
                });
            if let Some(prim) = fn_def.and_then(|d| self.transform_return_prim(d)) {
                return Some((prim, None));
            }
        }
        // Wrapper struct/union: a single unconditional integer field.
        let plain_int = |f: &FieldSpec| -> Option<(Prim, Endian)> {
            if f.count.is_some()
                || f.condition.is_some()
                || f.repeat_count.is_some()
                || f.repeat_eos
                || f.repeat_until.is_some()
                || f.repeat_while.is_some()
                || f.place.is_some()
                || f.pointer.is_some()
            {
                return None;
            }
            match &f.kind {
                Kind::Prim(p @ (Prim::UInt(_) | Prim::Int(_)), e) => Some((*p, *e)),
                Kind::Prim(Prim::Bool, e) => Some((Prim::Bool, *e)),
                _ => None,
            }
        };
        let ints: Vec<(Prim, Endian)> = def.fields.iter().filter_map(plain_int).collect();
        let decodable = def
            .fields
            .iter()
            .filter(|f| {
                !matches!(
                    f.kind,
                    Kind::VarDecl { .. }
                        | Kind::VarAssign { .. }
                        | Kind::Seek(_)
                        | Kind::FnCall(_)
                )
            })
            .count();
        if ints.len() == 1 && decodable == 1 {
            let (prim, endian) = ints[0];
            return Some((prim, Some(endian)));
        }
        // Byte-aligned bitfield (all members are bit slices).
        if !def.fields.is_empty()
            && def.fields.iter().all(|f| matches!(f.kind, Kind::Bits(..)))
        {
            let total: usize = def
                .fields
                .iter()
                .map(|f| match f.kind {
                    Kind::Bits(bits, _, _) => bits,
                    _ => 0,
                })
                .sum();
            if total > 0 && total % 8 == 0 && total <= 128 {
                return Some((Prim::UInt(total / 8), None));
            }
        }
        None
    }

    /// Integer primitive a transform function returns, from its
    /// `return` statement: a returned local/parameter declared with an
    /// integer type, or a `Type(expr)` cast. `None` otherwise.
    fn transform_return_prim(&self, def: &FnDef) -> Option<Prim> {
        let int_prim = |ty_name: &str, line: usize| -> Option<Prim> {
            let ty_name = ty_name
                .strip_prefix("le")
                .or_else(|| ty_name.strip_prefix("be"))
                .unwrap_or(ty_name);
            match self.classify_named(ty_name.trim(), line).ok()?.0 {
                TyInfo::Prim(p @ (Prim::UInt(_) | Prim::Int(_))) => Some(p),
                TyInfo::Bool => Some(Prim::Bool),
                TyInfo::Char(elem) => Some(Prim::UInt(elem as usize)),
                _ => None,
            }
        };
        let segments = split_fn_segments(&def.body);
        for (idx, seg) in segments.iter().enumerate() {
            if seg.first().and_then(|t| t.ident()) != Some("return") || seg.len() < 2 {
                continue;
            }
            let rest = &seg[1..];
            // 'return Type(expr);' cast form.
            if rest.len() >= 3 && rest[1].is_sym("(") {
                let mut ty_name = String::new();
                for t in &rest[..1] {
                    ty_name.push_str(&t.text());
                }
                if let Some(p) = int_prim(&ty_name, seg[1].line) {
                    return Some(p);
                }
            }
            // 'return name;' with name a parameter or earlier local.
            if rest.len() == 1 {
                if let Some(name) = rest[0].ident() {
                    for param in &def.params {
                        if param.name == name {
                            if let Some(p) = int_prim(&param.ty_name, rest[0].line) {
                                return Some(p);
                            }
                        }
                    }
                    for prev in &segments[..idx] {
                        let Some((assign_at, _op)) = find_assign_op(prev) else {
                            continue;
                        };
                        if assign_at == 0 {
                            continue;
                        }
                        let lhs = &prev[..assign_at];
                        let Some(name_idx) =
                            lhs.iter().rposition(|t| t.ident().is_some())
                        else {
                            continue;
                        };
                        if lhs[name_idx].ident() == Some(name) {
                            let ty_name = fn_decl_ty_name(&lhs[..name_idx]);
                            if let Some(p) = int_prim(&ty_name, prev[0].line) {
                                return Some(p);
                            }
                        }
                    }
                }
            }
            return None;
        }
        None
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
            TyInfo::User(_) => match self.user_type_integer_prim(&base) {
                Some((prim, type_endian)) => Ok((
                    prim,
                    explicit_endian
                        .or(alias_endian)
                        .or(type_endian)
                        .unwrap_or(self.endian),
                )),
                None => Err(err(
                    line,
                    format!(
                        "enum underlying type '{base}' must be a built-in integer type or a user type resolving to one (a single-integer-field wrapper, a byte-aligned bitfield, another enum, or a transform type returning an integer); '{base}' does not resolve to an integer type (user types must be defined before the enum)"
                    ),
                )),
            },
            TyInfo::RawBytes(_, _) => Err(err(
                line,
                format!("enum underlying type '{base}' must be a built-in integer type"),
            )),
        }
    }

    fn parse_enum_def(&mut self) -> Result<(), TemplateError> {
        self.bump(); // 'enum'
        let (name, line) = self.expect_ident("an enum name")?;
        self.check_name(&name, line, "enum")?;
        let qualified = self.qualified_name(&name);
        if self.types.contains_key(&qualified) || self.enums.contains_key(&qualified) {
            return Err(err(line, format!("duplicate type name '{qualified}'")));
        }
        self.claim_type_name(&name, line)?;
        if qualified != name {
            self.claim_type_name(&qualified, line)?;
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
            self.skip_all_attributes()?;
            let mut ranged_next: Option<i128> = None;
            let value = if self.eat_sym("=") {
                let raw_toks = self.collect_until(&[",", "}"])?;
                if raw_toks.is_empty() {
                    return Err(err(
                        member_line,
                        format!("expected a value after '=' for enum member '{member}'"),
                    ));
                }
                // A trailing '[[attribute]]' on the member is not part of the value.
                let toks: Vec<Token> = match raw_toks.iter().position(|t| t.is_sym("[")) {
                    Some(p) if raw_toks.get(p + 1).is_some_and(|t| t.is_sym("[")) => {
                        raw_toks[..p].to_vec()
                    }
                    _ => raw_toks,
                };
                if toks.is_empty() {
                    return Err(err(
                        member_line,
                        format!("expected a value after '=' for enum member '{member}'"),
                    ));
                }
                // Enum range 'A = lo ... hi' (or 'lo..hi'): every value in
                // the range carries this member's label; numbering
                // continues after hi.
                let range_at = toks.iter().position(|t| t.is_sym("...")).map(|p| (p, 1))
                    .or_else(|| {
                        toks.windows(2)
                            .position(|w| w[0].is_sym(".") && w[1].is_sym("."))
                            .map(|p| (p, 2))
                    });
                if let Some((pos, dots)) = range_at {
                    let lo_src = self.tokens_to_src(&toks[..pos], Some((&name, &labels)))?;
                    let lo_expr = self.parse_expr_src(&lo_src, member_line, "enum range start")?;
                    let lo = eval_const_expr(&lo_expr, member_line)?;
                    let hi_src = self.tokens_to_src(&toks[pos + dots..], Some((&name, &labels)))?;
                    let hi_expr = self.parse_expr_src(&hi_src, member_line, "enum range end")?;
                    let hi = eval_const_expr(&hi_expr, member_line)?;
                    if hi < lo {
                        return Err(err(
                            member_line,
                            format!("enum range for '{member}' is empty ({lo} > {hi})"),
                        ));
                    }
                    if hi - lo > 65536 {
                        return Err(err(
                            member_line,
                            format!("enum range for '{member}' is too large ({lo}..={hi})"),
                        ));
                    }
                    for v in lo..=hi {
                        labels.insert(v, member.clone());
                    }
                    ranged_next = Some(
                        hi.checked_add(1)
                            .ok_or_else(|| err(member_line, "enum value overflow"))?,
                    );
                    lo
                } else {
                    let src = self.tokens_to_src(&toks, Some((&name, &labels)))?;
                    let expr = self.parse_expr_src(&src, member_line, "enum value")?;
                    eval_const_expr(&expr, member_line)?
                }
            } else {
                next_value
            };
            if let Some(nv) = ranged_next {
                next_value = nv;
            } else {
                labels.insert(value, member);
                next_value = value
                    .checked_add(1)
                    .ok_or_else(|| err(member_line, "enum value overflow"))?;
            }
            self.skip_all_attributes()?;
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
        self.skip_all_attributes()?;
        self.expect_sym(";", "after the enum definition")?;
        self.enums.insert(
            qualified,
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
    fn fixup_kind(
        &self,
        kind: &mut Kind,
        enum_labels: &mut Option<HashMap<i128, String>>,
        line: usize,
    ) -> Result<(), TemplateError> {
        let Kind::User(name) = kind.clone() else {
            return Ok(());
        };
        if let Some(key) = self.find_enum_key(&name) {
            let def = self.enums.get(&key).expect("find_enum_key checked").clone();
            *kind = Kind::Prim(def.prim, def.endian);
            *enum_labels = Some(def.labels);
            return Ok(());
        }
        if let Some(key) = self.find_type_key(&name) {
            *kind = Kind::User(key);
            return Ok(());
        }
        Err(err(line, format!("unknown type '{name}'")))
    }

    /// Transform function name of a user type, resolving aliases and
    /// qualified spellings (mirrors the enum-base lookup below).
    fn transform_fn_for_type(&self, type_name: &str) -> Option<String> {
        let ultimate = self
            .alias_ultimate(type_name)
            .unwrap_or_else(|| type_name.to_string());
        let key = self.find_type_key(&ultimate)?;
        self.transforms
            .get(&key)
            .or_else(|| self.transforms.get(&ultimate))
            .or_else(|| {
                self.transforms
                    .iter()
                    .find(|(k, _)| k.ends_with(&format!("::{ultimate}")))
                    .map(|(_, v)| v)
            })
            .cloned()
    }

    fn fixup_fields(&self, specs: &mut [FieldSpec]) -> Result<(), TemplateError> {
        for spec in specs.iter_mut() {
            self.fixup_kind(&mut spec.kind, &mut spec.enum_labels, spec.line)?;
            if let Kind::User(type_name) = &spec.kind {
                if spec.transform.is_none() {
                    spec.transform = self.transform_fn_for_type(type_name);
                }
            }
            if let Some(pointee) = &mut spec.pointer {
                self.fixup_kind(&mut pointee.kind, &mut pointee.enum_labels, pointee.line)?;
            }
            if let Kind::ForIn { body, .. } = &mut spec.kind {
                self.fixup_fields(body)?;
            }
            if let Kind::PatternLoop { init, step, body, .. } = &mut spec.kind {
                self.fixup_fields(init)?;
                self.fixup_fields(step)?;
                self.fixup_fields(body)?;
            }
        }
        Ok(())
    }
}

/// Map an assignment-operator symbol to its [`AssignOp`], if any.
fn assign_op_of(sym: &str) -> Option<AssignOp> {
    match sym {
        "=" => Some(AssignOp::Set),
        "+=" => Some(AssignOp::Add),
        "-=" => Some(AssignOp::Sub),
        "*=" => Some(AssignOp::Mul),
        "/=" => Some(AssignOp::Div),
        "%=" => Some(AssignOp::Mod),
        "&=" => Some(AssignOp::BitAnd),
        "|=" => Some(AssignOp::BitOr),
        "^=" => Some(AssignOp::BitXor),
        "<<=" => Some(AssignOp::Shl),
        ">>=" => Some(AssignOp::Shr),
        _ => None,
    }
}

/// Split a fn body token stream into ';'-terminated segments at depth 0.
fn split_fn_segments(body: &[Token]) -> Vec<Vec<Token>> {
    let mut segments: Vec<Vec<Token>> = Vec::new();
    let mut cur: Vec<Token> = Vec::new();
    let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
    for t in body {
        match &t.kind {
            TokKind::Sym(s) if s == "(" => p += 1,
            TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
            TokKind::Sym(s) if s == "[" => b += 1,
            TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
            TokKind::Sym(s) if s == "{" => br += 1,
            TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
            TokKind::Sym(s) if s == ";" && p == 0 && b == 0 && br == 0 => {
                segments.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(t.clone());
    }
    if !cur.is_empty() {
        segments.push(cur);
    }
    segments
}

/// Index and operator of the first assignment operator at depth 0 in a
/// statement segment, if any.
fn find_assign_op(seg: &[Token]) -> Option<(usize, AssignOp)> {
    let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
    for (idx, t) in seg.iter().enumerate() {
        match &t.kind {
            TokKind::Sym(s) if s == "(" => p += 1,
            TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
            TokKind::Sym(s) if s == "[" => b += 1,
            TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
            TokKind::Sym(s) if s == "{" => br += 1,
            TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
            TokKind::Sym(s) if p == 0 && b == 0 && br == 0 => {
                if let Some(op) = assign_op_of(s) {
                    return Some((idx, op));
                }
            }
            _ => {}
        }
    }
    None
}

/// Split tokens at top-level occurrences of any of 'seps' (depth 0).
fn split_top_level(toks: &[Token], seps: &[&str]) -> Vec<Vec<Token>> {
    let mut parts: Vec<Vec<Token>> = Vec::new();
    let mut cur: Vec<Token> = Vec::new();
    let (mut p, mut b, mut br) = (0i32, 0i32, 0i32);
    for t in toks {
        match &t.kind {
            TokKind::Sym(s) if s == "(" => p += 1,
            TokKind::Sym(s) if s == ")" => p = (p - 1).max(0),
            TokKind::Sym(s) if s == "[" => b += 1,
            TokKind::Sym(s) if s == "]" => b = (b - 1).max(0),
            TokKind::Sym(s) if s == "{" => br += 1,
            TokKind::Sym(s) if s == "}" => br = (br - 1).max(0),
            TokKind::Sym(s) if p == 0 && b == 0 && br == 0 && seps.contains(&s.as_str()) => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(t.clone());
    }
    parts.push(cur);
    parts
}

/// Whether tokens are exactly an assignment path ('name', 'a.b.c',
/// 'arr[i].b'): token-only check used for side-effect detection.
fn lhs_is_path(toks: &[Token]) -> bool {
    if toks.first().and_then(|t| t.ident()).is_none() {
        return false;
    }
    let mut i = 1usize;
    while i < toks.len() {
        if toks[i].is_sym(".") && toks.get(i + 1).and_then(|t| t.ident()).is_some() {
            i += 2;
        } else if toks[i].is_sym("[") {
            let mut depth = 0i32;
            let mut close = None;
            for j in i..toks.len() {
                if toks[j].is_sym("[") {
                    depth += 1;
                } else if toks[j].is_sym("]") {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(j);
                        break;
                    }
                }
            }
            match close {
                Some(close) => i = close + 1,
                None => return false,
            }
        } else {
            return false;
        }
    }
    true
}

/// Declared type name from the tokens before a declarator name, dropping
/// 'ref'/'const'/'static'/'mutable' qualifiers.
fn fn_decl_ty_name(toks: &[Token]) -> String {
    let mut ty_name = String::new();
    for t in toks {
        if matches!(t.ident(), Some("ref" | "const" | "static" | "mutable")) {
            continue;
        }
        ty_name.push_str(&t.text());
    }
    ty_name
}

/// If a segment is exactly a call 'a::b::c(args)', its qualified callee.
fn leading_call_qual(seg: &[Token]) -> Option<String> {
    let mut segs: Vec<String> = vec![seg.first()?.ident()?.to_string()];
    let mut i = 1usize;
    while seg.get(i).is_some_and(|t| t.is_sym("::"))
        && seg.get(i + 1).and_then(|t| t.ident()).is_some()
    {
        segs.push(seg[i + 1].ident().unwrap().to_string());
        i += 2;
    }
    if seg.get(i).is_some_and(|t| t.is_sym("(")) {
        Some(segs.join("::"))
    } else {
        None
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
        repeat_while: None,
        condition,
        size: None,
        pos: None,
        io: None,
        type_params: Vec::new(),
        contents: None,
        enum_labels: None,
        valid: None,
        place: None,
        overlay: false,
        transform: None,
        pointer: None,
        line,
    }
}

/// Index of the ')' matching the '(' at `open`, if any.
fn find_close_paren(toks: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for idx in open..toks.len() {
        if toks[idx].is_sym("(") {
            depth += 1;
        } else if toks[idx].is_sym(")") {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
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
    // Transform fns are invoked from the evaluator, not from pattern
    // text: make sure they are compiled at runtime when they need it.
    let transform_fns: Vec<String> = parser.transforms.values().cloned().collect();
    for fname in transform_fns {
        let Some((q, def)) = parser
            .fns
            .iter()
            .find(|(k, _)| *k == &fname)
            .or_else(|| {
                parser
                    .fns
                    .iter()
                    .find(|(k, _)| k.rsplit("::").next() == Some(fname.as_str()))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
        else {
            continue;
        };
        if parser.fn_is_side_effectful(&q, &def) {
            // A fn that fails to compile keeps the old (struct) behavior.
            let _ = parser.compile_fn_body(&q, &def, 0);
            if q != fname {
                if let Some(body) = parser.compiled_fns.borrow().get(&q).cloned() {
                    parser.compiled_fns.borrow_mut().entry(fname).or_insert(body);
                }
            }
        }
    }
    let endian = parser.template_endian.unwrap_or(Endian::Little);
    let compiled_fns = parser.compiled_fns.borrow().clone();
    let mut template = Template::from_parts(
        None,
        endian,
        root,
        Vec::new(),
        parser.types,
        compiled_fns,
    );
    template.set_outer_names_visible(true);
    Ok(template)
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
    fn placed_view_failure_does_not_stop_the_scope() {
        let data = [0x11u8, 0x22, 0x33];
        fn top<'a>(tree: &'a crate::template::TemplateTree, name: &str) -> &'a FieldNode {
            tree.fields.iter().find(|f| f.name == name).unwrap()
        }
        // Placement past EOF fails inside the placed view, but the view
        // restores the cursor, so the next field still decodes.
        let src = "struct Inner { u8 x; };
u8 a;
Inner p @ 0x10;
u8 b;
";
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert_eq!(top(&tree, "a").value, Some(TemplateValue::UInt(0x11)));
        assert!(top(&tree, "p").error.is_some());
        assert_eq!(top(&tree, "b").value, Some(TemplateValue::UInt(0x22)));
        assert_eq!(tree.consumed, 2);
        // An inner expression error inside a placed view behaves the same.
        let src = "struct Inner2 { u8 arr[missing]; };
u8 a;
Inner2 p @ 0;
u8 b;
";
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(top(&tree, "p").error.is_some());
        assert_eq!(top(&tree, "b").value, Some(TemplateValue::UInt(0x22)));
    }

    #[test]
    fn try_catch_and_anonymous_match_arm_declarations() {
        // try { } catch { } decodes the try body fields.
        let src = "struct S { try { u8 a; } catch {} u8 b; };\nS s;\n";
        let tree = parse_hexpat(src).unwrap().apply(&[0x11, 0x22]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields.len(), 1);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").value, Some(TemplateValue::UInt(0x11)));
        assert_eq!(field(s, "b").value, Some(TemplateValue::UInt(0x22)));
        // Anonymous inline declaration in a match arm (RAR style).
        let src = "enum T : u8 { A = 1, B = 2 };\nstruct Inner { u8 x; };\nstruct Outer { T t; match (t) { (T::A): Inner [[inline]]; } };\nOuter o;\n";
        let tree = parse_hexpat(src).unwrap().apply(&[1, 0xAA]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let o = &tree.fields[0];
        let inner = o
            .children
            .iter()
            .find(|c| c.name == "_inner")
            .unwrap_or_else(|| panic!("no _inner in {:?}", names(o)));
        assert_eq!(field(inner, "x").value, Some(TemplateValue::UInt(0xAA)));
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
    fn transform_type_field_values_use_transform_fn() {
        let src = "\nstruct vint {\n    u8 data[while(std::mem::read_unsigned($, 1) & 0x80 != 0)];\n    u8 last;\n} [[sealed, transform(\"vint_value\")]];\n\nfn vint_value(vint vi) {\n    u64 value = 0;\n    u8 i = 0;\n    for (i = 0, i < sizeof(vi.data), i = i + 1) {\n        value |= (vi.data[i] & 0x7F) << (i * 7);\n    }\n    value |= vi.last << (i * 7);\n    return value;\n};\n\nstruct S {\n    vint size;\n    u8 arr[size];\n};\nS s;\n";
        // One-byte vint (3) then three bytes.
        let tree = parse_hexpat(src).unwrap().apply(&[0x03, 0xAA, 0xBB, 0xCC]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(s.len, 4);
        let arr = field(s, "arr");
        assert_eq!(names(arr), vec!["arr[0]", "arr[1]", "arr[2]"]);
        assert_eq!(field(arr, "arr[2]").value, Some(TemplateValue::UInt(0xCC)));
        // Multi-byte vint 0x82 0x01 -> 130.
        let mut data = vec![0x82u8, 0x01];
        data.extend(std::iter::repeat(0x55u8).take(130));
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.fields[0].len, 132);
        assert_eq!(field(&tree.fields[0], "arr").children.len(), 130);
    }

    #[test]
    fn enum_base_resolves_alias_wrapper_transform_and_enum() {
        // Alias to a single-integer-field wrapper struct.
        let src = r##"
struct Wrap { u16 v; };
using AliasWrap = Wrap;
enum E : AliasWrap { A = 0x1234 };
struct S { E e; };
S s;
"##;
        let tree = parse_hexpat(src).unwrap().apply(&[0x34, 0x12]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let e = field(&tree.fields[0], "e");
        assert_eq!(e.len, 2);
        assert_eq!(e.value, Some(TemplateValue::UInt(0x1234)));
        assert_eq!(e.enum_label.as_deref(), Some("A"));

        // Transform type (varint-style): the enum decodes as the
        // transform function's return-value width (u64 here), the
        // documented approximation for variable-length encodings.
        let src2 = r##"
struct vint2 {
    u8 data[while (std::mem::read_unsigned($, 1) & 0x80 != 0)];
    u8 last;
} [[sealed, transform("vint2_value")]];
fn vint2_value(vint2 vi) {
    u64 value = 0;
    return value;
};
enum E2 : vint2 { One = 1, Two = 2 };
E2 e;
"##;
        let mut data = vec![2u8];
        data.extend_from_slice(&[0u8; 7]);
        let tree2 = parse_hexpat(src2).unwrap().apply(&data);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        let e2 = &tree2.fields[0];
        assert_eq!(e2.len, 8);
        assert_eq!(e2.value, Some(TemplateValue::UInt(2)));
        assert_eq!(e2.enum_label.as_deref(), Some("Two"));

        // Another enum as the underlying type.
        let src3 = "enum Base : u8 { X = 3 };
enum Derived : Base { Y = 3 };
Derived d;
";
        let tree3 = parse_hexpat(src3).unwrap().apply(&[3]);
        assert!(tree3.errors.is_empty(), "{:?}", tree3.errors);
        assert_eq!(tree3.fields[0].enum_label.as_deref(), Some("Y"));

        // A multi-field struct does not resolve to an integer type.
        let bad = "struct Pair { u8 a; u8 b; };
enum E : Pair { A = 1 };
";
        let err = parse_hexpat(bad).unwrap_err();
        assert!(
            err.message.contains("does not resolve to an integer type"),
            "{err}"
        );
        // An unknown type still fails with a clear message.
        let bad2 = "enum E : Nope { A = 1 };
";
        let err2 = parse_hexpat(bad2).unwrap_err();
        assert!(
            err2.message.contains("must be a built-in integer type or a user type"),
            "{err2}"
        );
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

        let bad = parse_hexpat(
            "#pragma bitfield_order sideways
bitfield B { a : 3; };
",
        )
        .unwrap_err();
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
        let zero = parse_hexpat(
            "bitfield B { a : 0; };
",
        )
        .unwrap_err();
        assert!(zero.message.contains("1..=64"), "{}", zero.message);
        let wide = parse_hexpat(
            "struct S { u32 x : 99; };
",
        )
        .unwrap_err();
        assert!(wide.message.contains("1..=64"), "{}", wide.message);
        let too_wide = parse_hexpat(
            "struct S { u8 x : 12; };
",
        )
        .unwrap_err();
        assert!(
            too_wide.message.contains("exceeds the width"),
            "{}",
            too_wide.message
        );
        let dup = parse_hexpat(
            "bitfield B { a : 3; a : 2; };
",
        )
        .unwrap_err();
        assert!(dup.message.contains("duplicate"), "{}", dup.message);
        let empty = parse_hexpat(
            "bitfield B { };
",
        )
        .unwrap_err();
        assert!(
            empty.message.contains("at least one field"),
            "{}",
            empty.message
        );
        let empty_union = parse_hexpat(
            "union U { };
",
        )
        .unwrap_err();
        assert!(
            empty_union.message.contains("at least one member"),
            "{}",
            empty_union.message
        );
    }

    fn hexpat_test_dir(tag: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("hhd-hexpat-test-{}-{tag}", std::process::id()));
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
        std::fs::write(
            &a,
            "#include \"b.hexpat\"
",
        )
        .unwrap();
        std::fs::write(
            base.join("b.hexpat"),
            "#include \"a.hexpat\"
",
        )
        .unwrap();
        let err = parse_hexpat_from_file(&a).unwrap_err();
        assert!(err.message.contains("cycle"), "{}", err.message);
        assert_eq!(err.line, 1);

        // Including the same header twice outside a cycle is skipped.
        std::fs::write(
            base.join("common.hexpat"),
            "struct P { u8 v; };
",
        )
        .unwrap();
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
        assert_eq!(
            field(&tree.fields[0], "v").value,
            Some(TemplateValue::UInt(42))
        );

        // A missing include names the resolved path.
        let missing_root = base.join("missing.hexpat");
        std::fs::write(
            &missing_root,
            "#include \"nope.hexpat\"
",
        )
        .unwrap();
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
        // Top-level placements advance the cursor past the placed field.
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
        // The placed member is a view: the cursor stays after 'off'.
        assert_eq!(field(holder, "tail").offset, 4);
        assert_eq!(field(holder, "tail").value, Some(TemplateValue::UInt(0x99)));
        assert_eq!(holder.len, 5);
    }

    #[test]
    fn placement_on_struct_array_and_padding() {
        let src = "struct Point { u8 x; u8 y; };\n Point p @ 2;\n u16 arr[2] @ 6;\n padding[2] @ 10;\n u8 after;\n";
        let data = [
            0xE0, 0xE1, 0x11, 0x22, 0xE4, 0xE5, 0x44, 0x33, 0x66, 0x55, 0xC0, 0xC1, 0x5A,
        ];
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
        // A failed placed view does not stop the scope (ImHex isolates
        // pattern errors): c decodes right after a.
        assert_eq!(tree.fields.len(), 3, "c must still be decoded");
        let b = &tree.fields[1];
        assert_eq!(b.name, "b");
        assert_eq!(b.offset, 0x40);
        assert_eq!(b.len, 0);
        assert!(b.error.as_deref().is_some_and(|e| e.contains("out of bounds")), "{:?}", b.error);
        let c = &tree.fields[2];
        assert_eq!(c.name, "c");
        assert_eq!(c.offset, 1);
        assert_eq!(c.value, Some(TemplateValue::UInt(2)));
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);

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
        assert_eq!(names(deref), vec!["arr[0]", "arr[1]", "arr[2]"]);
        assert_eq!(
            deref.children[0].value,
            Some(TemplateValue::UInt(0x11223344))
        );
        assert_eq!(
            deref.children[2].value,
            Some(TemplateValue::UInt(0x99AABBCC))
        );
    }

    #[test]
    fn pointer_bad_target_errors_the_child_not_the_pointer() {
        let tree = parse_hexpat("u16 *p : u32;\n")
            .unwrap()
            .apply(&[0xFF, 0, 0, 0]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let p = &tree.fields[0];
        assert_eq!(p.value, Some(TemplateValue::UInt(255)));
        assert!(p.error.is_none());
        let deref = field(p, "*p");
        assert_eq!(deref.offset, 255);
        assert!(
            deref
                .error
                .as_deref()
                .is_some_and(|e| e.contains("out of bounds")),
            "{:?}",
            deref.error
        );

        // A negative signed storage value errors the child as well.
        let tree = parse_hexpat("u16 *p : s16;\n")
            .unwrap()
            .apply(&[0xFF, 0xFF]);
        let p = &tree.fields[0];
        assert_eq!(p.value, Some(TemplateValue::Int(-1)));
        let deref = field(p, "*p");
        assert!(
            deref
                .error
                .as_deref()
                .is_some_and(|e| e.contains("negative")),
            "{:?}",
            deref.error
        );
    }

    #[test]
    fn dollar_is_the_current_offset() {
        let src = "u32 hdr;\n u8 data[$];\n u8 one @ $;\n u8 two @ $ + 2;\n";
        let data = [
            0x44, 0x33, 0x22, 0x11, 10, 11, 12, 13, 0xA8, 0xEE, 0xEE, 0xB1,
        ];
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

        // $[...] reads a byte at $ + offset (here: the count is byte 0).
        let tree2 = parse_hexpat("u8 x[$[0]];\n").unwrap().apply(&[2u8, 9, 8]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert_eq!(tree2.fields[0].children.len(), 2);
    }

    #[test]
    fn using_alias_for_primitive_struct_and_enum() {
        let src = "using MyU32 = u32;\n using Word = MyU32;\n using BE16 = be u16;\n struct Point { u8 x; u8 y; };\n using P2 = Point;\n enum Mode : u8 { Off = 0, On = 1 };\n using Kind = Mode;\n struct Rec { Word a; MyU32 b; BE16 c; P2 p; Kind k; };\n Rec r;\n";
        let data = [
            0x78, 0x56, 0x34, 0x12, 0xEF, 0xBE, 0x00, 0x00, 0x12, 0x34, 0x41, 0x42, 0x01,
        ];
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
    fn parent_parent_chains_in_nested_and_repeated_scopes() {
        // Three levels up from a repeated element: parent is the
        // enclosing L2 scope, parent.parent the L1 scope and
        // parent.parent.parent the root scope.
        let src = r##"
struct L3 {
    u8 v;
    if (parent.parent.parent.root_marker == 9) { u8 hit; }
    if (parent.mid_tag == 5) { u8 hit_mid; }
};
struct L2 { u8 mid_tag; L3 items[2]; };
struct L1 { L2 l2; };
u8 root_marker;
L1 l1;
"##;
        let data = [9, 5, 1, 0xA0, 0xA1, 2, 0xB0, 0xB1];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let text = format!("{:?}", tree);
        for needle in ["hit", "hit_mid"] {
            assert!(text.matches(needle).count() >= 2, "{text}");
        }
    }

    #[test]
    fn deferred_constructs_fail_with_clear_errors() {
        // Pointers and placement are supported now (dedicated tests
        // above); the snippets they used to reject must parse.
        assert!(parse_hexpat("struct S { u8 *p; };\nS s;\n").is_ok());
        assert!(parse_hexpat("struct S { u8 x; };\nS s @ 0x0;\n").is_ok());

        // Unions are supported now; an empty one is invalid, not deferred.
        let union = parse_hexpat(
            "union U { };
",
        )
        .unwrap_err();
        assert!(union.message.contains("union"), "{}", union.message);
        assert!(parse_hexpat(
            "union U { u8 a; };
U u;
"
        )
        .is_ok());

        // Built-in <std/...> system includes are provided by the subset.
        assert!(parse_hexpat(
            "#include <std/mem.pat>
u8 x;
"
        )
        .is_ok());
        let include = parse_hexpat(
            "#include <no_such_dir/thing.pat>
u8 x;
",
        )
        .unwrap_err();
        assert_eq!(include.line, 1);
        assert!(include.message.contains("#include"), "{}", include.message);
        assert!(include.message.contains("system"), "{}", include.message);

        let include_str = parse_hexpat(
            "#include \"other.hexpat\"
u8 x;
",
        )
        .unwrap_err();
        assert_eq!(include_str.line, 1);
        assert!(
            include_str.message.contains("parse_hexpat_from_file"),
            "{}",
            include_str.message
        );

        let bitfield = parse_hexpat(
            "struct S { float flags : 3; };
S s;
",
        )
        .unwrap_err();
        assert!(
            bitfield.message.contains("bit slices"),
            "{}",
            bitfield.message
        );

        let std_name = parse_hexpat(
            "struct S { u8 x[std::mem::nope()]; };
S s;
",
        )
        .unwrap_err();
        assert!(
            std_name.message.contains("not supported"),
            "{}",
            std_name.message
        );
    }

    #[test]
    fn import_attributes_and_defines() {
        let src = r##"
#pragma endian little
#include <std/mem>
import std.mem;
import type.time;
#define MAGIC 0x2C
#define TWICE(v) ((v) + (v))
using Word = u32 [[format("x")]];
struct S {
  u8 tag [[comment("t")]];
  if (tag == MAGIC) { u8 pair[TWICE(2)]; }
  padding[2] [[color("FF0000")]];
  Word w;
} [[static]];
S s;
"##;
        let data = [0x2C, 1, 2, 3, 4, 0, 0, 5, 0, 0, 0];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 11);
        let s = &tree.fields[0];
        assert_eq!(names(s), vec!["tag", "pair", "_pad_1", "w"]);
        let pair = field(s, "pair");
        assert_eq!(pair.children.len(), 4);
        assert_eq!(pair.children[3].value, Some(TemplateValue::UInt(4)));
        assert_eq!(field(s, "w").value, Some(TemplateValue::UInt(5)));
    }

    #[test]
    fn fn_inlining_locals_namespaces_and_control_flow() {
        let src = r##"
struct H { u8 count; };
fn PairSize(H h) { u32 n = h.count * 2; return n + 1; }
namespace util { fn Triple(u32 v) { return v * 3; } }
struct S { H h; u8 data[PairSize(h)]; u8 more[util::Triple(1)]; };
S s;
"##;
        let data = [2u8, 10, 11, 12, 13, 14, 20, 21, 22];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 9);
        let s = &tree.fields[0];
        assert_eq!(field(s, "data").children.len(), 5);
        assert_eq!(field(s, "more").children.len(), 3);
        assert_eq!(field(s, "more").children[2].value, Some(TemplateValue::UInt(22)));

        // Control flow now executes through the runtime fn body: the
        // early return wins for argument 1, the final return for 0.
        let src2 = "fn Bad(u8 v) { if (v) return 1; return 0; }\nstruct S { u8 d[Bad(1)]; u8 e[Bad(0)]; };\nS s;\n";
        let tree2 = parse_hexpat(src2).unwrap().apply(&[42u8]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        let s2 = &tree2.fields[0];
        assert_eq!(field(s2, "d").children.len(), 1);
        assert_eq!(field(s2, "e").children.len(), 0);
        assert_eq!(tree2.consumed, 1);
    }

    #[test]
    fn match_inheritance_and_namespaced_types() {
        let src = r##"
struct Base { u8 tag; u32 size; };
struct Small : Base { u8 extra; };
struct Big : Base { u16 a; u16 b; };
namespace ns { struct Inner { u8 v; }; enum Kind : u8 { One = 1 }; }
struct S {
  u8 kind;
  match (kind) {
    (1): Small s;
    (2 | 3): Big b;
    (_): u8 other;
  }
  ns::Inner inner;
  if (kind == ns::Kind::One) { u8 flagged; }
};
S s;
"##;
        let tpl = parse_hexpat(src).unwrap();
        let data1 = [1u8, 9, 1, 0, 0, 0, 7, 8, 6];
        let tree1 = tpl.apply(&data1);
        assert!(tree1.errors.is_empty(), "{:?}", tree1.errors);
        let s1 = &tree1.fields[0];
        assert_eq!(names(s1), vec!["kind", "s", "inner", "flagged"]);
        let small = field(s1, "s");
        assert_eq!(names(small), vec!["tag", "size", "extra"]);
        assert_eq!(field(small, "extra").value, Some(TemplateValue::UInt(7)));
        let data3 = [3u8, 9, 1, 0, 0, 0, 1, 2, 3, 4, 8];
        let tree3 = tpl.apply(&data3);
        assert!(tree3.errors.is_empty(), "{:?}", tree3.errors);
        let s3 = &tree3.fields[0];
        assert_eq!(names(s3), vec!["kind", "b", "inner"]);
        assert_eq!(field(field(s3, "b"), "a").value, Some(TemplateValue::UInt(0x0201)));
        let tree9 = tpl.apply(&[9u8, 42, 8]);
        assert!(tree9.errors.is_empty(), "{:?}", tree9.errors);
        let s9 = &tree9.fields[0];
        assert_eq!(names(s9), vec!["kind", "other", "inner"]);
        assert_eq!(field(s9, "other").value, Some(TemplateValue::UInt(42)));
    }

    #[test]
    fn enum_ranges_and_unsized_arrays() {
        let src = r##"
enum E : u8 { A = 0 ... 2, B, C = 0x10 };
struct S { E e; char name[]; u8 rest[]; };
S s;
"##;
        let tpl = parse_hexpat(src).unwrap();
        let tree = tpl.apply(&[2u8, b'a', b'b', 0, 9, 8, 7]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 7);
        let s = &tree.fields[0];
        let e = field(s, "e");
        assert_eq!(e.enum_label.as_deref(), Some("A"));
        assert_eq!(field(s, "name").value, Some(TemplateValue::Str("ab".to_string())));
        let rest = field(s, "rest");
        assert_eq!(rest.children.len(), 3);
        assert_eq!(rest.children[2].value, Some(TemplateValue::UInt(7)));
        let tree2 = tpl.apply(&[3u8, 0]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        let e2 = field(&tree2.fields[0], "e");
        assert_eq!(e2.enum_label.as_deref(), Some("B"));
    }

    #[test]
    fn while_arrays_peek_and_std_math() {
        let src = r##"
struct S {
  u8 head[std::math::pow(2, 2)];
  u8 blocks[while (std::mem::read_unsigned($, 1) != 0xFF)];
  u8 term;
  u8 peeked[std::math::min(2, 3)];
  char sig[std::mem::read_unsigned($, 1)];
};
S s;
"##;
        // The peeked count byte (3) is itself the first sig byte.
        let data = [1u8, 2, 3, 4, 10, 20, 0xFF, 7, 8, 3, b'x', b'y'];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 12);
        let s = &tree.fields[0];
        assert_eq!(field(s, "head").children.len(), 4);
        let blocks = field(s, "blocks");
        assert_eq!(blocks.children.len(), 2);
        assert_eq!(blocks.children[0].value, Some(TemplateValue::UInt(10)));
        assert_eq!(field(s, "term").value, Some(TemplateValue::UInt(0xFF)));
        assert_eq!(field(s, "peeked").children.len(), 2);
        assert_eq!(field(s, "sig").value, Some(TemplateValue::Str("\u{3}xy".to_string())));
        let src2 = "struct S { u8 rest[while (!std::mem::eof())]; };\nS s;\n";
        let tree2 = parse_hexpat(src2).unwrap().apply(&[5u8, 6, 7]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert_eq!(field(&tree2.fields[0], "rest").children.len(), 3);
        let src3 = "struct S { u8 a; u8 b[$[$] == 0xBB ? 1 : 0]; u8 c[addressof(a) == 0 ? 1 : 0]; };\nS s;\n";
        let tree3 = parse_hexpat(src3).unwrap().apply(&[0xAAu8, 0xBB, 5, 6]);
        assert!(tree3.errors.is_empty(), "{:?}", tree3.errors);
        let s3 = &tree3.fields[0];
        assert_eq!(field(s3, "b").children[0].value, Some(TemplateValue::UInt(0xBB)));
        assert_eq!(field(s3, "c").children[0].value, Some(TemplateValue::UInt(5)));
    }

    #[test]
    fn sizeof_user_type_and_no_unique_address_overlay() {
        let src = r##"
struct Fixed { u32 a; u16 b; };
struct S {
  u8 all[std::mem::size()] [[no_unique_address, hidden]];
  Fixed f;
  padding[sizeof(Fixed) - 4];
  u8 tail;
};
S s;
"##;
        let data = [1u8, 0, 0, 0, 2, 0, 0, 0, 9];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 9);
        let s = &tree.fields[0];
        assert_eq!(field(s, "all").children.len(), 9);
        let f = field(s, "f");
        assert_eq!(f.offset, 0);
        assert_eq!(field(f, "a").value, Some(TemplateValue::UInt(1)));
        assert_eq!(field(s, "tail").value, Some(TemplateValue::UInt(9)));
    }

    #[test]
    fn break_guard_skips_rest_of_struct() {
        let src = "struct S { u8 id; if (id == 0x3B) break; u8 rest; };\nS s;\n";
        let tpl = parse_hexpat(src).unwrap();
        let stopped = tpl.apply(&[0x3Bu8]);
        assert!(stopped.errors.is_empty(), "{:?}", stopped.errors);
        assert_eq!(names(&stopped.fields[0]), vec!["id"]);
        assert_eq!(stopped.consumed, 1);
        let full = tpl.apply(&[1u8, 7]);
        assert!(full.errors.is_empty(), "{:?}", full.errors);
        assert_eq!(names(&full.fields[0]), vec!["id", "rest"]);
        assert_eq!(field(&full.fields[0], "rest").value, Some(TemplateValue::UInt(7)));
    }

    #[test]
    fn scoped_builtin_and_generic_types() {
        let src = r##"
struct S {
  type::Magic<"GIF"> magic;
  type::time32_t when;
  type::Size<u32> sz;
  type::GUID guid;
};
S s;
"##;
        let mut data = Vec::new();
        data.extend_from_slice(b"GIF");
        data.extend_from_slice(&1000u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&[0xA0u8; 16]);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 27);
        let s = &tree.fields[0];
        assert_eq!(
            field(s, "magic").value,
            Some(TemplateValue::Bytes(b"GIF".to_vec()))
        );
        assert_eq!(field(s, "when").value, Some(TemplateValue::UInt(1000)));
        assert_eq!(field(s, "sz").value, Some(TemplateValue::UInt(1)));
        assert_eq!(field(s, "guid").len, 16);
    }

    #[test]
    fn dos_time_and_date_structs_decode_and_support_member_access() {
        // 0x4A21 = 09:17:02 (seconds stored in two-second units), 0x58CF =
        // 2024-06-15 (year is a 1980 offset, as in the ImHex type module).
        let src = r#"
struct S {
    type::DOSTime t;
    type::DOSDate d;
    u8 check[d.month + t.hours];
};
S s;
"#;
        let mut data = vec![0x21u8, 0x4A, 0xCF, 0x58];
        data.extend_from_slice(&[0xAA; 15]);
        let tree = parse_hexpat(&src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        let t = field(s, "t");
        assert_eq!(t.len, 2);
        assert_eq!(field(t, "seconds").value, Some(TemplateValue::UInt(1)));
        assert_eq!(field(t, "minutes").value, Some(TemplateValue::UInt(17)));
        assert_eq!(field(t, "hours").value, Some(TemplateValue::UInt(9)));
        let d = field(s, "d");
        assert_eq!(d.len, 2);
        assert_eq!(field(d, "day").value, Some(TemplateValue::UInt(15)));
        assert_eq!(field(d, "month").value, Some(TemplateValue::UInt(6)));
        assert_eq!(field(d, "year").value, Some(TemplateValue::UInt(44)));
        // Member values feed expressions: 6 months + 9 hours = 15 bytes.
        assert_eq!(field(s, "check").children.len(), 15);
        assert_eq!(tree.consumed, data.len() as u64);
    }

    #[test]
    fn dos_date_bit_packing_matches_the_documented_layout() {
        // Raw samples 0x4A21 / 0x7C1F: as a time the first is 09:17:02 (the
        // seconds field counts two-second units); as a date the second is
        // day 31, month 0 (unset) and year 62, i.e. the packing is exact
        // even for a value that is not a valid calendar date.
        let time = parse_hexpat("type::DOSTime t;")
            .unwrap()
            .apply(&[0x21, 0x4A]);
        assert!(time.errors.is_empty(), "{:?}", time.errors);
        let t = &time.fields[0];
        assert_eq!(field(t, "seconds").value, Some(TemplateValue::UInt(1)));
        assert_eq!(field(t, "minutes").value, Some(TemplateValue::UInt(17)));
        assert_eq!(field(t, "hours").value, Some(TemplateValue::UInt(9)));
        let date = parse_hexpat("type::DOSDate d;")
            .unwrap()
            .apply(&[0x1F, 0x7C]);
        assert!(date.errors.is_empty(), "{:?}", date.errors);
        let d = &date.fields[0];
        assert_eq!(field(d, "day").value, Some(TemplateValue::UInt(31)));
        assert_eq!(field(d, "month").value, Some(TemplateValue::UInt(0)));
        assert_eq!(field(d, "year").value, Some(TemplateValue::UInt(62)));
    }

    #[test]
    fn dos_datetime_pairs_time_then_date_and_uses_std_time_spelling() {
        let src = r#"
struct P {
    std::time::DOSDateTime dt;
    u8 tail[sizeof(type::DOSTime)];
};
P p;
"#;
        let data = [0x21u8, 0x4A, 0xCF, 0x58, 0xEE, 0xEE];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let p = &tree.fields[0];
        let dt = field(p, "dt");
        assert_eq!(dt.len, 4);
        assert_eq!(field(dt, "time").offset, 0);
        assert_eq!(field(dt, "date").offset, 2);
        assert_eq!(
            field(field(dt, "time"), "hours").value,
            Some(TemplateValue::UInt(9))
        );
        assert_eq!(
            field(field(dt, "date"), "year").value,
            Some(TemplateValue::UInt(44))
        );
        assert_eq!(field(p, "tail").children.len(), 2);
    }

    #[test]
    fn call_statements_ignored_but_unknown_assignment_is_an_error() {
        // 'std::error(...);' stays parsed-and-ignored, but assigning to an
        // undeclared variable is a line-numbered evaluation error node.
        let src = "struct S { u8 a; std::error(\"nope\"); g = 5; u8 b; };\nS s;\n";
        let tree = parse_hexpat(src).unwrap().apply(&[1u8, 2]);
        assert_eq!(names(&tree.fields[0]), vec!["a", "g"]);
        let g = field(&tree.fields[0], "g");
        let msg = g.error.clone().expect("error node");
        assert!(msg.contains("line 1"), "{msg}");
        assert!(msg.contains("unknown variable 'g'"), "{msg}");
        assert!(
            tree.errors
                .iter()
                .any(|e| e.contains("unknown variable 'g'")),
            "{:?}",
            tree.errors
        );
    }

    #[test]
    fn unknown_assignment_and_type_mismatch_are_errors() {
        // Type-mismatched assignment (string into a u32 variable).
        let src = "struct S {\n  u8 a;\n  u32 x = 1;\n  x = \"str\";\n  u8 b;\n};\nS s;\n";
        let tree = parse_hexpat(src).unwrap().apply(&[1u8, 2]);
        let joined = tree.errors.join("\n");
        assert!(joined.contains("line 4"), "{joined}");
        assert!(joined.contains("type mismatch"), "{joined}");
        assert!(joined.contains("'x'"), "{joined}");
        // Out-of-range initializer for the declared width.
        let src = "struct S { u8 x = 300; u8 b; };\nS s;\n";
        let tree = parse_hexpat(src).unwrap().apply(&[1u8, 2]);
        let joined = tree.errors.join("\n");
        assert!(joined.contains("line 1"), "{joined}");
        assert!(joined.contains("out of range"), "{joined}");
    }

    #[test]
    fn local_variable_init_reassignment_and_auto() {
        let src = r##"
struct S {
  u8 n;
  u32 total = n * 2;
  total += 3;
  u8 data[total];
  auto next = total + 1;
  next *= 2;
  u8 more[next];
  total = 1;
  u8 last[total];
};
S s;
"##;
        let mut data = vec![2u8];
        data.extend(std::iter::repeat(0xA0u8).take(7));
        data.extend(std::iter::repeat(0xB0u8).take(16));
        data.push(0xC0);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 25);
        let s = &tree.fields[0];
        // Pure locals produce no nodes.
        assert_eq!(names(s), vec!["n", "data", "more", "last"]);
        assert_eq!(field(s, "data").children.len(), 7);
        assert_eq!(field(s, "more").children.len(), 16);
        assert_eq!(field(s, "last").children.len(), 1);
    }

    #[test]
    fn global_without_initializer_assigned_inside_struct() {
        // The wav 'paddedChunkSize' shape: a top-level declaration whose
        // name is assigned inside a struct is a global variable, not a
        // decoded field, and stays visible afterwards at the top level.
        let src = r##"
u32 padded;
struct S { u8 len; padded = len + 1; u8 data[padded]; };
S s;
u8 after[padded];
"##;
        let tree = parse_hexpat(src).unwrap().apply(&[2u8, 9, 9, 9, 8, 8, 8]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 7);
        assert_eq!(
            tree.fields
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            vec!["s", "after"]
        );
        assert_eq!(field(&tree.fields[0], "data").children.len(), 3);
        assert_eq!(tree.fields[1].children.len(), 3);
    }

    #[test]
    fn global_mutated_inside_inlined_fn() {
        // Statement-position and expression-position calls to fns that
        // assign a global: later fields see the mutated value.
        let src = r##"
u32 g;
fn setG(u8 v) { g = v * 2; }
fn setAndReturn(u8 v) { g = v + 10; return 2; }
struct S {
  u8 a;
  setG(a);
  u8 b[g];
  u8 c[setAndReturn(1)];
  u8 d[g];
};
S s;
"##;
        let mut data = vec![3u8];
        data.extend(std::iter::repeat(0x5Au8).take(19));
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 20);
        let s = &tree.fields[0];
        assert_eq!(names(s), vec!["a", "b", "c", "d"]);
        assert_eq!(field(s, "b").children.len(), 6);
        assert_eq!(field(s, "c").children.len(), 2);
        assert_eq!(field(s, "d").children.len(), 11);
    }

    #[test]
    fn fn_if_else_early_return() {
        // if/else-if/else with early returns (the has_extra_field shape):
        // the branch taken decides the array size.
        let src = r##"
fn pick(u8 v) {
  if (v == 0) return 3;
  else if (v == 1) { return 4; }
  else { return 5; }
}
struct S { u8 kind; u8 data[pick(kind)]; };
S s;
"##;
        let tpl = parse_hexpat(src).unwrap();
        for (kind, want) in [(0u8, 3usize), (1, 4), (9, 5)] {
            let mut data = vec![kind];
            data.extend(std::iter::repeat(0xABu8).take(want));
            let tree = tpl.apply(&data);
            assert!(tree.errors.is_empty(), "{:?}", tree.errors);
            assert_eq!(field(&tree.fields[0], "data").children.len(), want);
        }
        // A block-scoped branch still sees and mutates outer locals.
        let src2 = r##"
fn bump(u8 v) {
  u32 n = v;
  if (n > 2) { n += 10; } else { n += 1; }
  if (n > 12) return n;
  return 0;
}
struct S { u8 d0[bump(3)]; u8 d1[bump(1)]; };
S s;
"##;
        let data = [0xEEu8; 15];
        let tree = parse_hexpat(src2).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(field(&tree.fields[0], "d0").children.len(), 13);
        assert_eq!(field(&tree.fields[0], "d1").children.len(), 0);
    }

    #[test]
    fn fn_while_and_for_loops_with_cap() {
        // while with postfix ++ and +=, both for-loop spellings
        // (ImHex comma form and C semicolon form), and do-while.
        let src = r##"
fn sumWhile(u8 n) { u32 s = 0; u32 i = 0; while (i < n) { s += i; i++; } return s; }
fn sumFor(u8 n) { u32 s = 0; for (u32 i = 0, i < n, i += 1) { s += i; } return s; }
fn sumForC(u8 n) { u32 s = 0; for (u32 i = 0; i < n; i++) { s += i; } return s; }
fn countDo(u8 n) { u32 s = 0; u32 i = 0; do { s += 2; i += 1; } while (i < n); return s; }
struct S { u8 a[sumWhile(4)]; u8 b[sumFor(3)]; u8 c[sumForC(3)]; u8 d[countDo(2)]; };
S s;
"##;
        let tree = parse_hexpat(src).unwrap().apply(&[0xEEu8; 64]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").children.len(), 6);
        assert_eq!(field(s, "b").children.len(), 3);
        assert_eq!(field(s, "c").children.len(), 3);
        assert_eq!(field(s, "d").children.len(), 4);
        // break/continue inside a loop body.
        let src2 = r##"
fn f(u8 n) {
  u32 s = 0;
  for (u32 i = 0, i < 10, i += 1) {
    if (i == 3) continue;
    if (i == 6) break;
    s += 1;
  }
  return s + n;
}
struct S { u8 d[f(1)]; };
S s;
"##;
        let tree2 = parse_hexpat(src2).unwrap().apply(&[0xEEu8; 8]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert_eq!(field(&tree2.fields[0], "d").children.len(), 6);
        // An endless loop fails with the iteration-cap error, not a hang.
        let src3 = "fn spin(u8 v) { while (1) { } return v; }\nstruct S { u8 d[spin(1)]; };\nS s;\n";
        let tree3 = parse_hexpat(src3).unwrap().apply(&[1u8, 2]);
        let joined = tree3.errors.join("\n");
        assert!(joined.contains("loop iteration limit exceeded"), "{joined}");
        assert!(joined.contains("1000000"), "{joined}");
        assert!(joined.contains("spin"), "{joined}");
    }


    #[test]
    fn fn_body_placed_pattern_declaration() {
        // A placed local pattern inside a fn is decoded at runtime; its
        // children are readable as members of the local struct variable.
        let src = r##"
struct Rec { u16 a; u32 b; };
u8 prefix;
fn pick() {
  Rec r @ 1;
  if (r.a == 0x0201) return r.b;
  return 0;
}
u32 found = pick();
u8 check[found];
"##;
        let data = [0xAAu8, 0x01, 0x02, 0x03, 0, 0, 0];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let check = tree.fields.iter().find(|f| f.name == "check").unwrap();
        assert_eq!(check.children.len(), 3);
        assert_eq!(tree.consumed, 4);
        // A placed primitive local is decoded too.
        let src2 = r##"
fn read() { u16 w @ 2; return w; }
u32 found = read();
if (found == 0x1234) { u8 matched; }
"##;
        let tree2 = parse_hexpat(src2).unwrap().apply(&[0, 0, 0x34, 0x12]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert!(tree2.fields.iter().any(|f| f.name == "matched"));
    }

    #[test]
    fn u128_fields_decode_compare_and_stringify() {
        // 128-bit fields keep their 16 bytes in the public tree, bind as
        // wide integers for comparisons and support to_s.
        let src = r##"
u128 big;
if (big == 0x0102) { u8 matched; }
if (big.to_s() == "258") { u8 text_ok; }
"##;
        let mut data = vec![0x02u8, 0x01];
        data.extend_from_slice(&[0u8; 14]);
        data.extend_from_slice(&[0xAA, 0xBB]);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let big = tree.fields.iter().find(|f| f.name == "big").unwrap();
        assert_eq!(big.value, Some(TemplateValue::Bytes(data[..16].to_vec())));
        assert_eq!(big.len, 16);
        assert!(tree.fields.iter().any(|f| f.name == "matched"));
        assert!(tree.fields.iter().any(|f| f.name == "text_ok"));
        // Big-endian wide fields use the same expression value.
        let src2 = "be u128 big;\nif (big == 0x0102) { u8 matched; }\n";
        let mut be = vec![0u8; 14];
        be.extend_from_slice(&[0x01, 0x02, 0xAA]);
        let tree2 = parse_hexpat(src2).unwrap().apply(&be);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert!(tree2.fields.iter().any(|f| f.name == "matched"));
        // Arithmetic on wide values reports a clear error, not truncation.
        let src3 = "u128 big;\nif (big + 1) { u8 nope; }\n";
        let tree3 = parse_hexpat(src3).unwrap().apply(&data);
        let joined = tree3.errors.join("\n");
        assert!(joined.contains("128-bit arithmetic is not supported"), "{joined}");
    }

    #[test]
    fn pattern_level_c_loops_decode_repeated_fields() {
        // C form: the loop counter sizes body fields per iteration.
        let src = r##"
u8 n;
for (u32 i = 0; i < n; i++) { u8 item; u8 payload[i]; }
"##;
        let tree = parse_hexpat(src).unwrap().apply(&[2, 0xA0, 0xB0, 0xC0]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let items: Vec<_> = tree.fields.iter().filter(|f| f.name == "item").collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].value, Some(TemplateValue::UInt(0xA0)));
        assert_eq!(items[1].value, Some(TemplateValue::UInt(0xB0)));
        assert_eq!(items[1].offset, 2);
        let payloads: Vec<_> = tree.fields.iter().filter(|f| f.name == "payload").collect();
        assert_eq!(payloads[0].len, 0);
        assert_eq!(payloads[1].len, 1);
        assert_eq!(tree.consumed, 4);

        // ImHex comma form with += step and assignment init on a
        // variable declared before the loop.
        let src2 = r##"
u32 i = 99;
for (i = 0, i < 3, i += 1) { u8 x; }
u8 tail;
"##;
        let tree2 = parse_hexpat(src2).unwrap().apply(&[1, 2, 3, 4]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert_eq!(tree2.fields.iter().filter(|f| f.name == "x").count(), 3);
        assert_eq!(tree2.fields.iter().find(|f| f.name == "tail").unwrap().value, Some(TemplateValue::UInt(4)));

        // while: body assignments drive the condition.
        let src3 = r##"
u8 remaining = 2;
while (remaining > 0) { u8 chunk; remaining -= 1; }
u8 tail;
"##;
        let tree3 = parse_hexpat(src3).unwrap().apply(&[0xA0, 0xB0, 0xFF]);
        assert!(tree3.errors.is_empty(), "{:?}", tree3.errors);
        assert_eq!(tree3.fields.iter().filter(|f| f.name == "chunk").count(), 2);
        assert_eq!(tree3.fields.iter().find(|f| f.name == "tail").unwrap().value, Some(TemplateValue::UInt(0xFF)));

        // do-while runs the body once even when the condition is false;
        // and a loop inside a struct body works the same way.
        let src4 = r##"
struct S {
    u8 flag;
    do { u8 once; } while (flag != 0);
    for (u32 j = 0; j < 2; j++) u8 v;
};
S s;
"##;
        let tree4 = parse_hexpat(src4).unwrap().apply(&[0, 0xA0, 1, 2]);
        assert!(tree4.errors.is_empty(), "{:?}", tree4.errors);
        let s = &tree4.fields[0];
        assert_eq!(field(s, "once").value, Some(TemplateValue::UInt(0xA0)));
        assert_eq!(s.children.iter().filter(|f| f.name == "v").count(), 2);

        // The iteration cap stops an infinite loop with a clear error.
        let src5 = "while (1) {}\n";
        let tree5 = parse_hexpat(src5).unwrap().apply(&[]);
        let joined = tree5.errors.join("\n");
        assert!(joined.contains("pattern loop iteration limit exceeded"), "{joined}");
    }

    #[test]
    fn u96_fields_decode_compare_and_stringify() {
        // 96-bit fields mirror 128-bit ones: raw 12 bytes in the public
        // tree, WideInt in expressions (compare / to_s / to_i).
        let src = "u96 big;\nif (big == 0x0102) { u8 matched; }\nif (big.to_s() == \"258\") { u8 text_ok; }\nif (big.to_i() == 258) { u8 int_ok; }\n";
        let mut data = vec![0x02u8, 0x01];
        data.extend_from_slice(&[0u8; 10]);
        data.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let big = tree.fields.iter().find(|f| f.name == "big").unwrap();
        assert_eq!(big.value, Some(TemplateValue::Bytes(data[..12].to_vec())));
        assert_eq!(big.len, 12);
        assert!(tree.fields.iter().any(|f| f.name == "matched"));
        assert!(tree.fields.iter().any(|f| f.name == "text_ok"));
        assert!(tree.fields.iter().any(|f| f.name == "int_ok"));
        // Big-endian 96-bit fields use the same expression value.
        let src2 = "be u96 big;\nif (big == 0x0102) { u8 matched; }\n";
        let mut be = vec![0u8; 10];
        be.extend_from_slice(&[0x01, 0x02, 0xAA]);
        let tree2 = parse_hexpat(src2).unwrap().apply(&be);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert!(tree2.fields.iter().any(|f| f.name == "matched"));
        // Signed 96-bit fields sign-extend for equality with negatives.
        let src3 = "s96 neg;\nif (neg == -1) { u8 matched; }\n";
        let tree3 = parse_hexpat(src3).unwrap().apply(&[0xFF; 13]);
        assert!(tree3.errors.is_empty(), "{:?}", tree3.errors);
        assert!(tree3.fields.iter().any(|f| f.name == "matched"));
        // Array elements bind as wide values too (node_expr path).
        let src4 = "struct S { u96 items[1]; };\nS s;\nif (s.items[0] == 0x0102) { u8 matched; }\n";
        let tree4 = parse_hexpat(src4).unwrap().apply(&data);
        assert!(tree4.errors.is_empty(), "{:?}", tree4.errors);
        assert!(tree4.fields.iter().any(|f| f.name == "matched"));
        // Arithmetic on wide values reports a clear error, not truncation.
        let src5 = "u96 big;\nif (big + 1) { u8 nope; }\n";
        let tree5 = parse_hexpat(src5).unwrap().apply(&data);
        let joined = tree5.errors.join("\n");
        assert!(joined.contains("128-bit arithmetic is not supported"), "{joined}");
        // sizeof(u96) is 12.
        let src6 = "u8 buf[sizeof(u96)];\n";
        let tree6 = parse_hexpat(src6).unwrap().apply(&[0u8; 12]);
        assert!(tree6.errors.is_empty(), "{:?}", tree6.errors);
        assert_eq!(tree6.fields[0].len, 12);
    }

    #[test]
    fn range_for_in_loops() {
        // In fn bodies: iterate an inline array and accumulate/return.
        let src = r##"
fn sum() {
  u32 total = 0;
  for (v in [1, 2, 3]) { total += v; }
  return total;
}
fn first() {
  for (v in [4, 5, 6]) { if (v == 5) return v; }
  return 0;
}
enum Two : u8 { A = 1, B = 3 };
fn enumCount() { u32 n = 0; for (e in Two) { n += 1; } return n; }
struct S { u8 a[sum()]; u8 b[first()]; u8 c[enumCount()]; };
S s;
"##;
        let tree = parse_hexpat(src).unwrap().apply(&[0xEEu8; 64]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").children.len(), 6);
        assert_eq!(field(s, "b").children.len(), 5);
        assert_eq!(field(s, "c").children.len(), 2);
        // At pattern level: decode body fields once per array element with
        // the loop variable bound to that element.
        let src2 = r##"
u8 values[3];
for (v in values) { u8 copy[v]; }
"##;
        let tree2 = parse_hexpat(src2).unwrap().apply(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        let copies: Vec<_> = tree2.fields.iter().filter(|f| f.name == "copy").collect();
        assert_eq!(copies.len(), 3);
        assert_eq!(copies[0].children.len(), 1);
        assert_eq!(copies[1].children.len(), 2);
        assert_eq!(copies[2].children.len(), 3);
        assert_eq!(tree2.consumed, 9);
    }
    #[test]
    fn member_assignment_updates_struct_fields() {
        // 'a.b = expr;' and compound forms update the decoded struct's
        // member bindings, so later expressions see the new values.
        let src = r##"
struct Inner { u8 v; u8 w; };
struct Outer { Inner inner; };
struct S {
  Inner inner;
  Inner alt;
  inner.v = 7;
  inner.w += 2;
  alt.v += 1;
  u8 a[inner.v];
  u8 b[inner.w];
  u8 c[alt.v];
};
S s;
"##;
        // inner {1,2}, alt {3,4} -> inner.v=7, inner.w=4, alt.v=4.
        let mut data = vec![1u8, 2, 3, 4];
        data.extend(std::iter::repeat(0xCCu8).take(15));
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 19);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").children.len(), 7);
        assert_eq!(field(s, "b").children.len(), 4);
        assert_eq!(field(s, "c").children.len(), 4);
        // Nested member chains assignment.
        let src2 = "struct Inner { u8 v; };\nstruct Outer { Inner inner; };\nstruct S { Outer o; o.inner.v = 5; u8 d[o.inner.v]; };\nS s;\n";
        let tree2 = parse_hexpat(src2).unwrap().apply(&[9u8, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE]);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert_eq!(field(&tree2.fields[0], "d").children.len(), 5);
        // Member assignment inside a runtime fn (struct parameter).
        let src3 = r##"
struct Inner { u8 v; };
fn bump(Inner x) { x.v += 1; return x.v; }
struct S { Inner inner; u8 d[bump(inner)]; };
S s;
"##;
        let tree3 = parse_hexpat(src3).unwrap().apply(&[2u8, 0xEE, 0xEE, 0xEE]);
        assert!(tree3.errors.is_empty(), "{:?}", tree3.errors);
        assert_eq!(field(&tree3.fields[0], "d").children.len(), 3);
        // Unknown member assignment is a line-numbered evaluation error.
        let src4 = "struct Inner { u8 v; };\nstruct S { Inner inner; inner.nope = 1; u8 d; };\nS s;\n";
        let tree4 = parse_hexpat(src4).unwrap().apply(&[1u8, 2]);
        let joined = tree4.errors.join("\n");
        assert!(joined.contains("unknown member 'nope'"), "{joined}");
    }

    #[test]
    fn element_assignment_updates_arrays() {
        // 'arr[i] = expr;' / compound forms on a repeated field and on
        // struct-array elements ('items[i].n += ...').
        let src = r##"
struct Item { u8 n; };
struct S {
  u8 counts[3];
  counts[1] = 5;
  counts[0] += 2;
  Item items[2];
  items[1].n += 10;
  u8 a[counts[1]];
  u8 b[counts[0]];
  u8 c[items[1].n];
};
S s;
"##;
        // counts {1,2,3} -> {3,5,3}; items n {1,2} -> items[1].n = 12.
        let mut data = vec![1u8, 2, 3, 1, 2];
        data.extend(std::iter::repeat(0xDDu8).take(20));
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").children.len(), 5);
        assert_eq!(field(s, "b").children.len(), 3);
        assert_eq!(field(s, "c").children.len(), 12);
        assert_eq!(tree.consumed, 25);
        // While-arrays bind as lists too, so their elements assign/index.
        let srcw = "struct S { u8 counts[while (std::mem::read_unsigned($, 1) != 0xFF)]; counts[0] = 5; u8 term; u8 d[counts[0]]; };\nS s;\n";
        let treew = parse_hexpat(srcw).unwrap().apply(&[10u8, 20, 0xFF, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE]);
        assert!(treew.errors.is_empty(), "{:?}", treew.errors);
        assert_eq!(field(&treew.fields[0], "d").children.len(), 5);
        // Out-of-range element assignment is a clear evaluation error.
        let src2 = "struct S { u8 counts[2]; counts[9] = 1; u8 d; };\nS s;\n";
        let tree2 = parse_hexpat(src2).unwrap().apply(&[1u8, 2, 3]);
        let joined = tree2.errors.join("\n");
        assert!(joined.contains("out of range"), "{joined}");
        assert!(joined.contains("counts"), "{joined}");
    }

    #[test]
    fn find_sequence_in_range_and_siblings() {
        // find_sequence_in_range(occurrence, from, to, bytes...): the
        // occurrence-th match in [from, to), -1 when absent that often.
        // find_sequence / find_string search the whole stream.
        let src = r##"
struct S {
  u8 a[std::mem::find_sequence_in_range(0, 0, std::mem::size(), 0xAA, 0xBB)];
  u8 b[std::mem::find_sequence_in_range(1, 0, std::mem::size(), 0xAA, 0xBB)];
  u8 c[std::mem::find_sequence(0, 0x58, 0x59) == 6 ? 1 : 9];
  u8 d[std::mem::find_string_in_range(0, 0, std::mem::size(), "XY") == -1 ? 9 : 2];
  u8 e[std::mem::find_string(0, "ZZ") == -1 ? 3 : 9];
  u8 f[std::mem::find_sequence_in_range(5, 0, std::mem::size(), 0xAA, 0xBB) == -1 ? 1 : 9];
};
S s;
"##;
        // AA BB at offsets 1 and 4; "XY" at 6; "ZZ" absent.
        let mut data = vec![9u8, 0xAA, 0xBB, 7, 0xAA, 0xBB, b'X', b'Y'];
        data.extend(std::iter::repeat(0xEEu8).take(10));
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 12);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").children.len(), 1);
        assert_eq!(field(s, "b").children.len(), 4);
        assert_eq!(field(s, "c").children.len(), 1);
        assert_eq!(field(s, "d").children.len(), 2);
        assert_eq!(field(s, "e").children.len(), 3);
        assert_eq!(field(s, "f").children.len(), 1);
        // Range-limited search with the match outside the range misses.
        let src2 = "struct S { u8 a[std::mem::find_sequence_in_range(0, 2, 4, 0xAA, 0xBB) == -1 ? 2 : 9]; };\nS s;\n";
        let tree2 = parse_hexpat(src2).unwrap().apply(&data);
        assert!(tree2.errors.is_empty(), "{:?}", tree2.errors);
        assert_eq!(field(&tree2.fields[0], "a").children.len(), 2);
    }

    #[test]
    fn variable_shadowing_follows_scope_stack() {
        // A struct-local 'n' shadows the global 'n' for everything decoded
        // inside that struct (including nested Inner), and assigning it
        // does not touch the global.
        let src = r##"
u32 n = 2;
struct Inner { u8 data[n]; };
struct S {
  u32 n = 5;
  Inner inner;
  u8 after[n];
  n = 1;
  u8 tail[n];
};
S s;
u8 root_after[n];
"##;
        let tree = parse_hexpat(src).unwrap().apply(&[0xEEu8; 13]);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        assert_eq!(tree.consumed, 13);
        assert_eq!(
            tree.fields
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            vec!["s", "root_after"]
        );
        let s = &tree.fields[0];
        assert_eq!(names(s), vec!["inner", "after", "tail"]);
        assert_eq!(field(s, "inner").children[0].children.len(), 5);
        assert_eq!(field(s, "after").children.len(), 5);
        assert_eq!(field(s, "tail").children.len(), 1);
        assert_eq!(tree.fields[1].children.len(), 2);
    }

    #[test]
    fn in_variable_and_global_visible_from_fn() {
        let src = r##"
bool show in;
u16 value;
fn bumped() { return value + 1; };
struct S { if (!show) u8 a[bumped()]; };
S s @ 2;
"##;
        let data = [0x01, 0x00, 0x10, 0x20, 0x30];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        // No node for the in-variable; the global is decoded normally.
        assert_eq!(
            tree.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            vec!["value", "s"]
        );
        let s = &tree.fields[1];
        assert_eq!(s.offset, 2);
        // bumped() sees the global (1 + 1), so two bytes follow.
        let a = field(s, "a");
        assert_eq!(a.children.len(), 2);
        assert_eq!(a.children[0].value, Some(TemplateValue::UInt(0x10)));
    }

    #[test]
    fn dollar_assignment_moves_cursor_and_sizes_struct() {
        let src = "struct S { u8 a; $ = 10; u8 b; };
S s;
";
        let data = [0xAA, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xBB];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(field(s, "a").offset, 0);
        assert_eq!(field(s, "b").offset, 10);
        assert_eq!(field(s, "b").value, Some(TemplateValue::UInt(0xBB)));
        assert_eq!(s.len, 11);
    }

    #[test]
    fn branch_condition_evaluates_once_at_branch_entry() {
        // The condition uses '$', which later fields move: it must still
        // pick the branch that was true at the branch point.
        let src = "struct S { if ($[$+3] >= 0x80) { u32 hi; } else { u32 lo; } };
S s;
";
        let data = [0x00, 0x00, 0x00, 0x80, 0x11, 0x22, 0x33, 0x44];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(names(s), vec!["hi"]);
        assert_eq!(field(s, "hi").value, Some(TemplateValue::UInt(0x80000000)));
    }

    #[test]
    fn else_if_chain_arms_are_mutually_exclusive() {
        let src = "struct S { u32 n; if (n == 1) { u8 a; } else if (n == 2) { u16 b; } else { u32 c; } };
S s;
";
        let data = [2, 0, 0, 0, 0x34, 0x12, 0xEE, 0xEE];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(names(s), vec!["n", "b"]);
        assert_eq!(field(s, "b").value, Some(TemplateValue::UInt(0x1234)));
    }

    #[test]
    fn std_sized_string16_decodes_size_and_utf16_data() {
        let src = "struct S { std::string::SizedString16<u16> name; };
S s;
";
        let data = [0x02, 0x00, b'h', 0x00, b'i', 0x00];
        let tree = parse_hexpat(src).unwrap().apply(&data);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let s = &tree.fields[0];
        assert_eq!(s.type_name, "S");
        let name = field(s, "name");
        assert_eq!(name.type_name, "std::string::SizedString16<u16>");
        assert_eq!(field(name, "size").value, Some(TemplateValue::UInt(2)));
        assert_eq!(
            field(name, "data").value,
            Some(TemplateValue::Str("hi".to_string()))
        );
        assert_eq!(name.len, 6);
    }
}
