//! Declarative binary-format templates: a small line-oriented DSL (Kaitai-inspired)
//! plus a cursor-based evaluator that turns a byte slice into a field tree.
//! Parsing and decoding live entirely in the backend; frontends only render the
//! resulting field tree if they choose to.

use crate::expr::{
    is_truthy, parse_expr, AssignOp, AssignTarget, Env, Expr, FnBody, IoSnapshot, PlacedDecl,
    value_items, StructVal, Value as ExprValue, VarType,
};
use crate::inspector::Endian;
use std::collections::HashMap;
use std::fmt;

/// A scalar or byte-string value decoded for a field.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplateValue {
    UInt(u64),
    Int(i64),
    Float(f64),
    Bytes(Vec<u8>),
    /// Decoded text of a `str` field (see `StrEnc` for the conversion).
    Str(String),
}

/// One decoded field. Arrays have a node for the whole array plus one child
/// node per element; user types have one child node per field of the struct.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldNode {
    pub name: String,
    pub type_name: String,
    pub offset: u64,
    pub len: u64,
    pub value: Option<TemplateValue>,
    pub children: Vec<FieldNode>,
    pub error: Option<String>,
    /// Label of the matching `enums:` entry for integer fields, if any.
    pub enum_label: Option<String>,
}

/// Result of applying a template to a byte slice.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateTree {
    pub fields: Vec<FieldNode>,
    /// Bytes consumed by successfully decoded fields at the top level.
    pub consumed: u64,
    /// Human-readable messages for scopes that stopped early (out of bounds).
    pub errors: Vec<String>,
}

/// A parse-time error, carrying the 1-based source line where possible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for TemplateError {}

// -- parsed representation -------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prim {
    UInt(usize),
    Int(usize),
    Float(usize),
    /// Kaitai bool: one byte, decoded as UInt(0|1) to keep the public
    /// TemplateValue API unchanged.
    Bool,
}

impl Prim {
    fn size(self) -> usize {
        match self {
            Self::UInt(n) | Self::Int(n) | Self::Float(n) => n,
            Self::Bool => 1,
        }
    }
    fn is_uint(self) -> bool {
        matches!(self, Self::UInt(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Count {
    Literal(u64),
    Field(String),
    /// Full expression, produced only by the `.ksy` compiler.
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StrEnc {
    Utf8,
    Ascii,
    Latin1,
    Utf16Le,
    Utf16Be,
    /// An encoding we do not convert; bytes are decoded as lossy UTF-8 and
    /// the original name is kept for the node's type name.
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    Prim(Prim, Endian),
    Bytes {
        count: Option<Count>,
        terminator: Option<u8>,
    },
    Str {
        size: Option<Count>,
        terminator: Option<u8>,
        encoding: StrEnc,
    },
    User(String),
    /// Kaitai `type: b1`..`b64`: a bit-sized unsigned integer. The bool
    /// is signed (sign-extend), used by .hexpat bitfield/slice fields.
    Bits(usize, Endian, bool),
    /// .hexpat variable declaration ('Type name [= expr];') inside a
    /// scope: binds a mutable variable in Env and produces no field
    /// node. 'init' None stores the type's default value.
    VarDecl {
        ty: VarType,
        init: Option<Expr>,
    },
    /// .hexpat assignment statement ('name op= expr;', 'a.b op= expr;',
    /// 'arr[i] op= expr;'; Set for plain '=').
    VarAssign {
        target: AssignTarget,
        op: AssignOp,
        expr: Expr,
    },
    /// .hexpat '$ = expr;': move the current scope cursor to an absolute
    /// stream offset (sets a struct's used size when it jumps back/forward).
    Seek(Expr),
    /// .hexpat fn call statement: evaluates the compiled call (for its
    /// side effects) and produces no field node.
    FnCall(Expr),
    /// .hexpat `for (x in iterable) { ... }` in a pattern body: decodes
    /// the body fields once per element with `x` bound in a fresh scope.
    ForIn {
        var: String,
        iterable: Expr,
        body: Vec<FieldSpec>,
    },
    /// .hexpat C-style loop in a pattern body (`for (init; cond; step)`,
    /// the ImHex comma form, `while (cond)` and `do { ... } while (cond)`):
    /// `init`/`step` are variable-action specs (declarations, assignments,
    /// `++`/`--`, calls) executed in a loop scope that stays live across
    /// iterations; the body decodes in a fresh scope per iteration (like
    /// ForIn). `cond` None means always true (C `for (;;)`).
    PatternLoop {
        init: Vec<FieldSpec>,
        cond: Option<Expr>,
        step: Vec<FieldSpec>,
        body: Vec<FieldSpec>,
        do_while: bool,
    },
    /// Kaitai instance `value:`: a lazily-resolved expression.
    Value(Expr),
    /// An instance whose expression could not be compiled; shows an error
    /// node without failing the rest of the template.
    Unsupported(String),
    /// Kaitai `type: {switch-on: ..., cases: ...}`: pick a user type at
    /// evaluation time from the value of `on`.
    Switch {
        on: Expr,
        arms: Vec<SwitchArm>,
    },
}

/// One `cases:` arm of a switch type. `key: None` is the `_:` default arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SwitchArm {
    pub(crate) key: Option<CaseKey>,
    pub(crate) type_name: String,
    /// Positional type arguments of a user-type arm (KS type-name(args)).
    pub(crate) params: Vec<Expr>,
    /// Primitive switch targets (true: u2) decode directly, no user type.
    pub(crate) prim: Option<(Prim, Endian)>,
    /// `str`/`strz` switch targets: (encoding, terminator if strz).
    pub(crate) str_target: Option<(StrEnc, Option<u8>)>,
    /// `bytes` switch target (sized by the field's `size:`, else to limit).
    pub(crate) bytes_target: bool,
    /// `bN` switch targets: (bit count, bit endianness).
    pub(crate) bits_target: Option<(usize, Endian)>,
}

/// One positional parameter of a user type (KS params: id/type). The size
/// is the declared primitive size when known, for _sizeof(param).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParamDef {
    pub(crate) name: String,
    pub(crate) size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CaseKey {
    Int(i128),
    Str(String),
}

/// Expected value of a `.ksy` `valid:` check.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ValidValue {
    Int(i128),
    Float(f64),
    Str(String),
}

/// A compiled `.ksy` `valid:` check: an exact value or a numeric range.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ValidCheck {
    Exact(ValidValue),
    Range {
        min: Option<ValidValue>,
        max: Option<ValidValue>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FieldSpec {
    pub(crate) name: String,
    /// Expression as written in the template, e.g. "u1[4]" or "f8le".
    pub(crate) type_name: String,
    pub(crate) kind: Kind,
    /// Present for `T[n]` arrays (not for `bytes[n]`, whose count is in Kind).
    pub(crate) count: Option<Count>,
    /// `.ksy` `repeat: expr` on str/bytes: number of elements to decode.
    pub(crate) repeat_count: Option<Count>,
    /// `.ksy` `repeat: eos`: consume until out of bounds.
    pub(crate) repeat_eos: bool,
    /// `.ksy` `repeat: until <expr>`: stop after the element where the
    /// expression is true.
    pub(crate) repeat_until: Option<Expr>,
    /// .hexpat `T name[while (cond)]`: decode elements while the condition
    /// (evaluated before each element, `_io.pos` at the element start,
    /// `_index` its 0-based position) is true.
    pub(crate) repeat_while: Option<Expr>,
    /// `.ksy` `if:`: skip the field entirely when false.
    pub(crate) condition: Option<Expr>,
    /// `.ksy` `size:` on a user type: bound its substream to this many bytes.
    pub(crate) size: Option<Count>,
    /// `.ksy` instance `pos:`: position relative to the instance's stream
    /// (`io:` if given, else the current substream `_io`); the enclosing
    /// scope's cursor does not advance.
    pub(crate) pos: Option<Expr>,
    /// `.ksy` instance `io:`: stream handle source (`chunk.data._io`,
    /// `_root._io`, ...), resolved against the decoded tree at eval time.
    pub(crate) io: Option<String>,
    /// .ksy type arguments: type: foo(bar, baz), evaluated in the caller
    /// scope and bound to the callee params: names inside the type.
    pub(crate) type_params: Vec<Expr>,
    /// `.ksy` `contents:`: expected raw bytes for this field.
    pub(crate) contents: Option<Vec<u8>>,
    /// `.ksy` `enum:`, resolved to a value-to-label map at compile time.
    pub(crate) enum_labels: Option<HashMap<i128, String>>,
    /// `.ksy` `valid:` for integer, float and str fields.
    pub(crate) valid: Option<ValidCheck>,
    /// .hexpat `@ expr` placement: seek to (current stream base + value)
    /// before decoding this field; the scope cursor continues after the
    /// decoded bytes. None for sequential fields.
    pub(crate) place: Option<Expr>,
    /// .hexpat `[[no_unique_address]]`: decode at the current offset but
    /// restore the scope cursor afterwards (overlay/visualizer fields).
    pub(crate) overlay: bool,
    /// .hexpat `[[transform("fn")]]` type: expressions see the decoded
    /// struct through this function's return value (e.g. RAR's vint).
    pub(crate) transform: Option<String>,
    /// .hexpat pointer declarator (`Type *name : PtrType @ expr;`): a
    /// prototype spec of the pointee. This field's kind is the integer
    /// pointer-storage type; its decoded value is the stored target
    /// offset, and evaluation appends one dereferenced child node
    /// (`*name`) decoded at (stream base + stored value).
    pub(crate) pointer: Option<Box<FieldSpec>>,
    pub(crate) line: usize,
}

#[derive(Debug, Default)]
struct Scope {
    specs: Vec<FieldSpec>,
    /// Kaitai instances, lazily resolved in the same scope (see EvalCtx).
    instances: Vec<FieldSpec>,
    /// Every field name, mapped to whether it is a plain unsigned integer
    /// (the only kind usable as an array count).
    uint_names: HashMap<String, bool>,
}

impl Scope {
    fn add(&mut self, spec: FieldSpec) {
        let is_uint = spec.count.is_none()
            && spec.repeat_count.is_none()
            && matches!(spec.kind, Kind::Prim(p, _) if p.is_uint());
        self.uint_names.insert(spec.name.clone(), is_uint);
        self.specs.push(spec);
    }
}

#[derive(Debug)]
struct UserType {
    name: String,
    scope: Scope,
}

/// Fields and instances of one user type.
#[derive(Debug, Clone, Default)]
pub(crate) struct TypeDef {
    pub(crate) fields: Vec<FieldSpec>,
    pub(crate) instances: Vec<FieldSpec>,
    /// Positional params: of this type, in declaration order.
    pub(crate) params: Vec<ParamDef>,
    /// .hexpat union: every member decodes at the same offset and the
    /// type's size is the maximum member size. False for structs.
    pub(crate) is_union: bool,
}

/// A parsed template, ready to be applied to any byte slice.
#[derive(Debug, Clone)]
pub struct Template {
    id: Option<String>,
    endian: Endian,
    fields: Vec<FieldSpec>,
    instances: Vec<FieldSpec>,
    types: HashMap<String, TypeDef>,
    /// Compiled .hexpat fn bodies for '_call_fn(...)', keyed by the
    /// call-site name. Empty for the DSL and .ksy front-ends.
    fns: HashMap<String, std::rc::Rc<FnBody>>,
    /// .hexpat: plain names resolve through enclosing scopes' fields.
    outer_names_visible: bool,
}

impl Template {
    /// Informational template id from `meta: id:`, if present.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Endianness used by fields without an explicit suffix (little by default).
    pub fn endian(&self) -> Endian {
        self.endian
    }

    /// Crate-internal constructor for front-ends that compile their own
    /// field list (the `.ksy` compiler). The public API stays unchanged.
    /// User-type definitions, for merging imported .ksy templates.
    pub(crate) fn type_defs(&self) -> HashMap<String, TypeDef> {
        self.types.clone()
    }

    /// This document's root seq+instances as a user type, for `meta.imports`
    /// (importing `dos_datetime` makes `dos_datetime` itself usable as a type).
    pub(crate) fn root_def(&self) -> TypeDef {
        TypeDef {
            fields: self.fields.clone(),
            instances: self.instances.clone(),
            params: Vec::new(),
            is_union: false,
        }
    }

    pub(crate) fn from_parts(
        id: Option<String>,
        endian: Endian,
        fields: Vec<FieldSpec>,
        instances: Vec<FieldSpec>,
        types: HashMap<String, TypeDef>,
        fns: HashMap<String, std::rc::Rc<FnBody>>,
    ) -> Self {
        Self {
            id,
            endian,
            fields,
            instances,
            types,
            fns,
            outer_names_visible: false,
        }
    }

    /// Mark the template as .hexpat (globals visible by plain name).
    pub(crate) fn set_outer_names_visible(&mut self, visible: bool) {
        self.outer_names_visible = visible;
    }

    /// Decode `data` from offset 0. Failures keep the fields decoded so far
    /// and stop the affected scope; no field ever indexes out of bounds.
    pub fn apply(&self, data: &[u8]) -> TemplateTree {
        let previous_ctx = FN_DECODE_CTX.with(|slot| {
            slot.borrow_mut().replace((
                std::rc::Rc::new(self.types.clone()),
                std::rc::Rc::from(data),
            ))
        });
        let mut env = Env::new(data.len() as u64);
        env.set_data(data);
        env.set_outer_names_visible(self.outer_names_visible);
        for (name, body) in &self.fns {
            env.register_fn(name, body.clone());
        }
        let mut stack = EvalCtx::default();
        let limit = data.len() as u64;
        let (mut fields, consumed, failure) = eval_scope(
            &self.fields,
            &self.instances,
            data,
            0,
            limit,
            &mut env,
            &self.types,
            &mut stack,
        );
        // Final lazy flush: evaluate instances whose dependencies only
        // exist now that the whole tree is bound (e.g. ELF's `_root.header`
        // references from inside the header itself).
        flush_deferred(&mut env, data, &self.types, &mut stack, &mut fields, true);
        let errors = failure
            .map(|(name, msg)| format!("{name}: {msg}"))
            .into_iter()
            .collect();
        FN_DECODE_CTX.with(|slot| *slot.borrow_mut() = previous_ctx);
        TemplateTree {
            fields,
            consumed,
            errors,
        }
    }
}

fn parse_err(line: usize, msg: impl Into<String>) -> TemplateError {
    TemplateError {
        line,
        message: msg.into(),
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn indent_of(s: &str) -> usize {
    s.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 2 } else { 1 })
        .sum()
}

fn parse_count(token: &str, line: usize) -> Result<Count, TemplateError> {
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(parse_err(
                line,
                format!("invalid hexadecimal count '{token}'"),
            ));
        }
        u64::from_str_radix(hex, 16)
            .map(Count::Literal)
            .map_err(|_| parse_err(line, format!("count '{token}' is too large")))
    } else if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
        token
            .parse::<u64>()
            .map(Count::Literal)
            .map_err(|_| parse_err(line, format!("count '{token}' is too large")))
    } else if is_ident(token) {
        Ok(Count::Field(token.to_string()))
    } else {
        // Covers negative literals like `[-1]` and malformed expressions.
        Err(parse_err(line, format!("invalid array count '{token}'")))
    }
}

fn split_array_expr(expr: &str, line: usize) -> Result<(&str, Option<Count>), TemplateError> {
    match expr.find('[') {
        None => Ok((expr, None)),
        Some(open) => {
            if !expr.ends_with(']')
                || expr[..open].contains(']')
                || expr[open + 1..expr.len() - 1].contains('[')
            {
                return Err(parse_err(
                    line,
                    format!("malformed type expression '{expr}'"),
                ));
            }
            let base = &expr[..open];
            let count = &expr[open + 1..expr.len() - 1];
            if base.is_empty() || count.is_empty() {
                return Err(parse_err(
                    line,
                    format!("malformed type expression '{expr}'"),
                ));
            }
            Ok((base, Some(parse_count(count, line)?)))
        }
    }
}

fn parse_prim(base: &str, line: usize, default: Endian) -> Result<Option<Kind>, TemplateError> {
    let first = base.as_bytes().first().copied();
    if !matches!(first, Some(b'u' | b's' | b'f')) {
        return Ok(None);
    }
    let rest = &base[1..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        // Names like "frame" or "settings" merely start with a primitive
        // letter; without a size digit they are user-defined types.
        return Ok(None);
    }
    let size: usize = digits
        .parse()
        .map_err(|_| parse_err(line, format!("unknown type '{base}'")))?;
    if !matches!(size, 1 | 2 | 4 | 8) {
        return Err(parse_err(line, format!("unknown type '{base}'")));
    }
    let suffix = &rest[digits.len()..];
    let endian = match suffix {
        "" => default,
        "le" => Endian::Little,
        "be" => Endian::Big,
        _ => return Err(parse_err(line, format!("unknown type '{base}'"))),
    };
    let prim = match first {
        Some(b'u') => Prim::UInt(size),
        Some(b's') => Prim::Int(size),
        Some(b'f') if size == 4 || size == 8 => Prim::Float(size),
        _ => return Err(parse_err(line, format!("unknown type '{base}'"))),
    };
    if size == 1 && !suffix.is_empty() {
        return Err(parse_err(line, format!("type '{base}' has no endianness")));
    }
    Ok(Some(Kind::Prim(prim, endian)))
}

fn parse_field(
    text: &str,
    line: usize,
    default_endian: Endian,
    scope: &Scope,
) -> Result<FieldSpec, TemplateError> {
    let body = text
        .strip_prefix('-')
        .ok_or_else(|| parse_err(line, format!("field must start with '-': '{text}'")))?;
    if !body.is_ascii() {
        return Err(parse_err(line, "template lines must be ASCII"));
    }
    let mut parts = body.split_whitespace();
    let expr = parts
        .next()
        .ok_or_else(|| parse_err(line, format!("field is missing a type: '{text}'")))?;
    let name = parts
        .next()
        .ok_or_else(|| parse_err(line, format!("field is missing a name: '{text}'")))?;
    if parts.next().is_some() {
        return Err(parse_err(line, format!("malformed field line: '{text}'")));
    }
    if !is_ident(name) {
        return Err(parse_err(line, format!("invalid field name '{name}'")));
    }
    if scope.uint_names.contains_key(name) {
        return Err(parse_err(
            line,
            format!("duplicate field name '{name}' in this scope"),
        ));
    }

    let (base, count) = split_array_expr(expr, line)?;
    if let Some(Count::Field(reference)) = &count {
        match scope.uint_names.get(reference) {
            None => {
                return Err(parse_err(
                    line,
                    format!("array count references unknown field '{reference}'"),
                ))
            }
            Some(false) => {
                return Err(parse_err(
                    line,
                    format!("array count field '{reference}' is not an unsigned integer"),
                ))
            }
            Some(true) => {}
        }
    }
    let kind = if base == "bytes" {
        Kind::Bytes {
            count: Some(
                count
                    .clone()
                    .ok_or_else(|| parse_err(line, "bytes requires a count: use bytes[n]"))?,
            ),
            terminator: None,
        }
    } else {
        parse_prim(base, line, default_endian)?.unwrap_or_else(|| Kind::User(base.to_string()))
    };
    let is_bytes = matches!(kind, Kind::Bytes { .. });
    Ok(FieldSpec {
        name: name.to_string(),
        type_name: expr.to_string(),
        kind,
        count: if is_bytes { None } else { count },
        repeat_count: None,
        repeat_eos: false,
        repeat_until: None,
        repeat_while: None,
        condition: None,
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
    })
}

#[derive(Debug, Clone, Copy)]
enum Ctx {
    Meta,
    Seq,
    Types,
    Type(usize),
    TypeSeq(usize),
}

#[derive(Debug, Clone, Copy)]
struct Frame {
    indent: usize,
    ctx: Ctx,
}

fn split_kv(text: &str, line: usize) -> Result<(&str, &str), TemplateError> {
    let (key, value) = text
        .split_once(':')
        .ok_or_else(|| parse_err(line, format!("expected 'key: value', found '{text}'")))?;
    Ok((key.trim(), value.trim()))
}

/// Parse the template DSL. Comments start with `#` (whole line or trailing),
/// blank lines are ignored, and nesting is 2 spaces per level (extra spaces
/// are tolerated).
pub fn parse_template(src: &str) -> Result<Template, TemplateError> {
    let mut frames: Vec<Frame> = Vec::new();
    let mut id = None;
    let mut endian = Endian::Little;
    let mut root = Scope::default();
    let mut types: Vec<UserType> = Vec::new();
    let mut type_names: HashMap<String, usize> = HashMap::new();

    for (index, raw) in src.lines().enumerate() {
        let line = index + 1;
        let before_comment = raw.split_once('#').map_or(raw, |(before, _)| before);
        let text = before_comment.trim();
        if text.is_empty() {
            continue;
        }
        if !text.is_ascii() {
            return Err(parse_err(line, "template lines must be ASCII"));
        }
        let indent = indent_of(before_comment);
        while frames.last().is_some_and(|f| indent <= f.indent) {
            frames.pop();
        }
        let ctx = frames.last().map(|f| f.ctx);
        match ctx {
            None => match text {
                "meta:" => frames.push(Frame {
                    indent,
                    ctx: Ctx::Meta,
                }),
                "seq:" => frames.push(Frame {
                    indent,
                    ctx: Ctx::Seq,
                }),
                "types:" => frames.push(Frame {
                    indent,
                    ctx: Ctx::Types,
                }),
                other => {
                    return Err(parse_err(
                        line,
                        format!("expected 'meta:', 'seq:' or 'types:', found '{other}'"),
                    ))
                }
            },
            Some(Ctx::Meta) => {
                let (key, value) = split_kv(text, line)?;
                match key {
                    "id" => {
                        if value.is_empty() {
                            return Err(parse_err(line, "meta id cannot be empty"));
                        }
                        id = Some(value.to_string());
                    }
                    "endian" => {
                        endian = match value.to_ascii_lowercase().as_str() {
                            "le" => Endian::Little,
                            "be" => Endian::Big,
                            _ => {
                                return Err(parse_err(
                                    line,
                                    format!(
                                        "invalid meta endian '{value}' (expected 'le' or 'be')"
                                    ),
                                ))
                            }
                        };
                    }
                    other => return Err(parse_err(line, format!("unknown meta key '{other}'"))),
                }
            }
            Some(Ctx::Seq) => {
                let spec = parse_field(text, line, endian, &root)?;
                root.add(spec);
            }
            Some(Ctx::Types) => {
                let name = text.strip_suffix(':').ok_or_else(|| {
                    parse_err(
                        line,
                        format!("expected type declaration 'name:', found '{text}'"),
                    )
                })?;
                if !is_ident(name) {
                    return Err(parse_err(line, format!("invalid type name '{name}'")));
                }
                if name == "bytes" {
                    return Err(parse_err(
                        line,
                        "type name 'bytes' is reserved for the raw-bytes builtin",
                    ));
                }
                if type_names.contains_key(name) {
                    return Err(parse_err(line, format!("duplicate type name '{name}'")));
                }
                type_names.insert(name.to_string(), types.len());
                types.push(UserType {
                    name: name.to_string(),
                    scope: Scope::default(),
                });
                frames.push(Frame {
                    indent,
                    ctx: Ctx::Type(types.len() - 1),
                });
            }
            Some(Ctx::Type(idx)) => {
                if text != "seq:" {
                    return Err(parse_err(
                        line,
                        format!(
                            "expected 'seq:' in type '{}', found '{text}'",
                            types[idx].name
                        ),
                    ));
                }
                frames.push(Frame {
                    indent,
                    ctx: Ctx::TypeSeq(idx),
                });
            }
            Some(Ctx::TypeSeq(idx)) => {
                let spec = parse_field(text, line, endian, &types[idx].scope)?;
                types[idx].scope.add(spec);
            }
        }
    }

    // User types may be declared after the seq that references them, so check
    // all references only once every line has been seen.
    for spec in std::iter::once(&root)
        .chain(types.iter().map(|t| &t.scope))
        .flat_map(|scope| scope.specs.iter())
    {
        if let Kind::User(name) = &spec.kind {
            if !type_names.contains_key(name) {
                return Err(parse_err(spec.line, format!("unknown type '{name}'")));
            }
        }
    }

    Ok(Template {
        id,
        endian,
        fields: root.specs,
        instances: Vec::new(),
        types: types
            .into_iter()
            .map(|t| {
                (
                    t.name,
                    TypeDef {
                        fields: t.scope.specs,
                        instances: t.scope.instances,
                        params: Vec::new(),
                        is_union: false,
                    },
                )
            })
            .collect(),
        fns: HashMap::new(),
        outer_names_visible: false,
    })
}

// -- evaluation ------------------------------------------------------------

fn oob_msg(need: u64, offset: u64, len: u64) -> String {
    format!(
        "out of bounds: need {need} bytes at 0x{offset:08X}, have {}",
        len.saturating_sub(offset)
    )
}

fn read_uint(bytes: &[u8], endian: Endian) -> u64 {
    let mut buf = [0u8; 8];
    match endian {
        Endian::Little => {
            buf[..bytes.len()].copy_from_slice(bytes);
            u64::from_le_bytes(buf)
        }
        Endian::Big => {
            buf[8 - bytes.len()..].copy_from_slice(bytes);
            u64::from_be_bytes(buf)
        }
    }
}

/// WideInt view of a 96/128-bit field's raw bytes. Signed wide fields
/// are sign-extended to full u128 width so equality against negative
/// engine integers (whose wide_number view is the two-complement u128)
/// holds; to_s/to_i on a negative signed wide value then report the
/// unsigned bit pattern / a too-large error rather than a signed
/// decimal (WideInt carries no signedness).
fn wide_int_value(bytes: &[u8], endian: Endian, signed: bool, bits: usize) -> ExprValue {
    let raw = read_u128(bytes, endian);
    let value = if signed && bits > 0 && bits < 128 && (raw >> (bits - 1)) & 1 == 1 {
        raw | (!0u128 << bits)
    } else {
        raw
    };
    ExprValue::WideInt(value)
}

/// Raw little/big-endian accumulation for wide_int_value; callers pass
/// 12 or 16 field bytes (zero/sign padding is the caller's concern).
fn read_u128(bytes: &[u8], endian: Endian) -> u128 {
    let mut buf = [0u8; 16];
    match endian {
        Endian::Little => {
            buf[..bytes.len()].copy_from_slice(bytes);
            u128::from_le_bytes(buf)
        }
        Endian::Big => {
            buf[16 - bytes.len()..].copy_from_slice(bytes);
            u128::from_be_bytes(buf)
        }
    }
}

fn decode(kind: &Kind, type_name: &str, bytes: &[u8]) -> TemplateValue {
    match kind {
        Kind::Prim(
            Prim::UInt(12) | Prim::UInt(16) | Prim::Int(12) | Prim::Int(16),
            _,
        ) => TemplateValue::Bytes(bytes.to_vec()),
        Kind::Prim(Prim::UInt(size), endian) => {
            TemplateValue::UInt(read_uint(bytes, *endian) & prim_mask(*size))
        }
        Kind::Prim(Prim::Int(size), endian) => {
            let raw = read_uint(bytes, *endian) & prim_mask(*size);
            let shift = 64 - size * 8;
            TemplateValue::Int(((raw << shift) as i64) >> shift)
        }
        Kind::Prim(Prim::Float(4), endian) => {
            TemplateValue::Float(f32::from_bits(read_uint(bytes, *endian) as u32) as f64)
        }
        Kind::Prim(Prim::Float(_), endian) => {
            TemplateValue::Float(f64::from_bits(read_uint(bytes, *endian)))
        }
        Kind::Prim(Prim::Bool, _) => {
            TemplateValue::UInt(u64::from(bytes.first().copied().unwrap_or(0) != 0))
        }
        Kind::Bytes { .. } => TemplateValue::Bytes(bytes.to_vec()),
        Kind::Str { encoding, .. } => TemplateValue::Str(decode_str(bytes, encoding)),
        Kind::Bits(..)
        | Kind::Value(_)
        | Kind::Unsupported(_)
        | Kind::User(_)
        | Kind::Switch { .. }
        | Kind::VarDecl { .. }
        | Kind::VarAssign { .. }
        | Kind::FnCall(_)
        | Kind::ForIn { .. }
        | Kind::PatternLoop { .. }
        | Kind::Seek(_) => {
            // User types never carry a scalar value; only their children do.
            let _ = type_name;
            TemplateValue::Bytes(Vec::new())
        }
    }
}

fn prim_mask(size: usize) -> u64 {
    if size >= 8 {
        u64::MAX
    } else {
        (1u64 << (size * 8)) - 1
    }
}

fn base_type_name(type_name: &str) -> &str {
    type_name.split('[').next().unwrap_or(type_name)
}

fn resolve_count(count: &Count, env: &mut Env) -> Result<u64, String> {
    let value = match count {
        Count::Literal(n) => return Ok(*n),
        // Keep the DSL's error wording intact.
        Count::Field(name) => env.get(name).map_err(|m| {
            if m.contains("instance cycle") {
                m
            } else {
                format!("array count references unknown field '{name}'")
            }
        })?,
        Count::Expr(expr) => env.eval(expr)?,
    };
    match value {
        ExprValue::Int(v) => u64::try_from(v).map_err(|_| {
            if v < 0 {
                "array count is negative".to_string()
            } else {
                "array count is too large".to_string()
            }
        }),
        ExprValue::WideInt(v) => u64::try_from(v).map_err(|_| "array count is too large".to_string()),
        ExprValue::Bool(_)
        | ExprValue::Float(_)
        | ExprValue::Str(_)
        | ExprValue::Bytes(_)
        | ExprValue::List(_)
        | ExprValue::Struct(_) => Err("array count must be an integer".to_string()),
    }
}

/// Convert raw bytes with the field's encoding. Unsupported encodings fall
/// back to lossy UTF-8; `eval_field` records the original name on the node.
fn decode_str(bytes: &[u8], encoding: &StrEnc) -> String {
    match encoding {
        StrEnc::Utf8 | StrEnc::Other(_) => String::from_utf8_lossy(bytes).into_owned(),
        StrEnc::Ascii => bytes
            .iter()
            .map(|b| if b.is_ascii() { *b as char } else { '\u{FFFD}' })
            .collect(),
        StrEnc::Latin1 => bytes.iter().map(|b| *b as char).collect(),
        StrEnc::Utf16Le | StrEnc::Utf16Be => {
            let mut units = Vec::with_capacity(bytes.len() / 2);
            let mut chunks = bytes.chunks_exact(2);
            for pair in &mut chunks {
                units.push(match encoding {
                    StrEnc::Utf16Be => u16::from_be_bytes([pair[0], pair[1]]),
                    _ => u16::from_le_bytes([pair[0], pair[1]]),
                });
            }
            let mut text = String::from_utf16_lossy(&units);
            if !chunks.remainder().is_empty() {
                text.push('\u{FFFD}');
            }
            text
        }
    }
}

/// Whether a decoded field's raw bytes start with the expected `contents:`
/// prefix. Returns the mismatch message for the node.
fn contents_mismatch(expected: &[u8], actual: &[u8]) -> Option<String> {
    if actual.len() >= expected.len() && actual[..expected.len()] == *expected {
        return None;
    }
    let hex = |bytes: &[u8]| {
        if bytes.is_empty() {
            "(empty)".to_string()
        } else {
            bytes
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        }
    };
    Some(format!(
        "contents mismatch: expected {}, got {}",
        hex(expected),
        hex(actual)
    ))
}

impl ValidValue {
    fn describe(&self) -> &'static str {
        match self {
            Self::Int(_) => "integer",
            Self::Float(_) => "float",
            Self::Str(_) => "string",
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Int(v) => v.to_string(),
            Self::Float(v) => format!("{v}"),
            Self::Str(s) => format!("\"{s}\""),
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Self::Int(v) => Some(*v as f64),
            Self::Float(v) => Some(*v),
            Self::Str(_) => None,
        }
    }
}

fn value_display(value: &TemplateValue) -> String {
    match value {
        TemplateValue::UInt(v) => v.to_string(),
        TemplateValue::Int(v) => v.to_string(),
        TemplateValue::Float(v) => format!("{v}"),
        TemplateValue::Str(s) => format!("\"{s}\""),
        TemplateValue::Bytes(bytes) => format!("{}-byte value", bytes.len()),
    }
}

fn value_kind(value: &TemplateValue) -> &'static str {
    match value {
        TemplateValue::UInt(_) | TemplateValue::Int(_) => "integer",
        TemplateValue::Float(_) => "float",
        TemplateValue::Str(_) => "string",
        TemplateValue::Bytes(_) => "bytes",
    }
}

fn value_number(value: &TemplateValue) -> Option<f64> {
    match value {
        TemplateValue::UInt(v) => Some(*v as f64),
        TemplateValue::Int(v) => Some(*v as f64),
        TemplateValue::Float(v) => Some(*v),
        _ => None,
    }
}

fn matches_exact(expected: &ValidValue, value: &TemplateValue) -> bool {
    match (expected, value) {
        (ValidValue::Int(e), TemplateValue::UInt(v)) => i128::from(*v) == *e,
        (ValidValue::Int(e), TemplateValue::Int(v)) => i128::from(*v) == *e,
        (ValidValue::Float(e), TemplateValue::Float(v)) => v == e,
        (ValidValue::Float(e), TemplateValue::UInt(v)) => *v as f64 == *e,
        (ValidValue::Float(e), TemplateValue::Int(v)) => *v as f64 == *e,
        (ValidValue::Str(e), TemplateValue::Str(v)) => v == e,
        _ => false,
    }
}

/// Whether the expected and actual values are comparable at all; a
/// non-matching type is reported as an error instead of a silent mismatch.
fn types_match(expected: &ValidValue, value: &TemplateValue) -> bool {
    match (expected, value) {
        (ValidValue::Str(_), TemplateValue::Str(_)) => true,
        (ValidValue::Str(_), _) | (_, TemplateValue::Str(_)) => false,
        (_, TemplateValue::Bytes(_)) => false,
        (ValidValue::Int(_) | ValidValue::Float(_), _) => true,
    }
}

impl ValidCheck {
    /// `None` when `value` passes, else the detail for the node's error.
    fn check(&self, value: &TemplateValue) -> Option<String> {
        match self {
            Self::Exact(expected) => {
                if matches_exact(expected, value) {
                    None
                } else if types_match(expected, value) {
                    Some(format!(
                        "expected {}, got {}",
                        expected.display(),
                        value_display(value)
                    ))
                } else {
                    Some(format!(
                        "expected {} {}, got {} {}",
                        expected.describe(),
                        expected.display(),
                        value_kind(value),
                        value_display(value)
                    ))
                }
            }
            Self::Range { min, max } => {
                let expected = match (min, max) {
                    (Some(lo), Some(hi)) => format!("{}..{}", lo.display(), hi.display()),
                    (Some(lo), None) => format!(">= {}", lo.display()),
                    (None, Some(hi)) => format!("<= {}", hi.display()),
                    // The compiler rejects a range without bounds.
                    (None, None) => return None,
                };
                let Some(got) = value_number(value) else {
                    return Some(format!(
                        "expected {}, got {} {}",
                        expected,
                        value_kind(value),
                        value_display(value)
                    ));
                };
                let above = min
                    .as_ref()
                    .and_then(ValidValue::number)
                    .is_some_and(|lo| got < lo);
                let below = max
                    .as_ref()
                    .and_then(ValidValue::number)
                    .is_some_and(|hi| got > hi);
                if above || below {
                    Some(format!("expected {expected}, got {}", value_display(value)))
                } else {
                    None
                }
            }
        }
    }
}

/// Apply `valid:` to a decoded node and, for arrays, to each element.
fn apply_valid(spec: &FieldSpec, decoded: &mut FieldNode) {
    if let Some(check) = &spec.valid {
        if let Some(value) = &decoded.value {
            // A contents mismatch is the more fundamental problem; keep it.
            if decoded.error.is_none() {
                if let Some(detail) = check.check(value) {
                    decoded.error = Some(format!("validity check failed: {detail}"));
                }
            }
        }
    }
    for child in &mut decoded.children {
        apply_valid(spec, child);
    }
}

/// Expression view of a decoded node. 96/128-bit fields carry their raw
/// 12/16 bytes in the public tree and become WideInt values here.
fn node_expr(node: &FieldNode) -> ExprValue {
    if let Some(TemplateValue::Bytes(bytes)) = &node.value {
        let name = node.type_name.to_ascii_lowercase();
        let wide: Option<(usize, bool)> = if bytes.len() == 16 && name.contains("128") {
            Some((128, name.contains("s128")))
        } else if bytes.len() == 12 && name.contains("96") {
            Some((96, name.contains("s96")))
        } else {
            None
        };
        if let Some((bits, signed)) = wide {
            let endian = if name.contains("be") {
                Endian::Big
            } else {
                Endian::Little
            };
            return wide_int_value(bytes, endian, signed, bits);
        }
    }
    if let Some(value) = &node.value {
        return expr_of(value);
    }
    if let Some(first) = node.children.first() {
        if first.name == format!("{}[0]", node.name) {
            return ExprValue::List(node.children.iter().map(node_expr).collect());
        }
    }
    struct_of_node(node)
}

/// Convert a decoded value for expression evaluation. Floats stay floats;
/// bytes stay bytes (comparable with list literals).
fn expr_of(value: &TemplateValue) -> ExprValue {
    match value {
        TemplateValue::UInt(v) => ExprValue::Int(*v as i128),
        TemplateValue::Int(v) => ExprValue::Int(i128::from(*v)),
        TemplateValue::Float(v) => ExprValue::Float(*v),
        TemplateValue::Str(s) => ExprValue::Str(s.clone()),
        TemplateValue::Bytes(bytes) => ExprValue::Bytes(bytes.clone()),
    }
}

/// Member view of a decoded user type, for `.ksy` instance expressions such
/// as `_parent.header.width` or `_` in `repeat: until`.
fn struct_of_node(decoded: &FieldNode) -> ExprValue {
    let mut fields = HashMap::new();
    let mut sizes = HashMap::new();
    let mut offsets = HashMap::new();
    for child in &decoded.children {
        let value = node_expr(child);
        sizes.insert(child.name.clone(), child.len);
        offsets.insert(child.name.clone(), child.offset);
        fields.insert(child.name.clone(), value);
    }
    ExprValue::Struct(StructVal {
        fields,
        sizes,
        offsets,
        offset: Some(decoded.offset),
        len: Some(decoded.len),
        scope_id: None,
    })
}

/// Convert an instance expression result to a displayable node value.
fn expr_to_template(value: &ExprValue) -> Option<TemplateValue> {
    match value {
        ExprValue::Int(v) => Some(if *v >= 0 {
            TemplateValue::UInt(*v as u64)
        } else {
            TemplateValue::Int(*v as i64)
        }),
        ExprValue::WideInt(v) => Some(if *v <= u64::MAX as u128 {
            TemplateValue::UInt(*v as u64)
        } else {
            TemplateValue::Bytes(v.to_le_bytes().to_vec())
        }),
        ExprValue::Float(v) => Some(TemplateValue::Float(*v)),
        ExprValue::Bool(v) => Some(TemplateValue::UInt(u64::from(*v))),
        ExprValue::Str(s) => Some(TemplateValue::Str(s.clone())),
        ExprValue::Bytes(bytes) => Some(TemplateValue::Bytes(bytes.clone())),
        ExprValue::List(items) => {
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    ExprValue::Int(v) if (0..=255).contains(v) => bytes.push(*v as u8),
                    _ => return None,
                }
            }
            Some(TemplateValue::Bytes(bytes))
        }
        ExprValue::Struct(_) => None,
    }
}

/// Link a struct snapshot to the arena scope it was decoded in, so member
/// access can fall back to lazily-resolved instances of that scope.
fn stamp_scope(env: &Env, spec: &FieldSpec, index: Option<usize>, value: &mut ExprValue) {
    if let ExprValue::Struct(s) = value {
        s.scope_id = env.child_scope(env.scope_id(), &spec.name, index.unwrap_or(0));
    }
}

/// Bind a decoded field in the current scope for later expressions. Arrays
/// expose individual element nodes only, so only single values are bound.
fn bind_field(env: &mut Env, spec: &FieldSpec, decoded: &FieldNode) {
    env.set_size(&spec.name, decoded.len);
    env.set_offset(&spec.name, decoded.offset);
    let repeated = spec.count.is_some()
        || spec.repeat_count.is_some()
        || spec.repeat_eos
        || spec.repeat_until.is_some()
        || spec.repeat_while.is_some();
    if repeated {
        // Bind as a list so instances can index elements
        // (`section_headers[idx].ofs_body`); scalars give their values,
        // user types give per-element structs.
        let mut items = Vec::with_capacity(decoded.children.len());
        for (index, child) in decoded.children.iter().enumerate() {
            let mut item = node_expr(child);
            stamp_scope(env, spec, Some(index), &mut item);
            items.push(item);
        }
        env.set(&spec.name, ExprValue::List(items));
        return;
    }
    let value = if let Some(TemplateValue::Bytes(bytes)) = &decoded.value {
        match spec.kind {
            Kind::Prim(Prim::UInt(n) | Prim::Int(n), endian)
                if matches!(n, 12 | 16) && bytes.len() == n =>
            {
                let signed = matches!(spec.kind, Kind::Prim(Prim::Int(_), _));
                wide_int_value(bytes, endian, signed, n * 8)
            }
            _ => expr_of(decoded.value.as_ref().unwrap()),
        }
    } else {
        // A transform type binds the transform function's result so
        // expressions like array counts see the decoded value.
        if let Some(fname) = &spec.transform {
            if let Ok(value) = env.call_fn(fname, vec![struct_of_node(decoded)]) {
                let mut value = value;
                stamp_scope(env, spec, None, &mut value);
                env.set(&spec.name, value);
                return;
            }
        }
        match &decoded.value {
            Some(value) => expr_of(value),
            None => match spec.kind {
                Kind::User(_) | Kind::Switch { .. } => struct_of_node(decoded),
                _ => return,
            },
        }
    };
    let mut value = value;
    stamp_scope(env, spec, None, &mut value);
    env.set(&spec.name, value);
}

fn node(
    spec: &FieldSpec,
    offset: u64,
    len: u64,
    value: Option<TemplateValue>,
    children: Vec<FieldNode>,
) -> FieldNode {
    FieldNode {
        name: spec.name.clone(),
        type_name: spec.type_name.clone(),
        offset,
        len,
        value,
        children,
        error: None,
        enum_label: None,
    }
}

/// Read `n` bits starting at `bit` bits into the byte at `start`.
fn read_bits(data: &[u8], start: usize, bit: u64, n: usize, endian: Endian) -> u64 {
    let mut value = 0u64;
    for i in 0..n {
        let abs = bit + i as u64;
        let byte = data[start + (abs / 8) as usize];
        let shift = match endian {
            Endian::Big => 7 - (abs % 8),
            Endian::Little => abs % 8,
        };
        let one = u64::from((byte >> shift) & 1);
        match endian {
            Endian::Big => value = (value << 1) | one,
            Endian::Little => value |= one << i,
        }
    }
    value
}

/// Evaluation context threaded through decoding: the (type, offset)
/// recursion guard stack plus the deferred lazy-instance queue.
#[derive(Default)]
struct EvalCtx {
    stack: Vec<(String, u64)>,
    deferred: Vec<DeferredInstance>,
}

/// A Kaitai instance whose evaluation failed only because a dependency had
/// not been decoded yet in its declaring scope (e.g. `_parent`/`_root`
/// fields decoded later, or another instance not yet resolved). Kept with
/// its declaring scope chain so it can be re-evaluated in context once the
/// dependency exists; never evaluated speculatively beyond that.
#[derive(Clone)]
struct DeferredInstance {
    spec: FieldSpec,
    /// Env arena scope ids at deferral (declaring scope last).
    chain: Vec<usize>,
    /// (Sub)stream state at deferral.
    io: IoSnapshot,
    /// Effective decode limit of the declaring scope.
    limit: u64,
    /// Last failure message.
    message: String,
}

/// Failures that may clear once more of the document has decoded. Other
/// failures (out of bounds, arithmetic) are permanent for this scope.
fn is_deferrable_failure(message: &str) -> bool {
    message.contains("unknown identifier")
        || message.contains("unknown member")
        || message.contains("not yet resolved")
        || message.contains("instance cycle")
}

/// Tree path segments (field name, same-name index) from the scope at
/// position `from` in `chain` down to the declaring scope.
fn path_segments(env: &Env, chain: &[usize], from: usize) -> Vec<(String, usize)> {
    let mut segments = Vec::new();
    for &scope in &chain[from + 1..] {
        if let Some((_, name, index)) = env.scope_link(scope) {
            segments.push((name, index));
        }
    }
    segments
}

/// Mutable descent to the declaring node's children list (or `children`
/// itself for the root scope). A repeated field's container node sits
/// between the parent node and the `name[i]` element node.
fn descend_into_mut<'a>(
    mut level: &'a mut Vec<FieldNode>,
    segments: &[(String, usize)],
) -> Option<&'a mut Vec<FieldNode>> {
    for (name, index) in segments {
        let elem_name = format!("{name}[{index}]");
        let pos = level.iter().position(|c| c.name == *name)?;
        let node = &mut level[pos];
        if node.children.iter().any(|c| c.name == elem_name) {
            let epos = node.children.iter().position(|c| c.name == elem_name)?;
            level = &mut node.children[epos].children;
        } else {
            level = &mut node.children;
        }
    }
    Some(level)
}

fn path_resolvable(children: &[FieldNode], segments: &[(String, usize)]) -> bool {
    let mut level: &[FieldNode] = children;
    for (name, index) in segments {
        let elem_name = format!("{name}[{index}]");
        let Some(node) = level
            .iter()
            .find(|c| c.name == *name)
            .and_then(|c| c.children.iter().find(|e| e.name == elem_name).or(Some(c)))
            .or_else(|| level.iter().find(|c| c.name == elem_name))
        else {
            return false;
        };
        level = &node.children;
    }
    true
}

enum AttemptOutcome {
    Done(Option<FieldNode>),
    Retry(DeferredInstance, String),
    Fail(DeferredInstance, String),
}

/// Evaluate one deferred instance in its declaring scope context.
fn try_deferred_instance(
    entry: DeferredInstance,
    data: &[u8],
    types: &HashMap<String, TypeDef>,
    env: &mut Env,
    stack: &mut EvalCtx,
) -> AttemptOutcome {
    let saved_stack = env.stack_ids();
    let saved_io = env.io_snapshot();
    env.set_stack(entry.chain.clone());
    env.restore_io(entry.io.clone());
    let outcome = (|| {
        if let Some(cond) = &entry.spec.condition {
            match env.eval(cond) {
                Ok(value) => {
                    if !is_truthy(value) {
                        return AttemptOutcome::Done(None);
                    }
                }
                Err(message) => {
                    return if is_deferrable_failure(&message) {
                        AttemptOutcome::Retry(entry.clone(), message)
                    } else {
                        AttemptOutcome::Fail(entry.clone(), message)
                    };
                }
            }
        }
        match eval_instance(&entry.spec, data, entry.limit, env, types, stack) {
            Ok(Some(mut decoded)) => {
                apply_enum_labels(&entry.spec, &mut decoded);
                apply_valid(&entry.spec, &mut decoded);
                bind_field(env, &entry.spec, &decoded);
                AttemptOutcome::Done(Some(decoded))
            }
            Ok(None) => AttemptOutcome::Done(None),
            Err(message) => {
                if is_deferrable_failure(&message) {
                    AttemptOutcome::Retry(entry.clone(), message)
                } else {
                    AttemptOutcome::Fail(entry.clone(), message)
                }
            }
        }
    })();
    env.set_stack(saved_stack);
    env.restore_io(saved_io);
    outcome
}

/// Retry deferred instances whose declaring scope is at or below the
/// current scope, inserting successes into the (partial) tree `out`.
/// At the final flush, still-failing instances that were actually
/// referenced (or cycled) become error nodes; unreferenced failures are
/// dropped silently, matching Kaitai's never-evaluated lazy instances.
fn flush_deferred(
    env: &mut Env,
    data: &[u8],
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
    out: &mut Vec<FieldNode>,
    final_flush: bool,
) {
    let mut progress = true;
    while progress {
        progress = false;
        let mut i = 0;
        while i < stack.deferred.len() {
            let current = env.scope_id();
            let entry = stack.deferred[i].clone();
            let Some(from) = entry.chain.iter().position(|id| *id == current) else {
                i += 1;
                continue;
            };
            let segments = path_segments(env, &entry.chain, from);
            if !path_resolvable(out, &segments) {
                i += 1;
                continue;
            }
            let entry = stack.deferred.remove(i);
            match try_deferred_instance(entry, data, types, env, stack) {
                AttemptOutcome::Done(Some(decoded)) => {
                    if let Some(children) = descend_into_mut(out, &segments) {
                        children.push(decoded);
                    }
                    progress = true;
                }
                AttemptOutcome::Done(None) => {
                    progress = true;
                }
                AttemptOutcome::Retry(mut e, message) => {
                    e.message = message;
                    stack.deferred.insert(i, e);
                    i += 1;
                }
                AttemptOutcome::Fail(e, message) => {
                    if !final_flush {
                        stack.deferred.insert(i, e);
                        i += 1;
                        continue;
                    }
                    let scope = *e.chain.last().unwrap_or(&0);
                    let referenced = env.lazy_referenced(scope, &e.spec.name)
                        || message.contains("instance cycle");
                    if referenced {
                        let mut failed = node(&e.spec, 0, 0, None, Vec::new());
                        failed.error = Some(message);
                        if let Some(children) = descend_into_mut(out, &segments) {
                            children.push(failed);
                        }
                    }
                    progress = true;
                }
            }
        }
    }
}
/// Try to evaluate pending instances whose dependencies are already bound.
/// Expressions that reference an unknown name are left pending and retried
/// before the next seq field; other failures become node-level errors.
fn eval_ready_instances(
    pending: &mut Vec<FieldSpec>,
    out: &mut Vec<FieldNode>,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) {
    let mut progress = true;
    while progress {
        progress = false;
        let mut i = 0;
        while i < pending.len() {
            if let Some(cond) = &pending[i].condition {
                match env.eval(cond) {
                    Ok(value) => {
                        if !is_truthy(value) {
                            pending.remove(i);
                            progress = true;
                            continue;
                        }
                    }
                    Err(message) if is_deferrable_failure(&message) => {
                        i += 1;
                        continue;
                    }
                    Err(message) => {
                        let mut failed = node(&pending[i], 0, 0, None, Vec::new());
                        failed.error = Some(message);
                        out.push(failed);
                        pending.remove(i);
                        progress = true;
                        continue;
                    }
                }
            }
            match eval_instance(&pending[i], data, limit, env, types, stack) {
                Ok(Some(mut decoded)) => {
                    let spec = &pending[i];
                    apply_enum_labels(spec, &mut decoded);
                    apply_valid(spec, &mut decoded);
                    bind_field(env, spec, &decoded);
                    out.push(decoded);
                    pending.remove(i);
                    progress = true;
                }
                Ok(None) => {
                    pending.remove(i);
                    progress = true;
                }
                Err(message) if is_deferrable_failure(&message) => i += 1,
                Err(message) => {
                    let mut failed = node(&pending[i], 0, 0, None, Vec::new());
                    failed.error = Some(message);
                    out.push(failed);
                    pending.remove(i);
                    progress = true;
                }
            }
        }
    }
}

/// Evaluate the `instances:` of a scope after its `seq`, appending one node
/// per instance. A failure that only lacks a not-yet-decoded dependency is
/// deferred (lazy Kaitai semantics) instead of becoming an error node; a
/// permanent failure becomes a node-level error, not a scope failure, so
/// unrelated instances still decode.
fn eval_instances(
    instances: &[FieldSpec],
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
    out: &mut Vec<FieldNode>,
) {
    for spec in instances {
        if let Some(cond) = &spec.condition {
            match env.eval(cond) {
                Ok(value) => {
                    if !is_truthy(value) {
                        continue;
                    }
                }
                Err(message) if is_deferrable_failure(&message) => {
                    stack.deferred.push(DeferredInstance {
                        spec: spec.clone(),
                        chain: env.stack_ids(),
                        io: env.io_snapshot(),
                        limit,
                        message,
                    });
                    continue;
                }
                Err(message) => {
                    let mut failed = node(spec, 0, 0, None, Vec::new());
                    failed.error = Some(message);
                    out.push(failed);
                    continue;
                }
            }
        }
        match eval_instance(spec, data, limit, env, types, stack) {
            Ok(Some(mut decoded)) => {
                apply_enum_labels(spec, &mut decoded);
                apply_valid(spec, &mut decoded);
                bind_field(env, spec, &decoded);
                out.push(decoded);
            }
            Ok(None) => {}
            Err(message) if is_deferrable_failure(&message) => {
                stack.deferred.push(DeferredInstance {
                    spec: spec.clone(),
                    chain: env.stack_ids(),
                    io: env.io_snapshot(),
                    limit,
                    message,
                });
            }
            Err(message) => {
                let mut failed = node(spec, 0, 0, None, Vec::new());
                failed.error = Some(message);
                out.push(failed);
            }
        }
    }
}

// Decoding context for placed declarations executed inside .hexpat fn
// bodies. The compiler's type table and the document bytes are installed
// for the duration of one Template::apply call.
thread_local! {
    static FN_DECODE_CTX: std::cell::RefCell<
        Option<(std::rc::Rc<HashMap<String, TypeDef>>, std::rc::Rc<[u8]>)>,
    > = std::cell::RefCell::new(None);
}

/// Decode a `Type name @ expr;` local declaration from a running fn body.
/// The declaration is bound in the fn scope like a regular field: the
/// struct value is available as `name`, and its decoded children are its
/// members (`name.child`). No cursor movement leaks back to the caller.
pub(crate) fn decode_fn_placed(env: &mut Env, decl: &PlacedDecl) -> Result<(), String> {
    let result = FN_DECODE_CTX.with(|slot| {
        let borrowed = slot.borrow();
        let Some((types, data)) = borrowed.as_ref() else {
            return Err("placed pattern declaration needs an active template decode".to_string());
        };
        let offset = resolve_place(&decl.place, env)?;
        let bound = data.len() as u64;
        if offset > bound {
            return Err(format!(
                "out of bounds: placement at 0x{offset:08X} is past the end of the stream (limit 0x{bound:08X})"
            ));
        }
        let (kind, type_name) = if decl.user_type {
            (Kind::User(decl.type_name.clone()), decl.type_name.clone())
        } else {
            placed_prim_kind(&decl.type_name)?
        };
        let spec = FieldSpec {
            name: decl.name.clone(),
            type_name,
            kind,
            count: None,
            repeat_count: None,
            repeat_eos: false,
            repeat_until: None,
            repeat_while: None,
            condition: None,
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
            line: decl.line,
        };
        let mut stack = EvalCtx::default();
        env.set_pos(offset);
        let (decoded, _) = eval_field(&spec, offset, data, bound, env, types, &mut stack)
            .map_err(|(_, message)| message)?;
        bind_field(env, &spec, &decoded);
        flush_deferred(env, data, types, &mut stack, &mut Vec::new(), false);
        Ok(())
    });
    result.map_err(|message| format!("line {}: {message}", decl.line))
}

/// Primitive type of a placed local declaration that is not a user pattern.
fn placed_prim_kind(name: &str) -> Result<(Kind, String), String> {
    let (endian, rest) = if let Some(rest) = name.strip_prefix("le") {
        (Endian::Little, rest)
    } else if let Some(rest) = name.strip_prefix("be") {
        (Endian::Big, rest)
    } else {
        (Endian::Little, name)
    };
    let prim = match rest {
        "bool" => Prim::Bool,
        "char" => return Ok((Kind::Str { size: Some(Count::Literal(1)), terminator: None, encoding: StrEnc::Ascii }, name.to_string())),
        "f32" | "float" => Prim::Float(4),
        "f64" | "double" => Prim::Float(8),
        _ => {
            let (signed, digits) = if let Some(digits) = rest.strip_prefix('u') {
                (false, digits)
            } else if let Some(digits) = rest.strip_prefix('s') {
                (true, digits)
            } else {
                return Err(format!("unknown placed declaration type '{name}'"));
            };
            let bits: usize = digits.parse().map_err(|_| format!("unknown placed declaration type '{name}'"))?;
            let bytes = bits / 8;
            if !matches!(bytes, 1 | 2 | 4 | 8 | 16) || bits % 8 != 0 {
                return Err(format!("placed declaration type '{name}' is not supported"));
            }
            if signed { Prim::Int(bytes) } else { Prim::UInt(bytes) }
        }
    };
    Ok((Kind::Prim(prim, endian), name.to_string()))
}

/// Resolve an instance `io:` handle (`chunk.data_slot._io`, `_root._io`,
/// `_io`) to its absolute base offset and size in the document.
///
/// The prefix before `._io` is evaluated in the current scope; a struct
/// value carries the offset/length of the field it was decoded from.
/// `_parent._io` approximates the parent as the current substream (parent
/// scopes share the enclosing stream in this engine).
fn resolve_io_handle(src: &str, env: &mut Env) -> Result<(u64, Option<u64>), String> {
    let s = src.trim();
    if s == "_io" {
        return Ok((env.io_base(), Some(env.size())));
    }
    let Some(prefix) = s.strip_suffix("._io") else {
        return Err(format!("unsupported io handle '{s}'"));
    };
    let prefix = prefix.trim();
    if prefix == "_root" {
        return Ok((0, Some(env.root_size())));
    }
    if prefix == "this"
        || (!prefix.is_empty()
            && prefix.split('.').all(|seg| seg.trim() == "_parent"))
    {
        return Ok((env.io_base(), Some(env.size())));
    }
    let expr = parse_expr(prefix)?;
    match env.eval(&expr)? {
        ExprValue::Struct(st) => {
            let base = st
                .offset
                .ok_or_else(|| format!("io handle '{s}' has no known offset"))?;
            Ok((base, st.len))
        }
        _ => Err(format!("io handle '{s}' does not denote a substream")),
    }
}

/// Resolve a .hexpat placement expression to an absolute offset in the
/// current (sub)stream: stream base + value. Negative, non-integer and
/// overflowing values are errors, never panics.
fn resolve_place(place: &Expr, env: &mut Env) -> Result<u64, String> {
    let rel = match env.eval(place)? {
        ExprValue::Int(v) if v >= 0 => {
            u64::try_from(v).map_err(|_| "placement offset is too large".to_string())?
        }
        ExprValue::Int(_) => return Err("placement offset is negative".to_string()),
        _ => return Err("placement offset must be an integer".to_string()),
    };
    env.io_base()
        .checked_add(rel)
        .ok_or_else(|| "out of bounds: placement offset overflow".to_string())
}

fn eval_instance(
    spec: &FieldSpec,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<Option<FieldNode>, String> {
    if let Kind::Value(expr) = &spec.kind {
        // Go through the lazy registry (fresh: template retries must see
        // dependencies decoded since a cached failure) so cycles are
        // detected and reported from this instance.
        let scope = env.scope_id();
        let value = if env.lazy_contains(scope, &spec.name) {
            env.resolve_lazy_fresh(scope, &spec.name, false)?
        } else {
            env.eval(expr)?
        };
        let mut decoded = node(spec, 0, 0, expr_to_template(&value), Vec::new());
        decoded.type_name = "instance".to_string();
        env.set(&spec.name, value);
        return Ok(Some(decoded));
    }
    // `pos:` is relative to the instance's stream: the `io:` handle when
    // given, otherwise the current (sub)stream `_io` (Kaitai semantics).
    let (io_base, io_size) = match &spec.io {
        Some(src) => resolve_io_handle(src, env)?,
        None => (env.io_base(), None),
    };
    let pos_value = match &spec.pos {
        Some(expr) => match env.eval(expr)? {
            ExprValue::Int(v) if v >= 0 => v as u64,
            ExprValue::Int(_) => return Err("instance pos is negative".to_string()),
            _ => return Err("instance pos must be an integer".to_string()),
        },
        None => 0,
    };
    let offset = if spec.pos.is_some() || spec.io.is_some() {
        io_base.saturating_add(pos_value)
    } else {
        0
    };
    let effective_limit = match (spec.io.is_some(), io_size) {
        (true, Some(sz)) => io_base
            .saturating_add(sz)
            .min(data.len() as u64),
        _ => limit,
    };
    let pushed = spec.io.is_some();
    if pushed {
        env.push_io(
            io_size.unwrap_or_else(|| effective_limit.saturating_sub(io_base)),
            io_base,
        );
    }
    env.set_pos(offset);
    let result = eval_field(spec, offset, data, effective_limit, env, types, stack);
    if pushed {
        env.pop_io();
    }
    let (decoded, _) = result.map_err(|(_, msg)| msg)?;
    Ok(Some(decoded))
}

/// Whether a spec is a .hexpat variable action (declaration, assignment
/// or fn call statement): executed in place, never a field node.
fn is_var_action(spec: &FieldSpec) -> bool {
    matches!(
        spec.kind,
        Kind::VarDecl { .. } | Kind::VarAssign { .. } | Kind::Seek(_) | Kind::FnCall(_)
    )
}

/// Integer offset from a '$ = expr;' seek value.
fn seek_value(value: ExprValue) -> Result<u64, String> {
    match value {
        ExprValue::Int(v) if v >= 0 => Ok(v as u64),
        ExprValue::Int(v) => Err(format!("'$ = ...' offset must not be negative (got {v})")),
        other => Err(format!("'$ = ...' requires an integer offset, got {}", expr_kind(&other))),
    }
}

fn expr_kind(value: &ExprValue) -> &'static str {
    match value {
        ExprValue::Int(_) => "an integer",
        ExprValue::WideInt(_) => "a 128-bit integer",
        ExprValue::Float(_) => "a float",
        ExprValue::Bool(_) => "a bool",
        ExprValue::Str(_) => "a string",
        ExprValue::Bytes(_) => "bytes",
        ExprValue::List(_) => "a list",
        ExprValue::Struct(_) => "a struct",
    }
}

/// Execute one .hexpat variable action against the environment. A
/// declaration binds in the current scope; an assignment searches the
/// live scope stack for its target (globals stay assignable from nested
/// scopes and fn bodies; the innermost declaration shadows outer ones).
fn eval_var_action(spec: &FieldSpec, env: &mut Env) -> Result<(), String> {
    match &spec.kind {
        Kind::VarDecl { ty, init } => {
            let value = match init {
                Some(expr) => Some(env.eval(expr)?),
                None => None,
            };
            env.declare_var(&spec.name, ty.clone(), value)?;
            Ok(())
        }
        Kind::VarAssign { target, op, expr } => {
            let value = env.eval(expr)?;
            env.assign_target(target, *op, value)?;
            Ok(())
        }
        Kind::FnCall(expr) => {
            env.eval(expr)?;
            Ok(())
        }
        // Handled by eval_scope/eval_union_scope, which own the cursor.
        Kind::Seek(_) => Ok(()),
        _ => Err("not a variable action".to_string()),
    }
}

/// Iteration cap for pattern-level C-style loops (mirrors the
/// 1,000,000 cap on fn-body loops in expr.rs).
const MAX_PATTERN_LOOP_ITERATIONS: u64 = 1_000_000;

/// Evaluate one scope. Returns its nodes, the cursor after its last good
/// field, and an optional (field name, message) for a scope that stopped.
#[allow(clippy::too_many_arguments)]
fn eval_scope(
    fields: &[FieldSpec],
    instances: &[FieldSpec],
    data: &[u8],
    start: u64,
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> (Vec<FieldNode>, u64, Option<(String, String)>) {
    let mut out = Vec::new();
    let mut cursor = start;
    // Instances are lazy in Kaitai: keep the ones whose expression needs a
    // field that has not been decoded yet pending, and retry before each field
    // (GIF's local_color_table uses `color_table_size` from earlier flags).
    let mut pending: Vec<FieldSpec> = instances.to_vec();
    let mut instance_nodes: Vec<FieldNode> = Vec::new();
    // Register every instance lazily in this scope: `value:` instances
    // resolve on first expression reference (Env), typed ones via the
    // deferred queue; both are evaluated here only when ready (below).
    for spec in instances {
        match &spec.kind {
            Kind::Value(expr) => env.define_lazy_value(&spec.name, expr.clone()),
            Kind::Unsupported(_) => {}
            _ => env.define_lazy_template(&spec.name),
        }
    }
    // Bits consumed inside the byte at `cursor` by a run of bN fields.
    let mut bit = 0u64;
    for spec in fields {
        env.set_pos(cursor);
        eval_ready_instances(
            &mut pending,
            &mut instance_nodes,
            data,
            limit,
            env,
            types,
            stack,
        );
        env.set_pos(cursor);
        if let Some(cond) = &spec.condition {
            match env.eval(cond) {
                Ok(value) => {
                    if !is_truthy(value) {
                        continue;
                    }
                }
                Err(message) => {
                    out.push(node(spec, cursor, 0, None, Vec::new()));
                    return (
                        out,
                        cursor.saturating_sub(start),
                        Some((spec.name.clone(), message)),
                    );
                }
            }
        }
        if let Kind::ForIn { var, iterable, body } = &spec.kind {
            env.set_pos(cursor);
            let evaluated = env.eval(iterable);
            let items = evaluated.and_then(|value| value_items(value, var));
            let items = match items {
                Ok(items) => items,
                Err(message) => {
                    let mut failed = node(spec, cursor, 0, None, Vec::new());
                    failed.error = Some(format!("line {}: {message}", spec.line));
                    out.push(failed);
                    return (
                        out,
                        cursor.saturating_sub(start),
                        Some((spec.name.clone(), message)),
                    );
                }
            };
            let mut loop_cursor = cursor;
            for item in items {
                env.push();
                let outcome = (|| -> Result<(Vec<FieldNode>, u64, Option<(String, String)>), String> {
                    env.declare_var(var, VarType::Any, Some(item))?;
                    Ok(eval_scope(
                        body,
                        &[],
                        data,
                        loop_cursor,
                        limit,
                        env,
                        types,
                        stack,
                    ))
                })();
                env.pop();
                let (nodes, used, failure) = match outcome {
                    Ok(result) => result,
                    Err(message) => {
                        let mut failed = node(spec, loop_cursor, 0, None, Vec::new());
                        failed.error = Some(message.clone());
                        out.push(failed);
                        return (
                            out,
                            loop_cursor.saturating_sub(start),
                            Some((spec.name.clone(), message)),
                        );
                    }
                };
                out.extend(nodes);
                loop_cursor = loop_cursor.saturating_add(used);
                if let Some(failure) = failure {
                    return (out, loop_cursor.saturating_sub(start), Some(failure));
                }
            }
            cursor = loop_cursor;
            continue;
        }
        if let Kind::PatternLoop {
            init,
            cond,
            step,
            body,
            do_while,
        } = &spec.kind
        {
            env.set_pos(cursor);
            env.push();
            let mut loop_cursor = cursor;
            for action in init {
                if let Err(message) = eval_var_action(action, env) {
                    let message = format!("line {}: {}", action.line, message);
                    env.pop();
                    let mut failed = node(spec, cursor, 0, None, Vec::new());
                    failed.error = Some(message.clone());
                    out.push(failed);
                    return (
                        out,
                        cursor.saturating_sub(start),
                        Some((spec.name.clone(), message)),
                    );
                }
            }
            let mut failure: Option<(String, String)> = None;
            let mut iterations: u64 = 0;
            'pattern_loop: loop {
                if !*do_while || iterations > 0 {
                    if let Some(cond) = cond {
                        env.set_pos(loop_cursor);
                        match env.eval(cond) {
                            Ok(value) => {
                                if !is_truthy(value) {
                                    break;
                                }
                            }
                            Err(message) => {
                                failure = Some((
                                    spec.name.clone(),
                                    format!("line {}: {}", spec.line, message),
                                ));
                                break;
                            }
                        }
                    }
                }
                iterations += 1;
                if iterations > MAX_PATTERN_LOOP_ITERATIONS {
                    failure = Some((
                        spec.name.clone(),
                        format!(
                            "pattern loop iteration limit exceeded ({} iterations) at line {}: possible infinite loop",
                            MAX_PATTERN_LOOP_ITERATIONS, spec.line
                        ),
                    ));
                    break;
                }
                env.push();
                let (nodes, used, body_failure) =
                    eval_scope(body, &[], data, loop_cursor, limit, env, types, stack);
                env.pop();
                out.extend(nodes);
                loop_cursor = loop_cursor.saturating_add(used);
                if let Some(body_failure) = body_failure {
                    failure = Some(body_failure);
                    break;
                }
                env.set_pos(loop_cursor);
                for action in step {
                    if let Err(message) = eval_var_action(action, env) {
                        failure = Some((
                            spec.name.clone(),
                            format!("line {}: {}", action.line, message),
                        ));
                        break 'pattern_loop;
                    }
                }
            }
            env.pop();
            cursor = loop_cursor;
            if let Some(failure) = failure {
                return (out, cursor.saturating_sub(start), Some(failure));
            }
            continue;
        }
        // .hexpat variable actions: declarations, assignments and fn call
        // statements execute in place (honoring the branch condition
        // checked above) and produce no field node; the cursor and any
        // pending bitfield run are untouched.
        if is_var_action(spec) {
            env.set_pos(cursor);
            if let Kind::Seek(expr) = &spec.kind {
                match env.eval(expr).and_then(seek_value) {
                    Ok(target) if target <= limit.min(data.len() as u64) => {
                        cursor = target;
                        continue;
                    }
                    Ok(target) => {
                        let message = format!(
                            "'$ = ...' seeks past the end of the stream (0x{target:08X})"
                        );
                        let mut failed = node(spec, cursor, 0, None, Vec::new());
                        failed.error = Some(message.clone());
                        out.push(failed);
                        return (
                            out,
                            cursor.saturating_sub(start),
                            Some((spec.name.clone(), message)),
                        );
                    }
                    Err(message) => {
                        let message = format!("line {}: {}", spec.line, message);
                        let mut failed = node(spec, cursor, 0, None, Vec::new());
                        failed.error = Some(message.clone());
                        out.push(failed);
                        return (
                            out,
                            cursor.saturating_sub(start),
                            Some((spec.name.clone(), message)),
                        );
                    }
                }
            }
            match eval_var_action(spec, env) {
                Ok(()) => continue,
                Err(message) => {
                    let message = format!("line {}: {}", spec.line, message);
                    let mut failed = node(spec, cursor, 0, None, Vec::new());
                    failed.error = Some(message.clone());
                    out.push(failed);
                    return (
                        out,
                        cursor.saturating_sub(start),
                        Some((spec.name.clone(), message)),
                    );
                }
            }
        } // .hexpat '@ expr' placement: a calculated pointer inside a
          // struct body is a view (it does not contribute to the struct's
          // size, so the cursor is restored); at the top level the cursor
          // advances past the placed field. Overlays never advance.
        let mut restore_to: Option<u64> = None;
        // Cursor to restore if a placed view fails: a failed view
        // decodes nothing, so it must not move the sequential cursor.
        let mut place_base = cursor;
        if let Some(place) = &spec.place {
            if bit > 0 {
                cursor += (bit + 7) / 8;
                bit = 0;
            }
            place_base = cursor;
            if spec.overlay || env.in_struct() {
                restore_to = Some(cursor);
            }
            env.set_pos(cursor);
            let bound = limit.min(data.len() as u64);
            match resolve_place(place, env) {
                Ok(target) if target <= bound => {
                    cursor = target;
                }
                Ok(target) => {
                    let message = format!(
                        "out of bounds: placement at 0x{target:08X} is past the end of the stream (limit 0x{bound:08X})"
                    );
                    let mut failed = node(spec, target, 0, None, Vec::new());
                    failed.error = Some(message);
                    out.push(failed);
                    // A failed placed view must not stop sequential
                    // decoding: the cursor has not moved.
                    continue;
                }
                Err(message) => {
                    let mut failed = node(spec, cursor, 0, None, Vec::new());
                    failed.error = Some(message);
                    out.push(failed);
                    continue;
                }
            }
            env.set_pos(cursor);
        }
        if restore_to.is_none() && spec.overlay && spec.place.is_none() {
            restore_to = Some(cursor);
        }
        if matches!(spec.kind, Kind::Bits(..)) && spec.place.is_none() {
            let Kind::Bits(n, endian, signed) = &spec.kind else {
                unreachable!("guarded by matches above")
            };
            let need = (bit + *n as u64 + 7) / 8;
            if cursor.saturating_add(need) > limit || *n == 0 {
                let message = oob_msg(need, cursor, limit);
                let mut failed = node(spec, cursor, 0, None, Vec::new());
                failed.error = Some(message.clone());
                out.push(failed);
                return (
                    out,
                    cursor.saturating_sub(start),
                    Some((spec.name.clone(), message)),
                );
            }
            let raw = read_bits(data, cursor as usize, bit, *n, *endian);
            let (template_value, env_value) = if *signed {
                let sv = ((raw << (64 - *n)) as i64) >> (64 - *n);
                (TemplateValue::Int(sv), sv as i128)
            } else {
                (TemplateValue::UInt(raw), raw as i128)
            };
            let mut decoded = node(spec, cursor, need, Some(template_value), Vec::new());
            apply_enum_labels(spec, &mut decoded);
            apply_valid(spec, &mut decoded);
            env.set(&spec.name, ExprValue::Int(env_value));
            env.set_size(&spec.name, (*n as u64).div_ceil(8));
            out.push(decoded);
            flush_deferred(env, data, types, stack, &mut out, false);
            bit += *n as u64;
            if bit % 8 == 0 {
                cursor += bit / 8;
                bit = 0;
            }
            continue;
        }
        if bit > 0 {
            cursor += (bit + 7) / 8;
            bit = 0;
        }
        env.set_pos(cursor);
        match eval_field(spec, cursor, data, limit, env, types, stack) {
            Ok((mut decoded, next)) => {
                bind_field(env, spec, &decoded);
                apply_enum_labels(spec, &mut decoded);
                apply_valid(spec, &mut decoded);
                out.push(decoded);
                cursor = restore_to.unwrap_or(next);
                // A just-bound field may unblock instances deferred from
                // this scope's subtrees (e.g. `_parent.x` conditions).
                flush_deferred(env, data, types, stack, &mut out, false);
                env.set_pos(cursor);
            }
            Err((mut partial, message)) => {
                if partial.error.is_none() {
                    partial.error = Some(message.clone());
                }
                apply_enum_labels(spec, &mut partial);
                apply_valid(spec, &mut partial);
                let name = partial.name.clone();
                out.push(partial);
                if spec.place.is_some() {
                    // A placed view decodes at a calculated offset and
                    // restores the cursor, so its failure cannot corrupt
                    // sequential decoding: keep going like ImHex does.
                    cursor = place_base;
                    continue;
                }
                return (out, cursor.saturating_sub(start), Some((name, message)));
            }
        }
    }
    if bit > 0 {
        cursor += (bit + 7) / 8;
    }
    eval_instances(
        &pending,
        data,
        limit,
        env,
        types,
        stack,
        &mut instance_nodes,
    );
    out.extend(instance_nodes);
    flush_deferred(env, data, types, stack, &mut out, false);
    (out, cursor.saturating_sub(start), None)
}

/// Evaluate a .hexpat union body: every member decodes at the same
/// offset, the used size is the maximum member size, and members keep
/// their own offsets/lengths. A member that fails (e.g. out of bounds)
/// keeps its error node but does not stop the other members; the scope
/// reports a scope failure only when no member decoded at all (and at
/// least one member was attempted), mirroring eval_scope's contract.
#[allow(clippy::too_many_arguments)]
fn eval_union_scope(
    fields: &[FieldSpec],
    data: &[u8],
    start: u64,
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> (Vec<FieldNode>, u64, Option<(String, String)>) {
    let mut out: Vec<FieldNode> = Vec::new();
    let mut used_max = 0u64;
    let mut any_success = false;
    let mut first_failure: Option<(String, String)> = None;
    for spec in fields {
        env.set_pos(start);
        if let Some(cond) = &spec.condition {
            match env.eval(cond) {
                Ok(value) => {
                    if !is_truthy(value) {
                        continue;
                    }
                }
                Err(message) => {
                    let mut failed = node(spec, start, 0, None, Vec::new());
                    failed.error = Some(message.clone());
                    out.push(failed);
                    if first_failure.is_none() {
                        first_failure = Some((spec.name.clone(), message));
                    }
                    continue;
                }
            }
        }
        // .hexpat variable actions in a union: executed in member order
        // at the union offset, no node, no size contribution.
        if is_var_action(spec) {
            env.set_pos(start);
            if matches!(spec.kind, Kind::Seek(_)) {
                continue;
            }
            match eval_var_action(spec, env) {
                Ok(()) => continue,
                Err(message) => {
                    let message = format!("line {}: {}", spec.line, message);
                    let mut failed = node(spec, start, 0, None, Vec::new());
                    failed.error = Some(message.clone());
                    out.push(failed);
                    if first_failure.is_none() {
                        first_failure = Some((spec.name.clone(), message));
                    }
                    continue;
                }
            }
        } // .hexpat placement inside a union member: seek for this member
          // only; other members still decode at the union start.
        let mut member_start = start;
        if let Some(place) = &spec.place {
            env.set_pos(start);
            let bound = limit.min(data.len() as u64);
            match resolve_place(place, env) {
                Ok(target) if target <= bound => {
                    member_start = target;
                }
                Ok(target) => {
                    let message = format!(
                        "out of bounds: placement at 0x{target:08X} is past the end of the stream (limit 0x{bound:08X})"
                    );
                    let mut failed = node(spec, target, 0, None, Vec::new());
                    failed.error = Some(message.clone());
                    out.push(failed);
                    if first_failure.is_none() {
                        first_failure = Some((spec.name.clone(), message));
                    }
                    continue;
                }
                Err(message) => {
                    let mut failed = node(spec, start, 0, None, Vec::new());
                    failed.error = Some(message.clone());
                    out.push(failed);
                    if first_failure.is_none() {
                        first_failure = Some((spec.name.clone(), message));
                    }
                    continue;
                }
            }
        }
        if matches!(spec.kind, Kind::Bits(..)) && spec.place.is_none() {
            let Kind::Bits(n, endian, signed) = &spec.kind else {
                unreachable!("guarded by matches above")
            };
            let need = (*n as u64).div_ceil(8);
            if start.saturating_add(need) > limit || *n == 0 {
                let message = oob_msg(need, start, limit);
                let mut failed = node(spec, start, 0, None, Vec::new());
                failed.error = Some(message.clone());
                out.push(failed);
                if first_failure.is_none() {
                    first_failure = Some((spec.name.clone(), message));
                }
                continue;
            }
            let raw = read_bits(data, start as usize, 0, *n, *endian);
            let (template_value, env_value) = if *signed {
                let sv = ((raw << (64 - *n)) as i64) >> (64 - *n);
                (TemplateValue::Int(sv), sv as i128)
            } else {
                (TemplateValue::UInt(raw), raw as i128)
            };
            let mut decoded = node(spec, start, need, Some(template_value), Vec::new());
            apply_enum_labels(spec, &mut decoded);
            apply_valid(spec, &mut decoded);
            env.set(&spec.name, ExprValue::Int(env_value));
            env.set_size(&spec.name, need);
            used_max = used_max.max(need);
            any_success = true;
            out.push(decoded);
            flush_deferred(env, data, types, stack, &mut out, false);
            continue;
        }
        env.set_pos(member_start);
        match eval_field(spec, member_start, data, limit, env, types, stack) {
            Ok((mut decoded, next)) => {
                bind_field(env, spec, &decoded);
                apply_enum_labels(spec, &mut decoded);
                apply_valid(spec, &mut decoded);
                used_max = used_max.max(next.saturating_sub(start));
                any_success = true;
                out.push(decoded);
                flush_deferred(env, data, types, stack, &mut out, false);
                env.set_pos(start);
            }
            Err((mut partial, message)) => {
                if partial.error.is_none() {
                    partial.error = Some(message.clone());
                }
                apply_enum_labels(spec, &mut partial);
                apply_valid(spec, &mut partial);
                out.push(partial);
                if first_failure.is_none() {
                    first_failure = Some((spec.name.clone(), message));
                }
            }
        }
    }
    let failure = if any_success { None } else { first_failure };
    (out, used_max, failure)
}

/// Sequential scope for structs, overlapping scope for unions.
#[allow(clippy::too_many_arguments)]
fn eval_body_scope(
    body: &TypeDef,
    data: &[u8],
    start: u64,
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> (Vec<FieldNode>, u64, Option<(String, String)>) {
    env.enter_struct();
    let result = if body.is_union {
        eval_union_scope(&body.fields, data, start, limit, env, types, stack)
    } else {
        eval_scope(
            &body.fields,
            &body.instances,
            data,
            start,
            limit,
            env,
            types,
            stack,
        )
    };
    env.leave_struct();
    result
}

fn first_child_error(children: &[FieldNode]) -> Option<String> {
    children
        .iter()
        .find_map(|c| c.error.clone().map(|e| format!("{}: {e}", c.name)))
}

/// Attach `enum:` labels to a field node and, for primitive arrays, to each
/// element node.
fn apply_enum_labels(spec: &FieldSpec, node: &mut FieldNode) {
    let Some(labels) = &spec.enum_labels else {
        return;
    };
    let key = match &node.value {
        Some(TemplateValue::UInt(v)) => Some(*v as i128),
        Some(TemplateValue::Int(v)) => Some(*v as i128),
        _ => None,
    };
    if let Some(key) = key {
        node.enum_label = labels.get(&key).cloned();
    }
    for child in &mut node.children {
        apply_enum_labels(spec, child);
    }
}

/// Bytes consumed and bytes exposed as the value for a `bytes`/`str` field.
/// A terminator is consumed but not included in the value.
fn byte_span(
    count: &Option<Count>,
    terminator: Option<u8>,
    eos: bool,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
) -> Result<(u64, usize), String> {
    let at = (offset.min(limit).min(data.len() as u64)) as usize;
    let avail = (limit.min(data.len() as u64)).saturating_sub(offset) as usize;
    if let Some(term) = terminator {
        // terminator alone reads up to the terminator inclusively; with an
        // explicit size the region is fixed and the value ends at the first
        // terminator inside it (Kaitai `strz` with `size:`).
        let fixed = match count {
            Some(c) => Some(resolve_count(c, env)?),
            None => None,
        };
        let span = fixed.map_or(avail, |n| (n as usize).min(avail));
        let region = &data[at..at + span];
        let value_len = region
            .iter()
            .position(|b| *b == term)
            .unwrap_or(region.len());
        let consumed = fixed.unwrap_or((value_len + 1).min(span) as u64);
        return Ok((consumed, value_len));
    }
    if eos && count.is_none() {
        return Ok((avail as u64, avail));
    }
    let n = count
        .as_ref()
        .ok_or_else(|| "bytes/str requires a size".to_string())
        .and_then(|c| resolve_count(c, env))?;
    Ok((n, n as usize))
}

/// Decode a .hexpat pointer field: the integer storage at `offset`
/// (already placement-adjusted by the caller) holds a stream-relative
/// target offset; the pointee is decoded there as a `*`name` child.
/// The returned next offset advances past the storage only. A failing
/// dereference keeps the storage node and errors the child.
fn eval_pointer_field(
    spec: &FieldSpec,
    pointee: &FieldSpec,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    let total = limit.min(data.len() as u64);
    let fail = |partial: FieldNode, msg: String| Err((partial, msg));
    if pointee.pointer.is_some() {
        return fail(
            node(spec, offset, 0, None, Vec::new()),
            "nested pointers are not supported".to_string(),
        );
    }
    let prim = match &spec.kind {
        Kind::Prim(p @ (Prim::UInt(_) | Prim::Int(_)), _) => *p,
        _ => {
            return fail(
                node(spec, offset, 0, None, Vec::new()),
                "pointer storage type must be an integer type".to_string(),
            )
        }
    };
    let size = prim.size() as u64;
    if offset.saturating_add(size) > total {
        return fail(
            node(spec, offset, 0, None, Vec::new()),
            oob_msg(size, offset, total),
        );
    }
    let at = offset as usize;
    let value = decode(&spec.kind, &spec.type_name, &data[at..at + size as usize]);
    let mut decoded = node(spec, offset, size, Some(value.clone()), Vec::new());
    let child_name = format!("*{}", spec.name);
    let child_failed = |c: FieldNode, msg: String| {
        let mut c = c;
        c.name = child_name.clone();
        if c.error.is_none() {
            c.error = Some(msg);
        }
        c
    };
    let stored = match &value {
        TemplateValue::UInt(v) => Ok(*v),
        TemplateValue::Int(v) if *v >= 0 => Ok(*v as u64),
        TemplateValue::Int(_) => Err("pointer target is negative".to_string()),
        _ => Err("pointer storage did not decode to an integer".to_string()),
    };
    let child = match stored {
        Err(message) => child_failed(node(pointee, 0, 0, None, Vec::new()), message),
        Ok(rel) => match env.io_base().checked_add(rel) {
            None => child_failed(
                node(pointee, u64::MAX, 0, None, Vec::new()),
                "out of bounds: pointer target overflow".to_string(),
            ),
            Some(target) if target > total => child_failed(
                node(pointee, target, 0, None, Vec::new()),
                format!(
                    "out of bounds: pointer target 0x{target:08X}, have {total} bytes in the stream"
                ),
            ),
            Some(target) => match eval_field(pointee, target, data, limit, env, types, stack) {
                Ok((mut c, _next)) => {
                    apply_enum_labels(pointee, &mut c);
                    apply_valid(pointee, &mut c);
                    c.name = child_name.clone();
                    c
                }
                Err((c, msg)) => child_failed(c, msg),
            },
        },
    };
    decoded.children = vec![child];
    Ok((decoded, offset + size))
}

fn eval_field(
    spec: &FieldSpec,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    if spec.repeat_while.is_some() {
        return eval_repeat_while(spec, offset, data, limit, env, types, stack);
    }
    if spec.repeat_until.is_some() {
        return eval_repeat_until(spec, offset, data, limit, env, types, stack);
    }
    if spec.repeat_count.is_some() {
        return eval_repeat_span(spec, offset, data, limit, env, types, stack);
    }
    if spec.repeat_eos && matches!(spec.kind, Kind::Str { .. } | Kind::Bytes { .. }) {
        return eval_repeat_eos_span(spec, offset, data, limit, env, types, stack);
    }
    if let Some(pointee) = &spec.pointer {
        return eval_pointer_field(spec, pointee, offset, data, limit, env, types, stack);
    }
    let total = limit.min(data.len() as u64);
    let fail = |partial: FieldNode, msg: String| Err((partial, msg));

    match &spec.kind {
        Kind::Unsupported(message) => {
            fail(node(spec, offset, 0, None, Vec::new()), message.clone())
        }
        Kind::VarDecl { .. } | Kind::VarAssign { .. } | Kind::FnCall(_) | Kind::Seek(_) => fail(
            node(spec, offset, 0, None, Vec::new()),
            "variable declarations, assignments and fn call statements cannot be decoded as fields"
                .to_string(),
        ),
        Kind::ForIn { .. } => fail(
            node(spec, offset, 0, None, Vec::new()),
            "range-for loops are only supported in top-level pattern scopes".to_string(),
        ),
        Kind::PatternLoop { .. } => fail(
            node(spec, offset, 0, None, Vec::new()),
            "pattern loops are only supported in pattern scopes".to_string(),
        ),
        Kind::Bits(..) | Kind::Value(_) => fail(
            node(spec, offset, 0, None, Vec::new()),
            "bit and value fields cannot be decoded here".to_string(),
        ),
        Kind::Prim(prim, _endian) => {
            let size = prim.size() as u64;
            let count = if spec.repeat_eos {
                Some(total.saturating_sub(offset) / size)
            } else {
                match &spec.count {
                    None => None,
                    Some(c) => match resolve_count(c, env) {
                        Ok(n) => Some(n),
                        Err(e) => return fail(node(spec, offset, 0, None, Vec::new()), e),
                    },
                }
            };
            match count {
                None => {
                    if offset.saturating_add(size) > total {
                        return fail(
                            node(spec, offset, 0, None, Vec::new()),
                            oob_msg(size, offset, total),
                        );
                    }
                    let at = offset as usize;
                    let raw = &data[at..at + size as usize];
                    let value = decode(&spec.kind, &spec.type_name, raw);
                    let mut decoded = node(spec, offset, size, Some(value), Vec::new());
                    if let Some(expected) = &spec.contents {
                        decoded.error = contents_mismatch(expected, raw);
                    }
                    Ok((decoded, offset + size))
                }
                Some(count) => {
                    let need = match count.checked_mul(size) {
                        Some(n) => n,
                        None => {
                            return fail(
                                node(spec, offset, 0, None, Vec::new()),
                                "array size overflow".to_string(),
                            )
                        }
                    };
                    if offset.saturating_add(need) > total {
                        return fail(
                            node(spec, offset, 0, None, Vec::new()),
                            oob_msg(need, offset, total),
                        );
                    }
                    let base = base_type_name(&spec.type_name).to_string();
                    let mut children = Vec::with_capacity(count.min(1024) as usize);
                    for i in 0..count {
                        let at = offset + i * size;
                        let start = at as usize;
                        let value = decode(
                            &spec.kind,
                            &spec.type_name,
                            &data[start..start + size as usize],
                        );
                        let mut child = node(spec, at, size, Some(value), Vec::new());
                        child.name = format!("{}[{i}]", spec.name);
                        child.type_name = base.clone();
                        children.push(child);
                    }
                    Ok((node(spec, offset, need, None, children), offset + need))
                }
            }
        }
        Kind::Bytes { count, terminator } => {
            let (n, value_len) = match byte_span(
                count,
                *terminator,
                spec.repeat_eos,
                offset,
                data,
                limit,
                env,
            ) {
                Ok(span) => span,
                Err(e) => return fail(node(spec, offset, 0, None, Vec::new()), e),
            };
            if offset.saturating_add(n) > total {
                return fail(
                    node(spec, offset, 0, None, Vec::new()),
                    oob_msg(n, offset, total),
                );
            }
            let at = offset as usize;
            let bytes = data[at..at + value_len].to_vec();
            let mut decoded = node(
                spec,
                offset,
                n,
                Some(TemplateValue::Bytes(bytes.clone())),
                Vec::new(),
            );
            if let Some(expected) = &spec.contents {
                decoded.error = contents_mismatch(expected, &bytes);
            }
            Ok((decoded, offset + n))
        }
        Kind::Str {
            size: count,
            terminator,
            encoding,
        } => {
            let (n, value_len) = match byte_span(
                count,
                *terminator,
                spec.repeat_eos,
                offset,
                data,
                limit,
                env,
            ) {
                Ok(span) => span,
                Err(e) => return fail(node(spec, offset, 0, None, Vec::new()), e),
            };
            if offset.saturating_add(n) > total {
                return fail(
                    node(spec, offset, 0, None, Vec::new()),
                    oob_msg(n, offset, total),
                );
            }
            let at = offset as usize;
            let raw = &data[at..at + value_len];
            let mut decoded = node(
                spec,
                offset,
                n,
                Some(TemplateValue::Str(decode_str(raw, encoding))),
                Vec::new(),
            );
            if let StrEnc::Other(name) = encoding {
                decoded.type_name = format!("{} ({name})", spec.type_name);
            }
            if let Some(expected) = &spec.contents {
                decoded.error = contents_mismatch(expected, raw);
            }
            Ok((decoded, offset + n))
        }
        Kind::Switch { on, arms } => {
            let value = match env.eval(on) {
                Ok(v) => v,
                Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
            };
            let Some(arm) = choose_switch_case(&value, arms) else {
                // Kaitai: an unmatched switch without a default leaves the
                // field null and reads nothing; with `size:` the raw bytes are
                // exposed instead.
                return match &spec.size {
                    Some(count) => {
                        let n = match resolve_count(count, env) {
                            Ok(n) => n,
                            Err(message) => {
                                return fail(node(spec, offset, 0, None, Vec::new()), message)
                            }
                        };
                        if offset.saturating_add(n) > total {
                            return fail(
                                node(spec, offset, 0, None, Vec::new()),
                                oob_msg(n, offset, total),
                            );
                        }
                        let at = offset as usize;
                        let bytes = data[at..at + n as usize].to_vec();
                        Ok((
                            node(
                                spec,
                                offset,
                                n,
                                Some(TemplateValue::Bytes(bytes)),
                                Vec::new(),
                            ),
                            offset + n,
                        ))
                    }
                    None => Ok((node(spec, offset, 0, None, Vec::new()), offset)),
                };
            };
            if let Some((prim, pend)) = arm.prim {
                let size = prim.size() as u64;
                let bound_n = match spec_bound_size(spec, env) {
                    Ok(n) => n,
                    Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
                };
                let span = bound_n.map_or(size, |n| n.max(size));
                if offset.saturating_add(span) > total {
                    return fail(
                        node(spec, offset, 0, None, Vec::new()),
                        oob_msg(span, offset, total),
                    );
                }
                let at = offset as usize;
                let raw = &data[at..at + size as usize];
                let value = decode(&Kind::Prim(prim, pend), &arm.type_name, raw);
                let mut decoded = node(spec, offset, span, Some(value), Vec::new());
                decoded.type_name = arm.type_name.clone();
                return Ok((decoded, offset + span));
            }
            if let Some((nbits, bendian)) = arm.bits_target {
                let need = ((nbits as u64) + 7) / 8;
                let bound_n = match spec_bound_size(spec, env) {
                    Ok(n) => n,
                    Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
                };
                let span = bound_n.map_or(need, |n| n.max(need));
                if offset.saturating_add(span) > total || nbits == 0 {
                    return fail(
                        node(spec, offset, 0, None, Vec::new()),
                        oob_msg(span, offset, total),
                    );
                }
                let value = read_bits(data, offset as usize, 0, nbits, bendian);
                let mut decoded = node(
                    spec,
                    offset,
                    span,
                    Some(TemplateValue::UInt(value)),
                    Vec::new(),
                );
                decoded.type_name = arm.type_name.clone();
                return Ok((decoded, offset + span));
            }
            if arm.bytes_target || arm.str_target.is_some() {
                let bound_n = match spec_bound_size(spec, env) {
                    Ok(n) => n,
                    Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
                };
                if let Some(n) = bound_n {
                    if offset.saturating_add(n) > total {
                        return fail(
                            node(spec, offset, 0, None, Vec::new()),
                            oob_msg(n, offset, total),
                        );
                    }
                }
                let sub_limit = bound_n.map_or(limit, |n| offset.saturating_add(n).min(limit));
                let (consumed, value_len) = if spec.size.is_none()
                    && arm.str_target.as_ref().is_some_and(|(_, t)| t.is_none())
                    && !arm.bytes_target
                {
                    // Bare `str` target: everything to the (sub)stream end.
                    let avail = sub_limit.min(total).saturating_sub(offset);
                    (avail, avail as usize)
                } else if spec.size.is_none() && arm.bytes_target {
                    let avail = sub_limit.min(total).saturating_sub(offset);
                    (avail, avail as usize)
                } else {
                    let term = arm.str_target.as_ref().and_then(|(_, t)| *t);
                    match byte_span(&spec.size, term, false, offset, data, sub_limit, env) {
                        Ok(span) => span,
                        Err(e) => return fail(node(spec, offset, 0, None, Vec::new()), e),
                    }
                };
                let span = bound_n.map_or(consumed, |n| n.max(consumed));
                if offset.saturating_add(span) > total {
                    return fail(
                        node(spec, offset, 0, None, Vec::new()),
                        oob_msg(span, offset, total),
                    );
                }
                let at = offset as usize;
                let raw = &data[at..at + value_len];
                let value = if arm.bytes_target {
                    TemplateValue::Bytes(raw.to_vec())
                } else {
                    let enc = arm.str_target.as_ref().map(|(e, _)| e.clone()).unwrap_or(StrEnc::Utf8);
                    TemplateValue::Str(decode_str(raw, &enc))
                };
                let mut decoded = node(spec, offset, span, Some(value), Vec::new());
                decoded.type_name = arm.type_name.clone();
                return Ok((decoded, offset + span));
            }
            let chosen = arm.type_name.clone();
            let call_args = match eval_type_params(&arm.params, env) {
                Ok(args) => args,
                Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
            };
            // Repeated fields bound each element; single fields bound the
            // whole substream (and consume it fully, Kaitai-style).
            let size_n = match spec_bound_size(spec, env) {
                Ok(n) => n,
                Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
            };
            let repeated = spec.count.is_some() || spec.repeat_eos;
            let (sub_limit, io_size) = if repeated {
                (limit, None)
            } else {
                match size_n {
                    Some(n) => (offset.saturating_add(n).min(limit), Some(n)),
                    None => (limit, None),
                }
            };
            if let Some(io_size) = io_size {
                env.push_io(io_size, offset);
            }
            let mut result = eval_user_type(
                spec, &chosen, &chosen, offset, data, sub_limit, env, types, stack, &call_args,
                size_n,
            );
            if io_size.is_some() {
                env.pop_io();
            }
            if !repeated {
                if let (Some(n), Ok((bounded_node, next))) = (size_n, &mut result) {
                    bounded_node.len = n;
                    *next = offset + n;
                }
            }
            let display = if spec.count.is_some() || spec.repeat_eos {
                spec.type_name.clone()
            } else {
                chosen
            };
            match &mut result {
                Ok((node, _)) | Err((node, _)) => node.type_name = display,
            }
            result
        }
        Kind::User(name) => {
            let element_type = base_type_name(&spec.type_name)
                .split('(')
                .next()
                .unwrap_or(&spec.type_name)
                .to_string();
            let call_args = match eval_type_params(&spec.type_params, env) {
                Ok(args) => args,
                Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
            };
            let size_n = match spec_bound_size(spec, env) {
                Ok(n) => n,
                Err(message) => return fail(node(spec, offset, 0, None, Vec::new()), message),
            };
            let repeated = spec.count.is_some() || spec.repeat_eos;
            let (sub_limit, io_size) = if repeated {
                (limit, None)
            } else {
                match size_n {
                    Some(n) => (offset.saturating_add(n).min(limit), Some(n)),
                    None => (limit, None),
                }
            };
            if let Some(io_size) = io_size {
                env.push_io(io_size, offset);
            }
            let mut result = eval_user_type(
                spec,
                name,
                &element_type,
                offset,
                data,
                sub_limit,
                env,
                types,
                stack,
                &call_args,
                size_n,
            );
            if io_size.is_some() {
                env.pop_io();
            }
            if !repeated {
                if let (Some(n), Ok((bounded_node, next))) = (size_n, &mut result) {
                    bounded_node.len = n;
                    *next = offset + n;
                }
            }
            result
        }
    }
}

/// The `size:` bound of a user/switch field, when declared.
fn spec_bound_size(spec: &FieldSpec, env: &mut Env) -> Result<Option<u64>, String> {
    match &spec.size {
        Some(count) => resolve_count(count, env).map(Some),
        None => Ok(None),
    }
}


/// Decode elements while the `repeat_while` condition holds, evaluated
/// before each element with `_io.pos` at the element start (so peek
/// expressions such as `_read_unsigned(_io.pos, 1)` see the next element).
fn eval_repeat_while(
    spec: &FieldSpec,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    let cond = spec.repeat_while.as_ref().expect("caller checked repeat_while");
    let total = limit.min(data.len() as u64);
    let mut single = spec.clone();
    single.repeat_while = None;
    let mut container = node(spec, offset, 0, None, Vec::new());
    let mut cursor = offset;
    let mut i = 0usize;
    while cursor < total {
        env.push();
        env.set("_index", ExprValue::Int(i as i128));
        env.set_pos(cursor);
        let cont = match env.eval(cond) {
            Ok(value) => is_truthy(value),
            Err(message) => {
                env.pop();
                container.len = cursor - offset;
                container.error = Some(message.clone());
                return Err((container, message));
            }
        };
        if !cont {
            env.pop();
            break;
        }
        let (mut child, next) = match eval_field(&single, cursor, data, limit, env, types, stack) {
            Ok(decoded) => decoded,
            Err((mut partial, message)) => {
                env.pop();
                if partial.error.is_none() {
                    partial.error = Some(message.clone());
                }
                partial.name = format!("{}[{i}]", spec.name);
                container.children.push(partial);
                container.len = cursor - offset;
                return Err((container, message));
            }
        };
        env.pop();
        let used = next - cursor;
        child.name = format!("{}[{i}]", spec.name);
        container.children.push(child);
        container.len += used;
        cursor = next;
        i += 1;
        if used == 0 {
            break;
        }
    }
    container.len = cursor - offset;
    Ok((container, cursor))
}

/// Decode one scalar element at a time until the `repeat: until` expression
/// is true (inclusive) or the data runs out, exactly like `repeat: eos`
/// (a trailing short element is kept with its out-of-bounds error).
/// `_` is the element's value and `_index` its 0-based position, both
/// local to the element's scope.
fn eval_repeat_until(
    spec: &FieldSpec,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    let until = spec
        .repeat_until
        .as_ref()
        .expect("caller checked repeat_until");
    let total = limit.min(data.len() as u64);
    let mut single = spec.clone();
    single.repeat_until = None;
    single.count = None;
    single.repeat_count = None;
    let mut container = node(spec, offset, 0, None, Vec::new());
    let mut cursor = offset;
    let mut i = 0usize;
    while cursor < total {
        env.push();
        env.set("_index", ExprValue::Int(i as i128));
        env.set_pos(cursor);
        let (mut child, next) = match eval_field(&single, cursor, data, limit, env, types, stack) {
            Ok(decoded) => decoded,
            Err((mut partial, message)) => {
                env.pop();
                if partial.error.is_none() {
                    partial.error = Some(message.clone());
                }
                partial.name = format!("{}[{i}]", spec.name);
                container.children.push(partial);
                container.len = cursor - offset;
                return Err((container, message));
            }
        };
        // Scalar elements bind `_` to the value; user types bind a struct so
        // `_.some_field` works (e.g. GIF's block_type sentinel).
        let stop = match &child.value {
            Some(value) => {
                env.set("_", expr_of(value));
                env.set_pos(next);
                env.eval(until)
            }
            None => {
                env.set("_", struct_of_node(&child));
                env.set_pos(next);
                env.eval(until)
            }
        };
        env.pop();
        let used = next - cursor;
        child.name = format!("{}[{i}]", spec.name);
        container.children.push(child);
        container.len += used;
        cursor = next;
        i += 1;
        match stop {
            Ok(value) => {
                if is_truthy(value) {
                    break;
                }
            }
            Err(message) => {
                container.error = Some(message.clone());
                return Err((container, message));
            }
        }
        // Same zero-progress guard as repeat: eos.
        if used == 0 {
            break;
        }
    }
    container.len = cursor - offset;
    Ok((container, cursor))
}

/// Decode `repeat: expr` on a `bytes`/`str` field: one child node per element,
/// preserving `_index` for the per-element size expression.
fn eval_repeat_span(
    spec: &FieldSpec,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    let count = spec
        .repeat_count
        .as_ref()
        .expect("caller checked repeat_count");
    let n = match resolve_count(count, env) {
        Ok(n) => n,
        Err(message) => return Err((node(spec, offset, 0, None, Vec::new()), message)),
    };
    let mut single = spec.clone();
    single.repeat_count = None;
    single.repeat_eos = false;
    let mut container = node(spec, offset, 0, None, Vec::new());
    let mut cursor = offset;
    for i in 0..n {
        env.push();
        env.set("_index", ExprValue::Int(i as i128));
        env.set_pos(cursor);
        let (mut child, next) = match eval_field(&single, cursor, data, limit, env, types, stack) {
            Ok(decoded) => decoded,
            Err((mut partial, message)) => {
                env.pop();
                if partial.error.is_none() {
                    partial.error = Some(message.clone());
                }
                partial.name = format!("{}[{i}]", spec.name);
                container.children.push(partial);
                container.len = cursor - offset;
                return Err((container, message));
            }
        };
        env.pop();
        child.name = format!("{}[{i}]", spec.name);
        container.children.push(child);
        container.len += next - cursor;
        cursor = next;
    }
    Ok((container, cursor))
}

/// Decode `repeat: eos` on str/bytes: one child per element until the
/// current (sub)stream is exhausted.
fn eval_repeat_eos_span(
    spec: &FieldSpec,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    let total = limit.min(data.len() as u64);
    let mut single = spec.clone();
    single.repeat_eos = false;
    let mut container = node(spec, offset, 0, None, Vec::new());
    let mut cursor = offset;
    let mut i = 0usize;
    while cursor < total {
        env.push();
        env.set("_index", ExprValue::Int(i as i128));
        env.set_pos(cursor);
        let (mut child, next) = match eval_field(&single, cursor, data, limit, env, types, stack) {
            Ok(decoded) => decoded,
            Err((mut partial, message)) => {
                env.pop();
                if partial.error.is_none() {
                    partial.error = Some(message.clone());
                }
                partial.name = format!("{}[{i}]", spec.name);
                container.children.push(partial);
                container.len = cursor - offset;
                return Err((container, message));
            }
        };
        env.pop();
        let used = next - cursor;
        child.name = format!("{}[{i}]", spec.name);
        container.children.push(child);
        container.len += used;
        cursor = next;
        i += 1;
        if used == 0 {
            break;
        }
    }
    Ok((container, cursor))
}

/// Match a switch value against `cases`, falling back to the `_:` arm.
fn choose_switch_case<'a>(value: &ExprValue, arms: &'a [SwitchArm]) -> Option<&'a SwitchArm> {
    let mut default = None;
    for arm in arms {
        match &arm.key {
            None => default = Some(arm),
            Some(CaseKey::Int(k)) => {
                let matched = match value {
                    ExprValue::Int(v) => v == k,
                    ExprValue::Float(v) => *v == *k as f64,
                    ExprValue::Bool(b) => i128::from(*b) == *k,
                    _ => false,
                };
                if matched {
                    return Some(arm);
                }
            }
            Some(CaseKey::Str(k)) => {
                if let ExprValue::Str(v) = value {
                    if v == k {
                        return Some(arm);
                    }
                }
            }
        }
    }
    default
}

/// Evaluate positional type arguments in the caller scope.
fn eval_type_params(params: &[Expr], env: &mut Env) -> Result<Vec<ExprValue>, String> {
    params.iter().map(|e| env.eval(e)).collect()
}

/// Bind evaluated type arguments to the callee params: names in the fresh
/// element scope (recording declared primitive sizes for _sizeof).
fn bind_type_params(env: &mut Env, params: &[ParamDef], args: &[ExprValue]) {
    for (param, value) in params.iter().zip(args.iter()) {
        env.set(&param.name, value.clone());
        if let Some(size) = param.size {
            env.set_size(&param.name, size);
        }
    }
}

/// Evaluate a user type (or a switch arm) at `offset`, handling `repeat:`
/// and the local scope of each element. Shared by `Kind::User` and
/// `Kind::Switch` so cursor/recursion logic lives in one place.
fn eval_user_type(
    spec: &FieldSpec,
    name: &str,
    element_type: &str,
    offset: u64,
    data: &[u8],
    limit: u64,
    env: &mut Env,
    types: &HashMap<String, TypeDef>,
    stack: &mut EvalCtx,
    call_args: &[ExprValue],
    bound_size: Option<u64>,
) -> Result<(FieldNode, u64), (FieldNode, String)> {
    let total = limit.min(data.len() as u64);
    let fail = |partial: FieldNode, msg: String| Err((partial, msg));
    // Re-entering a type at a *different* offset is legitimate (pos-jump
    // instances like ZIP's local_header or ELF next-entry chains); the
    // same type at the same offset would loop forever.
    if stack.stack.iter().any(|(n, o)| n == name && *o == offset) || stack.stack.len() >= 32 {
        return fail(
            node(spec, offset, 0, None, Vec::new()),
            format!("recursive type '{name}' is not supported"),
        );
    }
    let body = match types.get(name) {
        Some(b) => b,
        None => {
            return fail(
                node(spec, offset, 0, None, Vec::new()),
                format!("unknown type '{name}'"),
            )
        }
    };
    if call_args.len() != body.params.len() {
        return fail(
            node(spec, offset, 0, None, Vec::new()),
            format!(
                "type '{name}' expects {} type arguments, got {}",
                body.params.len(),
                call_args.len()
            ),
        );
    }
    let element_type = element_type.to_string();
    let mut container = node(spec, offset, 0, None, Vec::new());
    let count = if spec.repeat_eos {
        None
    } else {
        match &spec.count {
            Some(c) => match resolve_count(c, env) {
                Ok(n) => Some(n),
                Err(e) => return fail(container, e),
            },
            None => None,
        }
    };
    // Stack entries are per element (see branches) so a pos-jump back
    // to an earlier element's offset is not mistaken for recursion.
    if spec.repeat_eos {
        let mut cursor = offset;
        let mut i = 0usize;
        while cursor < total {
            // A declared `size:` bounds each element's substream.
            let elem_limit = bound_size
                .map_or(total, |n| cursor.saturating_add(n).min(total));
            if let Some(n) = bound_size {
                env.push_io(n, cursor);
            }
            env.push_named(&spec.name);
            env.set_scope_offset(cursor);
            env.set("_index", ExprValue::Int(i as i128));
            bind_type_params(env, &body.params, call_args);
            env.set_pos(cursor);
            stack.stack.push((name.to_string(), cursor));
            let (children, used, failure) =
                eval_body_scope(body, data, cursor, elem_limit, env, types, stack);
            stack.stack.pop();
            env.pop();
            if bound_size.is_some() {
                env.pop_io();
            }
            if used == 0 && failure.is_none() && bound_size.is_none() {
                break;
            }
            let advance = bound_size.map_or(used, |n| n.max(used));
            let partial_error = if body.is_union {
                first_child_error(&children)
            } else {
                None
            };
            let mut child = node(spec, cursor, advance, None, children);
            child.name = format!("{}[{i}]", spec.name);
            child.type_name = element_type.clone();
            if let Some((field, msg)) = failure {
                child.error = Some(format!("{field}: {msg}"));
                container.children.push(child);
                break;
            }
            child.error = partial_error;
            container.children.push(child);
            cursor += advance;
            i += 1;
        }
        container.len = cursor - offset;
    } else if let Some(n) = count {
        for i in 0..n {
            // A struct cannot reference parent fields by plain name,
            // so each element starts with a fresh local scope.
            let elem_offset = offset + container.len;
            let elem_limit = bound_size
                .map_or(total, |n| elem_offset.saturating_add(n).min(total));
            if let Some(n) = bound_size {
                env.push_io(n, elem_offset);
            }
            env.push_named(&spec.name);
            env.set_scope_offset(elem_offset);
            env.set("_index", ExprValue::Int(i as i128));
            bind_type_params(env, &body.params, call_args);
            env.set_pos(elem_offset);
            stack.stack.push((name.to_string(), elem_offset));
            let (children, used, failure) =
                eval_body_scope(body, data, elem_offset, elem_limit, env, types, stack);
            stack.stack.pop();
            env.pop();
            if bound_size.is_some() {
                env.pop_io();
            }
            // Bounded elements consume their whole substream.
            let advance = bound_size.map_or(used, |n| n.max(used));
            container.len += advance;
            let partial_error = if body.is_union {
                first_child_error(&children)
            } else {
                None
            };
            let mut child = node(spec, elem_offset, advance, None, children);
            child.name = format!("{}[{i}]", spec.name);
            child.type_name = element_type.clone();
            if let Some((field, msg)) = failure {
                let msg = format!("{field}: {msg}");
                child.error = Some(msg.clone());
                container.children.push(child);
                return fail(container, msg);
            }
            child.error = partial_error;
            container.children.push(child);
        }
    } else {
        env.push_named(&spec.name);
        env.set_scope_offset(offset);
        bind_type_params(env, &body.params, call_args);
        stack.stack.push((name.to_string(), offset));
        let (children, used, failure) =
            eval_body_scope(body, data, offset, total, env, types, stack);
        env.pop();
        container.children = children;
        container.len = used;
        if body.is_union && failure.is_none() {
            container.error = first_child_error(&container.children);
        }
        if let Some((field, msg)) = failure {
            let msg = format!("{field}: {msg}");
            container.error = Some(msg.clone());
            stack.stack.pop();
            return fail(container, msg);
        }
        stack.stack.pop();
    }
    let next = offset + container.len;
    Ok((container, next))
}
#[cfg(test)]
mod tests {
    use super::*;

    fn apply(src: &str, data: &[u8]) -> TemplateTree {
        parse_template(src).unwrap().apply(data)
    }

    fn find<'a>(fields: &'a [FieldNode], name: &str) -> &'a FieldNode {
        fields
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no field {name}"))
    }

    #[test]
    fn primitives_both_endians() {
        let data = [0x12, 0x34, 0x56, 0x78, 0xFF, 0xFE, 0xFE, 0xFF, 0x0A, 0x00];
        let tree = apply("seq:\n  - u2 a\n  - u4be b\n  - s2le c\n  - u1 d\n", &data);
        assert_eq!(tree.consumed, 9);
        assert!(tree.errors.is_empty());
        assert_eq!(
            find(&tree.fields, "a").value,
            Some(TemplateValue::UInt(0x3412))
        );
        assert_eq!(
            find(&tree.fields, "b").value,
            Some(TemplateValue::UInt(0x5678FFFE))
        );
        assert_eq!(find(&tree.fields, "c").value, Some(TemplateValue::Int(-2)));
        assert_eq!(
            find(&tree.fields, "d").value,
            Some(TemplateValue::UInt(0x0A))
        );
        assert_eq!(find(&tree.fields, "a").offset, 0);
        assert_eq!(find(&tree.fields, "b").offset, 2);
        assert_eq!(find(&tree.fields, "c").offset, 6);
        assert_eq!(find(&tree.fields, "d").offset, 8);
    }

    #[test]
    fn per_field_endian_overrides_meta() {
        let data = [0x01, 0x02, 0x03, 0x04, 0x00, 0x00, 0xC0, 0x3F];
        let tree = apply(
            "meta:\n  endian: be\nseq:\n  - u2be a\n  - u2le b\n  - f4le f\n",
            &data,
        );
        assert_eq!(
            find(&tree.fields, "a").value,
            Some(TemplateValue::UInt(0x0102))
        );
        assert_eq!(
            find(&tree.fields, "b").value,
            Some(TemplateValue::UInt(0x0403))
        );
        assert_eq!(
            find(&tree.fields, "f").value,
            Some(TemplateValue::Float(1.5))
        );
        let parsed = parse_template("meta:\n  endian: be\nseq:\n  - u2 a\n").unwrap();
        assert_eq!(parsed.endian(), Endian::Big);
        assert_eq!(parsed.id(), None);
    }

    #[test]
    fn array_by_literal_and_by_earlier_field() {
        let data = [
            0x03, 0xAA, 0xBB, 0xCC, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
        ];
        let tree = apply("seq:\n  - u1 n\n  - u1[n] pixels\n  - u2[4] words\n", &data);
        let pixels = find(&tree.fields, "pixels");
        assert_eq!(pixels.type_name, "u1[n]");
        assert_eq!(pixels.len, 3);
        assert_eq!(pixels.children.len(), 3);
        assert_eq!(pixels.children[0].name, "pixels[0]");
        assert_eq!(pixels.children[2].value, Some(TemplateValue::UInt(0xCC)));
        let words = find(&tree.fields, "words");
        assert_eq!(words.offset, 4);
        assert_eq!(words.len, 8);
        assert_eq!(words.children[1].value, Some(TemplateValue::UInt(0x0403)));
        assert_eq!(tree.consumed, 12);
        assert_eq!(tree.consumed, data.len() as u64);
    }

    #[test]
    fn zero_length_array_is_still_a_node() {
        let tree = apply("seq:\n  - u1[0] none\n", &[]);
        assert_eq!(tree.fields.len(), 1);
        assert_eq!(tree.fields[0].name, "none");
        assert_eq!(tree.fields[0].len, 0);
        assert!(tree.fields[0].children.is_empty());
        assert_eq!(tree.consumed, 0);
    }

    #[test]
    fn nested_user_type_offsets_and_lengths() {
        let data = [0x7F, 0x01, 0x00, 0xFF, 0xFF];
        let tree = apply(
            "seq:\n  - u1 flag\n  - point origin\ntypes:\n  point:\n    seq:\n      - s2 x\n      - s2 y\n",
            &data,
        );
        let origin = find(&tree.fields, "origin");
        assert_eq!(origin.type_name, "point");
        assert_eq!(origin.offset, 1);
        assert_eq!(origin.len, 4);
        assert_eq!(origin.value, None);
        assert_eq!(origin.children.len(), 2);
        assert_eq!(origin.children[0].name, "x");
        assert_eq!(origin.children[0].offset, 1);
        assert_eq!(origin.children[0].value, Some(TemplateValue::Int(1)));
        assert_eq!(origin.children[1].offset, 3);
        assert_eq!(origin.children[1].value, Some(TemplateValue::Int(-1)));
        assert_eq!(tree.consumed, 5);
    }

    #[test]
    fn user_type_array_elements() {
        let data = [1, 0, 2, 0, 3, 0, 4, 0];
        let tree = apply(
            "seq:\n  - point[2] pts\ntypes:\n  point:\n    seq:\n      - u2le x\n      - u2le y\n",
            &data,
        );
        let pts = find(&tree.fields, "pts");
        assert_eq!(pts.len, 8);
        assert_eq!(pts.children.len(), 2);
        assert_eq!(pts.children[0].name, "pts[0]");
        assert_eq!(pts.children[0].offset, 0);
        assert_eq!(pts.children[0].len, 4);
        assert_eq!(
            pts.children[0].children[1].value,
            Some(TemplateValue::UInt(2))
        );
        assert_eq!(pts.children[1].offset, 4);
    }

    #[test]
    fn bytes_field_and_hex_count() {
        let data = [0x04, b'h', b'i', 0x00, 0xFF, 0xAA];
        let tree = apply(
            "seq:\n  - u1 n\n  - bytes[n] label\n  - bytes[0x1] tail\n",
            &data,
        );
        let label = find(&tree.fields, "label");
        assert_eq!(label.type_name, "bytes[n]");
        assert_eq!(label.offset, 1);
        assert_eq!(label.len, 4);
        assert_eq!(
            label.value,
            Some(TemplateValue::Bytes(b"hi\0\xff".to_vec()))
        );
        assert_eq!(find(&tree.fields, "tail").len, 1);
    }

    #[test]
    fn floats_decode_both_endians() {
        let mut data = Vec::new();
        data.extend_from_slice(&1.5f32.to_le_bytes());
        data.extend_from_slice(&(-2.25f64).to_be_bytes());
        let tree = apply("seq:\n  - f4 a\n  - f8be b\n", &data);
        assert_eq!(
            find(&tree.fields, "a").value,
            Some(TemplateValue::Float(1.5))
        );
        assert_eq!(
            find(&tree.fields, "b").value,
            Some(TemplateValue::Float(-2.25))
        );
    }

    #[test]
    fn user_types_with_primitive_prefixes() {
        let src = "seq:\n  - frame a\n  - settings b\n  - user_info c\ntypes:\n  frame:\n    seq:\n      - u2 x\n  settings:\n    seq:\n      - u1 y\n  user_info:\n    seq:\n      - u1 z\n";
        let data = [0x34, 0x12, 0xAA, 0xBB];
        let tree = apply(src, &data);
        let a = find(&tree.fields, "a");
        assert_eq!(a.type_name, "frame");
        assert_eq!(a.offset, 0);
        assert_eq!(a.len, 2);
        assert_eq!(a.children[0].value, Some(TemplateValue::UInt(0x1234)));
        let b = find(&tree.fields, "b");
        assert_eq!(b.type_name, "settings");
        assert_eq!(b.offset, 2);
        assert_eq!(b.len, 1);
        assert_eq!(b.children[0].value, Some(TemplateValue::UInt(0xAA)));
        let c = find(&tree.fields, "c");
        assert_eq!(c.type_name, "user_info");
        assert_eq!(c.offset, 3);
        assert_eq!(c.len, 1);
        assert_eq!(tree.consumed, 4);
    }
    #[test]
    fn out_of_bounds_keeps_partial_tree() {
        let data = [0x01, 0x02];
        let tree = apply("seq:\n  - u1 a\n  - u4 b\n  - u1 never\n", &data);
        assert_eq!(tree.fields.len(), 2);
        assert_eq!(find(&tree.fields, "a").value, Some(TemplateValue::UInt(1)));
        let bad = find(&tree.fields, "b");
        assert_eq!(bad.offset, 1);
        assert_eq!(bad.len, 0);
        assert_eq!(bad.value, None);
        assert_eq!(
            bad.error.as_deref(),
            Some("out of bounds: need 4 bytes at 0x00000001, have 1")
        );
        assert_eq!(tree.consumed, 1);
        assert_eq!(tree.errors.len(), 1);
        assert!(tree.errors[0].contains("out of bounds"));
    }

    #[test]
    fn out_of_bounds_in_nested_type_propagates() {
        let data = [0x01, 0x02];
        let tree = apply(
            "seq:\n  - u1 flag\n  - point p\ntypes:\n  point:\n    seq:\n      - u2 x\n      - u2 y\n",
            &data,
        );
        let p = find(&tree.fields, "p");
        assert_eq!(p.offset, 1);
        assert_eq!(p.len, 0);
        assert!(p.error.is_some());
        assert_eq!(p.children.len(), 1);
        assert_eq!(
            p.children[0].error.as_deref(),
            Some("out of bounds: need 2 bytes at 0x00000001, have 1")
        );
        assert_eq!(tree.fields.len(), 2);
    }

    #[test]
    fn parse_errors_carry_line_numbers() {
        let cases = [
            ("seq:\n  - u3 x\n", 2, "unknown type"),
            ("seq:\n  - u1[n] x\n", 2, "unknown field"),
            ("seq:\n  - u1 x\n  - u1 x\n", 3, "duplicate field name"),
            (
                "meta:\n  endian: middle\nseq:\n  - u1 x\n",
                2,
                "invalid meta endian",
            ),
            ("seq:\n  - u1[-1] x\n", 2, "invalid array count"),
            (
                "seq:\n  - f4 a\n  - u1[a] b\n",
                3,
                "not an unsigned integer",
            ),
            ("seq:\n  u1 x\n", 2, "must start with '-'"),
            ("seq:\n  - missing x\n", 2, "unknown type"),
            (
                "types:\n  point:\n    seq:\n      - s2 x\nseq:\n  - p origin\n",
                6,
                "unknown type",
            ),
            ("types:\n  bytes:\n    seq:\n      - u1 x\n", 2, "reserved"),
        ];
        for (src, line, needle) in cases {
            let err = parse_template(src).unwrap_err();
            assert_eq!(err.line, line, "source: {src:?}, error: {err}");
            assert!(
                err.message.contains(needle),
                "source: {src:?}, error: {err}"
            );
        }
    }

    #[test]
    fn comments_and_extra_spaces_are_tolerated() {
        let src = "# leading comment\nmeta:\n    id: sample   # trailing comment\n    endian:   le\nseq:\n  -   u2   a\n\n  - u1 b\n";
        let tree = apply(src, &[0x34, 0x12, 0x56]);
        assert_eq!(parse_template(src).unwrap().id(), Some("sample"));
        assert_eq!(
            find(&tree.fields, "a").value,
            Some(TemplateValue::UInt(0x1234))
        );
        assert_eq!(
            find(&tree.fields, "b").value,
            Some(TemplateValue::UInt(0x56))
        );
    }

    #[test]
    fn png_like_buffer() {
        let mut data = Vec::new();
        data.extend_from_slice(&0x8950_4E47u32.to_be_bytes()); // magic
        data.extend_from_slice(&320u16.to_be_bytes()); // width
        data.extend_from_slice(&240u16.to_be_bytes()); // height
        data.extend_from_slice(&13u32.to_be_bytes()); // chunk length
        data.extend_from_slice(b"hello\0\xff\x10"); // 8-byte label
        data.extend_from_slice(&0x1234_5678u32.to_be_bytes()); // chunk CRC
        assert_eq!(data.len(), 24);
        let src = "meta:\n  id: png\n  endian: be\nseq:\n  - u4 magic\n  - u2 width\n  - u2 height\n  - chunk[1] chunks\ntypes:\n  chunk:\n    seq:\n      - u4 length\n      - bytes[8] label\n      - u4 crc\n";
        let tree = apply(src, &data);
        assert_eq!(tree.consumed, 24);
        assert_eq!(
            find(&tree.fields, "magic").value,
            Some(TemplateValue::UInt(0x8950_4E47))
        );
        assert_eq!(
            find(&tree.fields, "width").value,
            Some(TemplateValue::UInt(320))
        );
        assert_eq!(
            find(&tree.fields, "height").value,
            Some(TemplateValue::UInt(240))
        );
        let chunks = find(&tree.fields, "chunks");
        assert_eq!(chunks.offset, 8);
        assert_eq!(chunks.len, 16);
        assert_eq!(chunks.children.len(), 1);
        let part = &chunks.children[0];
        assert_eq!(part.offset, 8);
        assert_eq!(part.len, 16);
        assert_eq!(part.children[0].name, "length");
        assert_eq!(part.children[0].offset, 8);
        assert_eq!(part.children[0].value, Some(TemplateValue::UInt(13)));
        assert_eq!(part.children[1].name, "label");
        assert_eq!(part.children[1].offset, 12);
        assert_eq!(
            part.children[1].value,
            Some(TemplateValue::Bytes(b"hello\0\xff\x10".to_vec()))
        );
        assert_eq!(part.children[2].offset, 20);
        assert_eq!(
            part.children[2].value,
            Some(TemplateValue::UInt(0x1234_5678))
        );
    }
}
