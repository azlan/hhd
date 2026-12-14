//! Kaitai-style expression subset used by the `.ksy` compiler.
//!
//! Supports integer/float/bool/string literals (hex, binary, `_` separators,
//! decimal floats with optional fraction/exponent), 
//! list literals, identifiers, `_root`/`_parent`/`this` scope references,
//! `_io.size`/`_io.pos`/`_io.eof`, `_sizeof(x)` / `x._sizeof` byte lengths,
//! member access (`foo.bar`), calls
//! (`.to_s()`/`.to_i()`/`.length()`), indexing (`bytes[0]`), unary
//! `-`/`not`, the usual arithmetic, comparison, bitwise, shift and logical
//! operators, parentheses and a ternary. Binding powers (loose -> tight) are:
//! ternary, `or`, `and`, `not`, comparisons, `|`, `^`, `&`, shifts,
//! `+ -`, `* / %`, unary `-`. All identifiers except explicitly scoped ones
//! resolve in the current scope only, matching the template DSL's local-scope
//! rule.

use std::collections::HashMap;
use std::fmt;

/// A value produced by an expression.
#[derive(Debug, Clone)]
pub enum Value {
    Int(i128),
    /// Unsigned 128-bit integer (signed fields use two's-complement bits).
    /// Decoding and comparison/to_s are supported; arithmetic reports a
    /// clear error rather than truncating to the engine's i128.
    WideInt(u128),
    /// Floating-point number (float literal or float field). Compared
    /// bitwise so `Eq` stays total (0.0 != -0.0, NaN == NaN here).
    Float(f64),
    Bool(bool),
    /// Text decoded from a str field; comparable with == / != only.
    Str(String),
    /// Raw bytes of a bytes field; comparable with a list of integers.
    Bytes(Vec<u8>),
    /// Elements of an inline list literal (ksy array comparisons).
    List(Vec<Value>),
    /// Fields and instances of a decoded user type, for foo.bar access.
    Struct(StructVal),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::WideInt(a), Self::WideInt(b)) => a == b,
            (Self::WideInt(a), Self::Int(b)) | (Self::Int(b), Self::WideInt(a)) => {
                *a == (*b as u128)
            }
            (Self::WideInt(a), Self::Bool(b)) | (Self::Bool(b), Self::WideInt(a)) => {
                *a == u128::from(*b)
            }
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Struct(a), Self::Struct(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

/// Field values of a decoded user type plus the byte length of each field
/// (and of the struct itself), backing `foo._sizeof` member access.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StructVal {
    pub fields: HashMap<String, Value>,
    pub sizes: HashMap<String, u64>,
    /// Absolute offset of each field, backing `field._io` resolution.
    pub offsets: HashMap<String, u64>,
    /// Absolute offset of the struct node itself, when known.
    pub offset: Option<u64>,
    /// Total decoded byte length of the struct node, when known.
    pub len: Option<u64>,
    /// Arena scope id of the scope this struct was decoded in, when known.
    /// Backs lazy member resolution: a member missing from this snapshot
    /// may be a lazily-registered instance of that scope.
    pub scope_id: Option<usize>,
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(v) => write!(f, "{v}"),
            Self::WideInt(v) => write!(f, "{v}"),
            Self::Float(v) => write!(f, "{v}"),
            Self::Bool(v) => write!(f, "{}", if *v { "true" } else { "false" }),
            Self::Str(v) => write!(f, "\"{v}\""),
            Self::Bytes(bytes) => write!(f, "bytes({})", bytes.len()),
            Self::List(items) => {
                write!(f, "[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            Self::Struct(_) => write!(f, "{{...}}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Root,
    /// `_parent` chains: the payload is how many live scopes to step
    /// up from the innermost (1 = the immediate parent scope).
    Parent(u32),
    This,
    Io,
}

impl Scope {
    fn keyword(self) -> &'static str {
        match self {
            Self::Root => "_root",
            Self::Parent(_) => "_parent",
            Self::This => "this",
            Self::Io => "_io",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    /// Comma operator: evaluates both sides, yields the right one.
    Comma,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    fn text(self) -> &'static str {
        match self {
            Self::Comma => ",",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Mod => "%",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::And => "and",
            Self::Or => "or",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Int(i128),
    /// Float literal bits (keeps Node: Eq; f64 itself is not Eq).
    Float(u64),
    Bool(bool),
    Str(String),
    Ident(String),
    Scope(Scope),
    Scoped(Scope, String),
    Neg(Box<Node>),
    Not(Box<Node>),
    /// `_sizeof(expr)`: decoded byte length of a previously decoded field.
    Sizeof(Box<Node>),
    /// `_offsetof(expr)`: absolute offset of a previously decoded field.
    Offsetof(Box<Node>),
    /// Built-in helper call (`_read_unsigned`, `_pow`, ...): the .hexpat
    /// front-end translates `std::mem::read_unsigned` and friends to these.
    FuncCall {
        name: String,
        args: Vec<Node>,
    },
    List(Vec<Node>),
    Member {
        base: Box<Node>,
        field: String,
    },
    Call {
        base: Box<Node>,
        method: String,
        args: Vec<Node>,
    },
    Index {
        base: Box<Node>,
        index: Box<Node>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Node>,
        rhs: Box<Node>,
    },
    Ternary {
        cond: Box<Node>,
        yes: Box<Node>,
        no: Box<Node>,
    },
}

/// A parsed expression, reusable across documents and scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    node: Node,
}

impl Expr {
    /// Evaluate in `env`. Plain names resolve in the current (innermost)
    /// scope; `_root.`/`_parent.`/`this.` may reach other scopes.
    pub fn eval(&self, env: &mut Env) -> Result<Value, String> {
        env.eval(self)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Float(f64),
    Int(i128),
    Str(String),
    Word(String),
    Sym(String),
}

/// Lex one quoted string (single or double quotes, backslash escapes).
fn lex_string(src: &str, start: usize, quote: char) -> Result<(String, usize), String> {
    let mut out = String::new();
    let mut chars = src[start..].char_indices();
    while let Some((off, c)) = chars.next() {
        if c == quote {
            return Ok((out, start + off + c.len_utf8()));
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some((_, esc)) = chars.next() else {
            return Err("trailing backslash in string literal".into());
        };
        match esc {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            'x' => {
                let mut hex = String::new();
                for _ in 0..2 {
                    let Some((_, h)) = chars.next() else {
                        return Err("invalid hex escape in string literal".into());
                    };
                    hex.push(h);
                }
                let byte = u8::from_str_radix(&hex, 16)
                    .map_err(|_| format!("invalid hex escape '\\x{hex}' in string literal"))?;
                out.push(byte as char);
            }
            other => return Err(format!("unsupported escape '\\{other}' in string literal")),
        }
    }
    Err("unterminated string literal".into())
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            if c == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i == start {
                    return Err("invalid hexadecimal literal".into());
                }
                let digits = src[start..i].replace('_', "");
                out.push(Tok::Int(
                    i128::from_str_radix(&digits, 16)
                        .map_err(|_| "hexadecimal literal is too large".to_string())?,
                ));
            } else if c == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'b' | b'B') {
                i += 2;
                let start = i;
                while i < bytes.len() && matches!(bytes[i], b'0' | b'1' | b'_') {
                    i += 1;
                }
                if i == start {
                    return Err("invalid binary literal".into());
                }
                let digits = src[start..i].replace('_', "");
                out.push(Tok::Int(
                    i128::from_str_radix(&digits, 2)
                        .map_err(|_| "binary literal is too large".to_string())?,
                ));
            } else {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                // Float: fraction (`.` + digit, so `12.to_i` stays a
                // method call) and/or exponent, e.g. 0.0001, 1.0e-5, 1e5.
                let mut is_float = false;
                if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    let mut j = i + 1;
                    if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j].is_ascii_digit() {
                        is_float = true;
                        i = j;
                        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                            i += 1;
                        }
                    }
                }
                let text = src[start..i].replace('_', "");
                if is_float {
                    out.push(Tok::Float(
                        text.parse::<f64>()
                            .map_err(|_| format!("invalid float literal '{text}'"))?,
                    ));
                } else {
                    out.push(Tok::Int(
                        text.parse::<i128>()
                            .map_err(|_| "integer literal is too large".to_string())?,
                    ));
                }
            }
        } else if c == b'"' || c == b'\'' {
            let (value, next) = lex_string(src, i + 1, c as char)?;
            out.push(Tok::Str(value));
            i = next;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Word(src[start..i].to_string()));
        } else if c == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                let mut j = i + 1;
                if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_digit() {
                    i = j;
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
            }
            let text = src[start..i].replace('_', "");
            out.push(Tok::Float(
                text.parse::<f64>()
                    .map_err(|_| format!("invalid float literal '{text}'"))?,
            ));
        } else {
            let two = if i + 1 < bytes.len() {
                &src[i..i + 2]
            } else {
                ""
            };
            if matches!(two, "==" | "!=" | "<=" | ">=" | "<<" | ">>") {
                out.push(Tok::Sym(two.to_string()));
                i += 2;
            } else {
                let ch = c as char;
                if !"+-*/%()?:.&|!^<>[],".contains(ch) {
                    return Err(format!("unexpected character '{ch}' in expression"));
                }
                out.push(Tok::Sym(ch.to_string()));
                i += 1;
            }
        }
    }
    Ok(out)
}

/// Binding power of the comma operator: looser than a ternary, but
/// tighter than a statement separator. Call arguments parse above it.
const COMMA_BP: u8 = 5;

fn binding_power(tok: &Tok) -> Option<(u8, BinOp)> {
    let (bp, op) = match tok {
        Tok::Sym(s) if s == "," => (COMMA_BP, BinOp::Comma),
        Tok::Word(w) if w == "or" => (20, BinOp::Or),
        Tok::Word(w) if w == "and" => (30, BinOp::And),
        Tok::Sym(s) if s == "==" => (40, BinOp::Eq),
        Tok::Sym(s) if s == "!=" => (40, BinOp::Ne),
        Tok::Sym(s) if s == "<" => (40, BinOp::Lt),
        Tok::Sym(s) if s == "<=" => (40, BinOp::Le),
        Tok::Sym(s) if s == ">" => (40, BinOp::Gt),
        Tok::Sym(s) if s == ">=" => (40, BinOp::Ge),
        Tok::Sym(s) if s == "|" => (50, BinOp::BitOr),
        Tok::Sym(s) if s == "^" => (60, BinOp::BitXor),
        Tok::Sym(s) if s == "&" => (70, BinOp::BitAnd),
        Tok::Sym(s) if s == "<<" => (80, BinOp::Shl),
        Tok::Sym(s) if s == ">>" => (80, BinOp::Shr),
        Tok::Sym(s) if s == "+" => (90, BinOp::Add),
        Tok::Sym(s) if s == "-" => (90, BinOp::Sub),
        Tok::Sym(s) if s == "*" => (100, BinOp::Mul),
        Tok::Sym(s) if s == "/" => (100, BinOp::Div),
        Tok::Sym(s) if s == "%" => (100, BinOp::Mod),
        _ => return None,
    };
    Some((bp, op))
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn take(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn expect(&mut self, sym: &str) -> Result<(), String> {
        match self.take() {
            Some(Tok::Sym(s)) if s == sym => Ok(()),
            other => Err(format!("expected '{sym}', found {}", describe(other.as_ref()))),
        }
    }

    fn parse_bp(&mut self, min_bp: u8) -> Result<Node, String> {
        let mut lhs = self.parse_prefix()?;
        loop {
            if self.peek() == Some(&Tok::Sym("[".to_string())) {
                self.take();
                let index = self.parse_bp(0)?;
                self.expect("]")?;
                lhs = Node::Index {
                    base: Box::new(lhs),
                    index: Box::new(index),
                };
                continue;
            }
            if self.peek() == Some(&Tok::Sym(".".to_string())) {
                self.take();
                let field = match self.take() {
                    Some(Tok::Word(name)) => name,
                    other => {
                        return Err(format!(
                            "expected a field name after '.', found {}",
                            describe(other.as_ref())
                        ))
                    }
                };
                if self.peek() == Some(&Tok::Sym("(".to_string())) {
                    self.take();
                    let mut args = Vec::new();
                    if self.peek() == Some(&Tok::Sym(")".to_string())) {
                        self.take();
                    } else {
                        loop {
                            args.push(self.parse_bp(COMMA_BP + 1)?);
                            match self.take() {
                                Some(Tok::Sym(s)) if s == "," => continue,
                                Some(Tok::Sym(s)) if s == ")" => break,
                                other => {
                                    return Err(format!(
                                        "expected ',' or ')' in call, found {}",
                                        describe(other.as_ref())
                                    ))
                                }
                            }
                        }
                    }
                    lhs = Node::Call {
                        base: Box::new(lhs),
                        method: field,
                        args,
                    };
                } else if matches!(field.as_str(), "to_i" | "to_s" | "length") {
                    // Kaitai allows zero-arg method calls without parens
                    // (e.g. header_type::bitmap_info_header.to_i).
                    lhs = Node::Call {
                        base: Box::new(lhs),
                        method: field,
                        args: Vec::new(),
                    };
                } else {
                    lhs = Node::Member {
                        base: Box::new(lhs),
                        field,
                    };
                }
                continue;
            }
            if self.peek() == Some(&Tok::Sym("?".to_string())) {
                if min_bp > 10 {
                    break;
                }
                self.take();
                let yes = self.parse_bp(COMMA_BP + 1)?;
                self.expect(":")?;
                let no = self.parse_bp(10)?;
                lhs = Node::Ternary {
                    cond: Box::new(lhs),
                    yes: Box::new(yes),
                    no: Box::new(no),
                };
                continue;
            }
            let Some((bp, op)) = self.peek().and_then(binding_power) else {
                break;
            };
            if bp < min_bp {
                break;
            }
            self.take();
            let rhs = self.parse_bp(bp + 1)?;
            lhs = Node::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_prefix(&mut self) -> Result<Node, String> {
        match self.take() {
            Some(Tok::Float(v)) => Ok(Node::Float(v.to_bits())),
            Some(Tok::Int(v)) => Ok(Node::Int(v)),
            Some(Tok::Str(s)) => Ok(Node::Str(s)),
            Some(Tok::Word(w)) => match w.as_str() {
                "true" => Ok(Node::Bool(true)),
                "false" => Ok(Node::Bool(false)),
                "not" => Ok(Node::Not(Box::new(self.parse_bp(35)?))),
                "_root" | "_parent" | "this" | "_io" => {
                    let mut scope = match w.as_str() {
                        "_root" => Scope::Root,
                        "_parent" => Scope::Parent(1),
                        "this" => Scope::This,
                        _ => Scope::Io,
                    };
                    // Multi-level `_parent._parent.…` chains: each extra
                    // `.` + `_parent` segment steps one more scope up.
                    if let Scope::Parent(levels) = &mut scope {
                        while self.peek() == Some(&Tok::Sym(".".to_string()))
                            && self.toks.get(self.pos + 1)
                                == Some(&Tok::Word("_parent".to_string()))
                        {
                            self.take();
                            self.take();
                            *levels += 1;
                        }
                    }
                    if self.peek() == Some(&Tok::Sym(".".to_string())) {
                        self.take();
                        let field = match self.take() {
                            Some(Tok::Word(name)) => name,
                            other => {
                                return Err(format!(
                                    "expected a field name after '{}', found {}",
                                    scope.keyword(),
                                    describe(other.as_ref())
                                ))
                            }
                        };
                        if scope == Scope::Io && !matches!(field.as_str(), "size" | "pos" | "eof") {
                            return Err(format!("unknown _io field '{field}'"));
                        }
                        Ok(Node::Scoped(scope, field))
                    } else {
                        Ok(Node::Scope(scope))
                    }
                }
                "_sizeof" | "_offsetof"
                    if self.peek() == Some(&Tok::Sym("(".to_string())) =>
                {
                    let is_sizeof = w == "_sizeof";
                    self.take();
                    let inner = self.parse_bp(0)?;
                    self.expect(")")?;
                    Ok(if is_sizeof {
                        Node::Sizeof(Box::new(inner))
                    } else {
                        Node::Offsetof(Box::new(inner))
                    })
                }
                "_read_unsigned" | "_read_signed" | "_read_string" | "_pow" | "_min" | "_max"
                | "_abs" | "_call_fn" | "_find_sequence" | "_find_sequence_in_range"
                | "_find_string" | "_find_string_in_range" | "_member_count" | "_strlen"
                | "_substr" | "_starts_with" | "_ends_with" | "_contains" | "_to_str"
                    if self.peek() == Some(&Tok::Sym("(".to_string())) =>
                {
                    self.take(); // '('
                    let mut args = Vec::new();
                    if self.peek() == Some(&Tok::Sym(")".to_string())) {
                        self.take();
                    } else {
                        loop {
                            args.push(self.parse_bp(COMMA_BP + 1)?);
                            match self.take() {
                                Some(Tok::Sym(s)) if s == "," => continue,
                                Some(Tok::Sym(s)) if s == ")" => break,
                                other => {
                                    return Err(format!(
                                        "expected ',' or ')' in call to '{w}', found {}",
                                        describe(other.as_ref())
                                    ))
                                }
                            }
                        }
                    }
                    Ok(Node::FuncCall {
                        name: w.to_string(),
                        args,
                    })
                }
                "and" | "or" => Err(format!("unexpected keyword '{w}'")),
                _ => Ok(Node::Ident(w)),
            },
            Some(Tok::Sym(s)) if s == "-" => Ok(Node::Neg(Box::new(self.parse_bp(111)?))),
            Some(Tok::Sym(s)) if s == "+" => self.parse_prefix(),
            Some(Tok::Sym(s)) if s == "!" => Ok(Node::Not(Box::new(self.parse_bp(35)?))),
            Some(Tok::Sym(s)) if s == "(" => {
                let inner = self.parse_bp(0)?;
                self.expect(")")?;
                Ok(inner)
            }
            Some(Tok::Sym(s)) if s == "[" => {
                let mut items = Vec::new();
                if self.peek() == Some(&Tok::Sym("]".to_string())) {
                    self.take();
                } else {
                    loop {
                        items.push(self.parse_bp(COMMA_BP + 1)?);
                        match self.take() {
                            Some(Tok::Sym(s)) if s == "," => continue,
                            Some(Tok::Sym(s)) if s == "]" => break,
                            other => {
                                return Err(format!(
                                    "expected ',' or ']' in list, found {}",
                                    describe(other.as_ref())
                                ))
                            }
                        }
                    }
                }
                Ok(Node::List(items))
            }
            other => Err(format!("expected an expression, found {}", describe(other.as_ref()))),
        }
    }
}

fn describe(tok: Option<&Tok>) -> String {
    match tok {
        Some(Tok::Float(v)) => format!("'{v}'"),
        Some(Tok::Int(v)) => format!("'{v}'"),
        Some(Tok::Str(s)) => format!("\"{s}\""),
        Some(Tok::Word(w)) => format!("'{w}'"),
        Some(Tok::Sym(s)) => format!("'{s}'"),
        None => "end of expression".to_string(),
    }
}

/// Parse a Kaitai-style expression. Returns a human-readable error on bad
/// syntax; it never panics.
pub fn parse_expr(src: &str) -> Result<Expr, String> {
    let toks = lex(src)?;
    let mut parser = Parser { toks, pos: 0 };
    let node = parser.parse_bp(0)?;
    if parser.pos != parser.toks.len() {
        return Err(format!(
            "unexpected token {} after expression",
            describe(parser.peek())
        ));
    }
    Ok(Expr { node })
}

/// Snapshot of the (sub)stream stack: (sizes, bases, absolute pos).
pub(crate) type IoSnapshot = (Vec<u64>, Vec<u64>, u64);

/// A lazily-registered instance (Kaitai `instances:` semantics): stored
/// unevaluated in its declaring scope, resolved on first reference in that
/// scope's context, then cached (value or failure) for later references.
#[derive(Debug, Clone)]
enum LazyKind {
    /// `value:` instance: resolution is evaluating this expression.
    Value(Expr),
    /// Typed/`pos:` instance: resolution is owned by the template engine's
    /// deferred queue; lookups report "not yet resolved" until it binds a
    /// concrete value here.
    Template,
}

#[derive(Debug, Clone)]
enum LazyState {
    Unresolved,
    Resolving,
    Resolved(Value),
    Failed(String),
}

#[derive(Debug, Clone)]
struct LazyInstance {
    kind: LazyKind,
    /// Scope-stack (arena ids) at registration; the declaring scope is last.
    chain: Vec<usize>,
    /// (Sub)stream state at registration, restored while resolving.
    io: IoSnapshot,
    state: LazyState,
    /// Set when an expression actually referenced this instance.
    referenced: bool,
}

/// Declared type of a mutable pattern variable (.hexpat locals/globals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VarType {
    UInt(u32),
    SInt(u32),
    Float(u32),
    Bool,
    Str,
    Bytes,
    Struct,
    /// 'auto' (or an untyped fn parameter): the kind is inferred from the
    /// first assigned value and later assignments must match it.
    Any,
}

impl VarType {
    fn display(&self) -> String {
        match self {
            Self::UInt(bits) => format!("u{bits}"),
            Self::SInt(bits) => format!("s{bits}"),
            Self::Float(bits) => format!("float{bits}"),
            Self::Bool => "bool".to_string(),
            Self::Str => "string".to_string(),
            Self::Bytes => "bytes".to_string(),
            Self::Struct => "struct".to_string(),
            Self::Any => "auto".to_string(),
        }
    }

    fn byte_size(&self) -> Option<u64> {
        match self {
            Self::UInt(bits) | Self::SInt(bits) | Self::Float(bits) => {
                Some((*bits as u64).div_ceil(8))
            }
            Self::Bool => Some(1),
            _ => None,
        }
    }

    fn default_value(&self) -> Value {
        match self {
            Self::Float(_) => Value::Float(0.0),
            Self::Bool | Self::UInt(_) | Self::SInt(_) | Self::Any => Value::Int(0),
            Self::Str => Value::Str(String::new()),
            Self::Bytes => Value::Bytes(Vec::new()),
            Self::Struct => Value::Struct(StructVal::default()),
        }
    }
}

/// A variable assignment operator (.hexpat assignment statements).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl AssignOp {
    fn binop(self) -> Option<BinOp> {
        match self {
            Self::Set => None,
            Self::Add => Some(BinOp::Add),
            Self::Sub => Some(BinOp::Sub),
            Self::Mul => Some(BinOp::Mul),
            Self::Div => Some(BinOp::Div),
            Self::Mod => Some(BinOp::Mod),
            Self::BitAnd => Some(BinOp::BitAnd),
            Self::BitOr => Some(BinOp::BitOr),
            Self::BitXor => Some(BinOp::BitXor),
            Self::Shl => Some(BinOp::Shl),
            Self::Shr => Some(BinOp::Shr),
        }
    }
}

/// Assignment target in a .hexpat statement: a plain variable ('x = ...'),
/// a struct member ('a.b = ...', chains allowed) or an array element
/// ('arr[i] = ...', combinable with members: 'arr[i].b = ...').
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AssignTarget {
    Var(String),
    Member { base: Box<AssignTarget>, name: String },
    Element { base: Box<AssignTarget>, index: Expr },
}

impl AssignTarget {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Var(name) => name.clone(),
            Self::Member { base, name } => format!("{}.{}", base.describe(), name),
            Self::Element { base, .. } => format!("{}[]", base.describe()),
        }
    }
}

/// One compiled .hexpat fn body, executed by Env at a call site so
/// assignments to caller-visible variables take effect.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FnBody {
    pub(crate) params: Vec<FnParam>,
    pub(crate) stmts: Vec<FnStmt>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FnParam {
    pub(crate) name: String,
    pub(crate) ty: VarType,
}

/// A local placed pattern declaration (Type name @ expr;) inside a fn
/// body. The pattern is decoded at the placed offset when the statement
/// executes; the decoded node's fields become members of the local struct
/// variable.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedDecl {
    pub(crate) name: String,
    pub(crate) type_name: String,
    pub(crate) place: Expr,
    /// True for a user pattern type; false for an engine primitive.
    pub(crate) user_type: bool,
    pub(crate) line: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FnStmt {
    /// Decode a pattern at a placement inside a fn body (see PlacedDecl).
    PlacedDecl(PlacedDecl),
    Decl {
        name: String,
        ty: VarType,
        init: Option<Expr>,
    },
    Assign {
        target: AssignTarget,
        op: AssignOp,
        expr: Expr,
    },
    Expr(Expr),
    /// '{ ... }' block: declarations inside stay local to the block,
    /// assignments still search outward (globals/locals mutate).
    Block(Vec<FnStmt>),
    If {
        cond: Expr,
        then: Vec<FnStmt>,
        otherwise: Vec<FnStmt>,
    },
    While {
        cond: Expr,
        body: Vec<FnStmt>,
    },
    DoWhile {
        cond: Expr,
        body: Vec<FnStmt>,
    },
    For {
        init: Option<Box<FnStmt>>,
        cond: Option<Expr>,
        step: Option<Box<FnStmt>>,
        body: Vec<FnStmt>,
    },
    /// Range-for (`for (x in array) { ... }`): binds one element per
    /// iteration in a fresh scope.
    ForIn {
        var: String,
        iterable: Expr,
        body: Vec<FnStmt>,
    },
    Return(Option<Expr>),
    Break,
    Continue,
}

/// Elements of a range-for iterable: arrays/lists, bytes, strings and
/// struct fields (sorted by name so enum-style iteration is deterministic).
pub(crate) fn value_items(value: Value, what: &str) -> Result<Vec<Value>, String> {
    match value {
        Value::List(items) => Ok(items),
        Value::Bytes(bytes) => Ok(bytes
            .into_iter()
            .map(|b| Value::Int(i128::from(b)))
            .collect()),
        Value::Str(s) => Ok(s
            .chars()
            .map(|c| Value::Int(i128::from(c as u32)))
            .collect()),
        Value::Struct(s) => {
            let mut fields: Vec<_> = s.fields.into_iter().collect();
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            Ok(fields.into_iter().map(|(_, value)| value).collect())
        }
        other => Err(format!(
            "'for {what} in ...' needs an array, string, bytes or struct, got {}",
            short_kind(&other)
        )),
    }
}

/// Hard cap on iterations of any single loop execution in a .hexpat fn
/// body, so a pattern conditioned on a never-changing value cannot spin
/// forever evaluating one field.
pub(crate) const MAX_FN_LOOP_ITERATIONS: u64 = 1_000_000;

/// Control flow yielded by executing fn statements.
#[derive(Debug, Clone, PartialEq)]
enum FnFlow {
    Normal,
    Break,
    Continue,
    Return(Value),
}

fn loop_limit_error(fname: &str) -> String {
    format!(
        "loop iteration limit exceeded in function '{fname}': exceeded {} iterations (possible infinite loop)",
        MAX_FN_LOOP_ITERATIONS
    )
}

/// Scope stack for expression evaluation. Scopes live in an arena (ids stay
/// stable after a scope is popped, so lazy instances can be resolved later
/// in their declaring context); `stack` holds the live arena ids, root
/// first. The last live scope is the one a plain identifier resolves in.
#[derive(Debug, Clone)]
pub struct Env {
    scopes: Vec<HashMap<String, Value>>,
    stack: Vec<usize>,
    /// Decoded byte length per bound name, parallel to the arena (for _sizeof).
    field_sizes: Vec<HashMap<String, u64>>,
    /// Absolute offset per bound name, parallel to the arena (for `x._io`).
    field_offsets: Vec<HashMap<String, u64>>,
    /// Lazily-registered instances per arena scope.
    lazy: Vec<HashMap<String, LazyInstance>>,
    /// Children pushed per arena scope: parent id -> field name -> child ids
    /// in push order (links struct snapshots to their declaring scopes).
    child_scopes: Vec<HashMap<String, Vec<usize>>>,
    /// Per arena scope: (parent id, field name, index among same-name pushes).
    scope_links: Vec<Option<(usize, String, usize)>>,
    /// Absolute start offset of each scope (backing 'addressof(this)').
    scope_offsets: Vec<Option<u64>>,
    /// Instances currently being resolved, for cycle detection/reporting.
    resolving: Vec<(usize, String)>,
    /// Current stream position, exposed as `_io.pos`.
    pos: u64,
    /// Sizes of the active (sub)streams; the last one backs `_io.size`.
    sizes: Vec<u64>,
    /// Absolute offsets where the active substreams start; positions inside a
    /// bounded substream are relative to its start.
    bases: Vec<u64>,
    /// Document bytes backing '_read_unsigned' and friends (empty unless the
    /// template engine provided them via 'set_data').
    data: std::rc::Rc<[u8]>,
    /// Mutable pattern variables per arena scope (.hexpat locals/globals),
    /// parallel to 'scopes'. Plain-name lookup falls back to enclosing
    /// live scopes for variables and, in .hexpat, fields.
    variables: Vec<HashMap<String, Value>>,
    /// Declared types of 'variables', parallel to the arena.
    variable_types: Vec<HashMap<String, VarType>>,
    /// Compiled .hexpat fn bodies callable via '_call_fn(...)'.
    fns: HashMap<String, std::rc::Rc<FnBody>>,
    /// Active '_call_fn' nesting depth (recursion guard).
    fn_depth: usize,
    /// .hexpat: fields of enclosing scopes are visible by plain name
    /// (ImHex exposes top-level patterns as globals); .ksy keeps the
    /// strict `_root`/`_parent` scoping.
    outer_names_visible: bool,
    /// Nesting depth of user-type struct/union bodies. Inside them a
    /// placed field is a view (does not advance the cursor); at the top
    /// level a placement advances like a regular field.
    struct_depth: u32,
}

impl Env {
    /// Create a root-only environment. `size` backs `_io.size`.
    pub fn new(size: u64) -> Self {
        Self {
            scopes: vec![HashMap::new()],
            stack: vec![0],
            field_sizes: vec![HashMap::new()],
            field_offsets: vec![HashMap::new()],
            lazy: vec![HashMap::new()],
            child_scopes: vec![HashMap::new()],
            scope_links: vec![None],
            scope_offsets: vec![Some(0)],
            resolving: Vec::new(),
            pos: 0,
            sizes: vec![size],
            bases: vec![0],
            data: std::rc::Rc::from([]),
            variables: vec![HashMap::new()],
            variable_types: vec![HashMap::new()],
            fns: HashMap::new(),
            fn_depth: 0,
            outer_names_visible: false,
            struct_depth: 0,
        }
    }

    fn fresh_scope(&mut self) -> usize {
        self.scopes.push(HashMap::new());
        self.field_sizes.push(HashMap::new());
        self.field_offsets.push(HashMap::new());
        self.lazy.push(HashMap::new());
        self.child_scopes.push(HashMap::new());
        self.scope_links.push(None);
        self.scope_offsets.push(None);
        self.variables.push(HashMap::new());
        self.variable_types.push(HashMap::new());
        let id = self.scopes.len() - 1;
        self.stack.push(id);
        id
    }

    /// Arena id of the innermost live scope.
    pub(crate) fn scope_id(&self) -> usize {
        *self.stack.last().expect("Env always has a root scope")
    }

    /// Live scope-stack arena ids, root first.
    pub(crate) fn stack_ids(&self) -> Vec<usize> {
        self.stack.clone()
    }

    /// Replace the live scope stack (used to re-enter a declaring scope).
    pub(crate) fn set_stack(&mut self, ids: Vec<usize>) {
        assert!(!ids.is_empty(), "Env stack must not be empty");
        self.stack = ids;
    }

    /// (parent id, field name, same-name index) recorded for a child scope.
    pub(crate) fn scope_link(&self, child: usize) -> Option<(usize, String, usize)> {
        self.scope_links.get(child).cloned().flatten()
    }

    /// Child scope pushed for `name` from `parent` at same-name `index`.
    pub(crate) fn child_scope(&self, parent: usize, name: &str, index: usize) -> Option<usize> {
        self.child_scopes
            .get(parent)
            .and_then(|m| m.get(name))
            .and_then(|v| v.get(index))
            .copied()
    }

    /// Snapshot the (sub)stream stack.
    pub(crate) fn io_snapshot(&self) -> IoSnapshot {
        (self.sizes.clone(), self.bases.clone(), self.pos)
    }

    /// Restore a (sub)stream snapshot.
    pub(crate) fn restore_io(&mut self, snapshot: IoSnapshot) {
        self.sizes = snapshot.0;
        self.bases = snapshot.1;
        self.pos = snapshot.2;
    }

    /// Register a `value:` instance lazily in the current scope.
    pub(crate) fn define_lazy_value(&mut self, name: &str, expr: Expr) {
        let id = self.scope_id();
        let chain = self.stack.clone();
        let io = self.io_snapshot();
        self.lazy[id].entry(name.to_string()).or_insert(LazyInstance {
            kind: LazyKind::Value(expr),
            chain,
            io,
            state: LazyState::Unresolved,
            referenced: false,
        });
    }

    /// Register a typed/`pos:` instance whose resolution the template
    /// engine owns; lookups fail as "not yet resolved" until it binds.
    pub(crate) fn define_lazy_template(&mut self, name: &str) {
        let id = self.scope_id();
        let chain = self.stack.clone();
        let io = self.io_snapshot();
        self.lazy[id].entry(name.to_string()).or_insert(LazyInstance {
            kind: LazyKind::Template,
            chain,
            io,
            state: LazyState::Unresolved,
            referenced: false,
        });
    }

    /// Whether an expression has referenced the lazy instance `name` of
    /// arena scope `scope`.
    pub(crate) fn lazy_referenced(&self, scope: usize, name: &str) -> bool {
        self.lazy
            .get(scope)
            .and_then(|m| m.get(name))
            .is_some_and(|i| i.referenced)
    }

    /// Resolve the lazy instance `name` of arena scope `scope` in its
    /// declaring context (fields decoded later in ancestor arena scopes are
    /// visible, because arena scopes stay live), caching value and failure.
    /// Cyclic references fail with an "instance cycle detected: a -> b -> a"
    /// message instead of recursing forever.
    pub(crate) fn lazy_contains(&self, scope: usize, name: &str) -> bool {
        self.lazy.get(scope).is_some_and(|m| m.contains_key(name))
    }

    fn resolve_lazy(
        &mut self,
        scope: usize,
        name: &str,
        mark_referenced: bool,
    ) -> Result<Value, String> {
        self.resolve_lazy_mode(scope, name, mark_referenced, false)
    }

    /// Like `resolve_lazy` but re-evaluates despite a cached failure (the
    /// template engine's retries after more fields have decoded). Cycle
    /// tracking still applies, so reports start at the attempted instance.
    pub(crate) fn resolve_lazy_fresh(
        &mut self,
        scope: usize,
        name: &str,
        mark_referenced: bool,
    ) -> Result<Value, String> {
        self.resolve_lazy_mode(scope, name, mark_referenced, true)
    }

    fn resolve_lazy_mode(
        &mut self,
        scope: usize,
        name: &str,
        mark_referenced: bool,
        fresh: bool,
    ) -> Result<Value, String> {
        let Some(inst) = self.lazy.get(scope).and_then(|m| m.get(name)).cloned() else {
            return Err(format!("unknown identifier '{name}'"));
        };
        if let LazyState::Resolved(v) = &inst.state {
            return Ok(v.clone());
        }
        if let LazyState::Failed(m) = &inst.state {
            if !fresh {
                return Err(m.clone());
            }
        }
        if matches!(inst.state, LazyState::Resolving)
            || self.resolving.contains(&(scope, name.to_string()))
        {
            let mut names: Vec<String> =
                self.resolving.iter().map(|(_, n)| n.clone()).collect();
            names.push(name.to_string());
            return Err(format!(
                "instance cycle detected: {}",
                names.join(" -> ")
            ));
        }
        if mark_referenced {
            if let Some(i) = self.lazy[scope].get_mut(name) {
                i.referenced = true;
            }
        }
        let LazyKind::Value(expr) = inst.kind else {
            return Err(format!("lazy instance '{name}' is not yet resolved"));
        };
        if let Some(i) = self.lazy[scope].get_mut(name) {
            i.state = LazyState::Resolving;
        }
        self.resolving.push((scope, name.to_string()));
        let saved_stack = self.stack.clone();
        let saved_io = self.io_snapshot();
        self.set_stack(inst.chain.clone());
        self.restore_io(inst.io.clone());
        let result = self.eval(&expr);
        self.set_stack(saved_stack);
        self.restore_io(saved_io);
        self.resolving.retain(|p| *p != (scope, name.to_string()));
        match result {
            Ok(v) => {
                if let Some(i) = self.lazy[scope].get_mut(name) {
                    i.state = LazyState::Resolved(v.clone());
                }
                // Install the concrete binding in the declaring scope
                // (later lookups hit it directly; the lazy cache above
                // already recorded the referenced flag).
                self.scopes[scope].insert(name.to_string(), v.clone());
                self.field_sizes[scope].entry(name.to_string()).or_insert(0);
                Ok(v)
            }
            Err(m) => {
                if let Some(i) = self.lazy[scope].get_mut(name) {
                    i.state = LazyState::Failed(m.clone());
                }
                Err(m)
            }
        }
    }

    /// Absolute base of the innermost (sub)stream.
    pub fn io_base(&self) -> u64 {
        self.bases.last().copied().unwrap_or(0)
    }

    /// Root stream size (`_root._io`); `size()` is the innermost stream's.
    pub fn root_size(&self) -> u64 {
        self.sizes.first().copied().unwrap_or(0)
    }

    /// Total document size, exposed as `_io.size`.
    pub fn size(&self) -> u64 {
        *self.sizes.last().expect("Env always has an io size")
    }

    /// Provide the document bytes for `_read_unsigned`/`_read_string`.
    pub fn set_data(&mut self, data: &[u8]) {
        self.data = std::rc::Rc::from(data);
    }

    /// Set the stream position used by `_io.pos` and `_io.eof`.
    pub fn set_pos(&mut self, pos: u64) {
        self.pos = pos;
    }

    /// Enable plain-name visibility of enclosing scopes' fields (.hexpat).
    pub fn set_outer_names_visible(&mut self, visible: bool) {
        self.outer_names_visible = visible;
    }

    /// Enter/leave a user-type body (calculated-pointer placement scope).
    pub fn enter_struct(&mut self) {
        self.struct_depth += 1;
    }

    pub fn leave_struct(&mut self) {
        self.struct_depth = self.struct_depth.saturating_sub(1);
    }

    /// True inside a user-type body, where '@' is a non-advancing view.
    pub fn in_struct(&self) -> bool {
        self.struct_depth > 0
    }

    /// Current position relative to the innermost substream.
    pub fn pos(&self) -> u64 {
        let base = self.bases.last().copied().unwrap_or(0);
        self.pos.saturating_sub(base)
    }

    /// Enter a bounded substream (`size:` on a user type) starting at the
    /// absolute offset `base`.
    pub fn push_io(&mut self, size: u64, base: u64) {
        self.sizes.push(size);
        self.bases.push(base);
    }

    /// Leave the current substream.
    pub fn pop_io(&mut self) {
        if self.sizes.len() > 1 {
            self.sizes.pop();
            self.bases.pop();
        }
    }

    /// Number of live scopes (at least 1).
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Enter a fresh local scope (e.g. one user-type element). The arena
    /// entry stays alive after `pop` for lazy resolution.
    pub fn push(&mut self) {
        // Plain scopes (fn bodies, blocks, per-element bindings) are not
        // new patterns, so 'addressof(this)' keeps the enclosing pattern's
        // start offset.
        let offset = self.scope_offsets[self.scope_id()];
        let id = self.fresh_scope();
        self.scope_offsets[id] = offset;
    }

    /// Enter a fresh local scope as the `name` child of the current scope
    /// (links the child's struct snapshots back to this arena id).
    pub(crate) fn push_named(&mut self, name: &str) {
        let parent = self.scope_id();
        let child = self.fresh_scope();
        let siblings = self.child_scopes[parent]
            .entry(name.to_string())
            .or_default();
        let index = siblings.len();
        siblings.push(child);
        self.scope_links[child] = Some((parent, name.to_string(), index));
    }

    /// Record the absolute start offset of the current scope
    /// (backs 'addressof(this)' inside a struct/array element).
    pub fn set_scope_offset(&mut self, offset: u64) {
        let id = self.scope_id();
        self.scope_offsets[id] = Some(offset);
    }

    /// Leave the innermost scope, unless it is the root. The arena entry
    /// is retained so its lazy instances remain resolvable.
    pub fn pop(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    /// Record the decoded byte length of a name in the current scope.
    pub fn set_size(&mut self, name: &str, len: u64) {
        let id = self.scope_id();
        self.field_sizes[id].insert(name.to_string(), len);
    }

    /// Record the absolute offset of a name in the current scope.
    pub fn set_offset(&mut self, name: &str, offset: u64) {
        let id = self.scope_id();
        self.field_offsets[id].insert(name.to_string(), offset);
    }

    fn size_in_scope(&self, idx: usize, name: &str) -> Option<u64> {
        self.field_sizes.get(idx).and_then(|s| s.get(name)).copied()
    }

    /// Arena id for a scope keyword (`_root`/`_parent`/`this`).
    fn scope_index(&self, scope: Scope) -> Result<usize, String> {
        match scope {
            Scope::Root => Ok(0),
            Scope::This => Ok(self.scope_id()),
            Scope::Parent(levels) => {
                let levels = levels as usize;
                if self.stack.len() <= levels {
                    return Err(if levels == 1 {
                        "no parent scope".into()
                    } else {
                        format!(
                            "not enough enclosing scopes for a '_parent' chain of {levels} levels"
                        )
                    });
                }
                Ok(self.stack[self.stack.len() - 1 - levels])
            }
            Scope::Io => unreachable!(),
        }
    }

    /// Decoded byte length of the field a _sizeof operand denotes.
    fn sizeof_node(&mut self, node: &Node) -> Result<Value, String> {
        let size = match node {
            Node::Ident(name) => {
                let id = self.scope_id();
                if self.size_in_scope(id, name).is_none()
                    && self.lazy[id].contains_key(name)
                {
                    let _ = self.resolve_lazy(id, name, true);
                }
                self.size_in_scope(id, name)
                    .ok_or_else(|| format!("unknown identifier '{name}' in _sizeof"))?
            }
            Node::Scoped(scope, name) => {
                let idx = self.scope_index(*scope)?;
                if self.size_in_scope(idx, name).is_none()
                    && self.lazy[idx].contains_key(name)
                {
                    let _ = self.resolve_lazy(idx, name, true);
                }
                self.size_in_scope(idx, name).ok_or_else(|| {
                    format!("unknown identifier '{}.{name}' in _sizeof", scope.keyword())
                })?
            }
            Node::Member { base, field } => match self.eval_node(base)? {
                Value::Struct(s) => {
                    if let Some(n) = s.sizes.get(field).copied() {
                        n
                    } else if let Some(sid) = s.scope_id {
                        if self.size_in_scope(sid, field).is_none()
                            && self.lazy[sid].contains_key(field)
                        {
                            let _ = self.resolve_lazy(sid, field, true);
                        }
                        self.size_in_scope(sid, field)
                            .ok_or_else(|| format!("unknown member '{field}' in _sizeof"))?
                    } else {
                        return Err(format!("unknown member '{field}' in _sizeof"));
                    }
                }
                other => {
                    return Err(format!(
                        "cannot access member '{field}' of {}",
                        short_kind(&other)
                    ))
                }
            },
            Node::Sizeof(inner) => match self.sizeof_node(inner)? {
                Value::Int(v) => u64::try_from(v).unwrap_or(0),
                _ => return Err("_sizeof operand has no size".into()),
            },
            _ => match self.eval_node(node)? {
                Value::Struct(s) => s.len.ok_or_else(|| {
                    "cannot take _sizeof of a struct with unknown length".to_string()
                })?,
                _ => return Err("cannot take _sizeof of this value".to_string()),
            },
        };
        Ok(Value::Int(size as i128))
    }

    fn offset_in_scope(&self, idx: usize, name: &str) -> Option<u64> {
        self.field_offsets.get(idx).and_then(|s| s.get(name)).copied()
    }

    /// Absolute offset of the field an _offsetof operand denotes.
    fn offsetof_node(&mut self, node: &Node) -> Result<Value, String> {
        let offset = match node {
            Node::Ident(name) => {
                let id = self.scope_id();
                if self.offset_in_scope(id, name).is_none()
                    && self.lazy[id].contains_key(name)
                {
                    let _ = self.resolve_lazy(id, name, true);
                }
                self.offset_in_scope(id, name)
                    .ok_or_else(|| format!("unknown identifier '{name}' in _offsetof"))?
            }
            Node::Scoped(scope, name) => {
                let idx = self.scope_index(*scope)?;
                if self.offset_in_scope(idx, name).is_none()
                    && self.lazy[idx].contains_key(name)
                {
                    let _ = self.resolve_lazy(idx, name, true);
                }
                self.offset_in_scope(idx, name).ok_or_else(|| {
                    format!("unknown identifier '{}.{name}' in _offsetof", scope.keyword())
                })?
            }
            Node::Scope(scope) => {
                if *scope == Scope::Io {
                    return Err(
                        "cannot take _offsetof(_io): not a scope".to_string()
                    );
                }
                let idx = self.scope_index(*scope)?;
                self.scope_offsets
                    .get(idx)
                    .copied()
                    .flatten()
                    .ok_or_else(|| {
                        format!(
                            "cannot take _offsetof({}): scope offset is unknown",
                            scope.keyword()
                        )
                    })?
            }
            Node::Member { base, field } => match self.eval_node(base)? {
                Value::Struct(s) => {
                    if let Some(n) = s.offsets.get(field).copied() {
                        n
                    } else if let Some(sid) = s.scope_id {
                        if self.offset_in_scope(sid, field).is_none()
                            && self.lazy[sid].contains_key(field)
                        {
                            let _ = self.resolve_lazy(sid, field, true);
                        }
                        self.offset_in_scope(sid, field)
                            .ok_or_else(|| format!("unknown member '{field}' in _offsetof"))?
                    } else {
                        return Err(format!("unknown member '{field}' in _offsetof"));
                    }
                }
                other => {
                    return Err(format!(
                        "cannot access member '{field}' of {}",
                        short_kind(&other)
                    ))
                }
            },
            _ => match self.eval_node(node)? {
                Value::Struct(s) => s.offset.ok_or_else(|| {
                    "cannot take _offsetof of a struct with unknown offset".to_string()
                })?,
                _ => return Err("cannot take _offsetof of this value".to_string()),
            },
        };
        Ok(Value::Int(offset as i128))
    }

    /// Define a name in arena scope `scope` only. A concrete binding
    /// supersedes (and drops) any lazy registration for the name.
    pub(crate) fn set_in_scope(&mut self, scope: usize, name: &str, value: Value) {
        self.scopes[scope].insert(name.to_string(), value);
        self.lazy[scope].remove(name);
        self.variables[scope].remove(name);
        self.variable_types[scope].remove(name);
    }

    /// Define a name in the current scope only.
    pub fn set(&mut self, name: &str, value: Value) {
        let id = self.scope_id();
        self.set_in_scope(id, name, value);
    }

    /// Look up a plain name in the current scope (variables first, then
    /// fields/lazy instances there), then enclosing-scope variables.
    /// Lazy instances resolve on first reference.
    /// Declare a mutable pattern variable in the current scope. With no
    /// value the type's default (0 / 0.0 / false / empty) is stored;
    /// 'auto' variables take the value's kind. A variable shadows a field
    /// binding of the same name in this scope from then on.
    pub(crate) fn declare_var(
        &mut self,
        name: &str,
        ty: VarType,
        value: Option<Value>,
    ) -> Result<Value, String> {
        let id = self.scope_id();
        let stored = match value {
            Some(v) => normalize_var_value(&ty, v, name)?,
            None => ty.default_value(),
        };
        self.scopes[id].remove(name);
        self.lazy[id].remove(name);
        self.variables[id].insert(name.to_string(), stored.clone());
        self.variable_types[id].insert(name.to_string(), ty.clone());
        if let Some(size) = ty.byte_size() {
            self.field_sizes[id].insert(name.to_string(), size);
        }
        Ok(stored)
    }

    /// Assign to a mutable pattern variable: the innermost enclosing
    /// declaration wins (including the current scope), so a global stays
    /// assignable from nested scopes and fn bodies, while a shadowing
    /// local captures the assignment. Falls back to a field binding of
    /// the same name in an enclosing scope. Unknown names are an error.
    pub(crate) fn assign_var(
        &mut self,
        name: &str,
        op: AssignOp,
        value: Value,
    ) -> Result<Value, String> {
        let stack = self.stack.clone();
        for &id in stack.iter().rev() {
            if let Some(current) = self.variables[id].get(name).cloned() {
                let ty = self.variable_types[id]
                    .get(name)
                    .cloned()
                    .unwrap_or(VarType::Any);
                let computed = apply_assign_op(op, current.clone(), value.clone(), name)?;
                let stored = match &ty {
                    VarType::Any => auto_normalize(current, computed, name)?,
                    _ => normalize_var_value(&ty, computed, name)
                        .map_err(|e| format!("{e} (assignment to '{name}')"))?,
                };
                self.variables[id].insert(name.to_string(), stored.clone());
                return Ok(stored);
            }
            if let Some(current) = self.scopes[id].get(name).cloned() {
                let computed = apply_assign_op(op, current, value.clone(), name)?;
                self.scopes[id].insert(name.to_string(), computed.clone());
                return Ok(computed);
            }
            if self.lazy[id].contains_key(name) {
                let current = self.resolve_lazy(id, name, true)?;
                let computed = apply_assign_op(op, current, value.clone(), name)?;
                self.set_in_scope(id, name, computed.clone());
                return Ok(computed);
            }
        }
        Err(format!("unknown variable '{name}' in assignment"))
    }

    /// Assign through a general target ('x', 'a.b', 'arr[i]', 'arr[i].b'):
    /// plain variables keep assign_var's typed semantics; members and
    /// elements read the current value at the target, apply the operator,
    /// then write the updated base back through its own target. Struct
    /// members also update the struct's arena scope (which member reads
    /// consult first), so later 'a.b' reads see the new value.
    pub(crate) fn assign_target(
        &mut self,
        target: &AssignTarget,
        op: AssignOp,
        value: Value,
    ) -> Result<Value, String> {
        match target {
            AssignTarget::Var(name) => self.assign_var(name, op, value),
            AssignTarget::Member { base, name } => {
                let mut base_value = self.read_target(base)?;
                let current = self.read_member(&base_value, name)?;
                let computed = apply_assign_op(op, current, value, name)?;
                self.write_member(&mut base_value, name, computed.clone())?;
                self.assign_target(base, AssignOp::Set, base_value)?;
                Ok(computed)
            }
            AssignTarget::Element { base, index } => {
                let describe = target.describe();
                let raw_index = self.eval(index)?;
                let idx = as_int(raw_index, "[]")?;
                if idx < 0 {
                    return Err(format!("negative index in assignment to '{describe}'"));
                }
                let idx = idx as usize;
                let mut base_value = self.read_target(base)?;
                let current = read_element(&base_value, idx, &describe)?;
                let computed = apply_assign_op(op, current, value, &describe)?;
                write_element(&mut base_value, idx, computed.clone(), &describe)?;
                self.assign_target(base, AssignOp::Set, base_value)?;
                Ok(computed)
            }
        }
    }

    /// Current value at an assignment target's location, resolved with
    /// assign_var's scope-stack search for the base name.
    fn read_target(&mut self, target: &AssignTarget) -> Result<Value, String> {
        match target {
            AssignTarget::Var(name) => {
                let stack = self.stack.clone();
                for &id in stack.iter().rev() {
                    if let Some(v) = self.variables[id].get(name).cloned() {
                        return Ok(v);
                    }
                    if let Some(v) = self.scopes[id].get(name).cloned() {
                        return Ok(v);
                    }
                    if self.lazy[id].contains_key(name) {
                        return self.resolve_lazy(id, name, true);
                    }
                }
                Err(format!("unknown identifier '{name}'"))
            }
            AssignTarget::Member { base, name } => {
                let base_value = self.read_target(base)?;
                self.read_member(&base_value, name)
            }
            AssignTarget::Element { base, index } => {
                let raw_index = self.eval(index)?;
                let idx = as_int(raw_index, "[]")?;
                if idx < 0 {
                    return Err("negative index".into());
                }
                let base_value = self.read_target(base)?;
                read_element(&base_value, idx as usize, &target.describe())
            }
        }
    }

    /// Member read mirroring Node::Member evaluation (arena scope first,
    /// then the snapshot), plus variables bound in the arena scope.
    fn read_member(&mut self, base: &Value, field: &str) -> Result<Value, String> {
        match base {
            Value::Struct(s) => {
                if let Some(sid) = s.scope_id {
                    if let Some(v) = self.scopes[sid].get(field).cloned() {
                        return Ok(v);
                    }
                    if let Some(v) = self.variables[sid].get(field).cloned() {
                        return Ok(v);
                    }
                    if self.lazy[sid].contains_key(field) {
                        return self.resolve_lazy(sid, field, true);
                    }
                }
                s.fields
                    .get(field)
                    .cloned()
                    .ok_or_else(|| format!("unknown member '{field}'"))
            }
            other => Err(format!(
                "cannot access member '{field}' of {}",
                short_kind(other)
            )),
        }
    }

    /// Store a member into a struct snapshot and, when the snapshot links
    /// to an arena scope, into that scope (respecting a variable binding
    /// and its declared type there).
    fn write_member(&mut self, base: &mut Value, field: &str, value: Value) -> Result<(), String> {
        match base {
            Value::Struct(s) => {
                if let Some(sid) = s.scope_id {
                    if let Some(current) = self.variables[sid].get(field).cloned() {
                        let ty = self.variable_types[sid]
                            .get(field)
                            .cloned()
                            .unwrap_or(VarType::Any);
                        let stored = match &ty {
                            VarType::Any => auto_normalize(current, value.clone(), field)?,
                            _ => normalize_var_value(&ty, value.clone(), field)
                                .map_err(|e| format!("{e} (assignment to '{field}')"))?,
                        };
                        self.variables[sid].insert(field.to_string(), stored);
                    } else {
                        self.scopes[sid].insert(field.to_string(), value.clone());
                        self.lazy[sid].remove(field);
                    }
                }
                s.fields.insert(field.to_string(), value);
                Ok(())
            }
            other => Err(format!(
                "cannot assign member '{field}' of {}",
                short_kind(other)
            )),
        }
    }

    /// Register a compiled .hexpat fn body for '_call_fn(...)' calls.
    pub(crate) fn register_fn(&mut self, name: &str, body: std::rc::Rc<FnBody>) {
        self.fns.entry(name.to_string()).or_insert(body);
    }

    /// Execute a compiled .hexpat fn body: parameters bind as variables in
    /// a fresh scope; assignments search outward through the caller stack,
    /// so globals mutate in place while locals stay local. A body without
    /// 'return' yields 0 (void statement calls discard it).
    pub(crate) fn call_fn(&mut self, name: &str, args: Vec<Value>) -> Result<Value, String> {
        let body = self
            .fns
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown function '{name}'"))?;
        if args.len() != body.params.len() {
            return Err(format!(
                "function '{name}' called with {} argument(s), expected {}",
                args.len(),
                body.params.len()
            ));
        }
        if self.fn_depth >= 32 {
            return Err(format!("function '{name}' called too deeply (recursive?)"));
        }
        self.fn_depth += 1;
        self.push();
        let outcome = (|| -> Result<Value, String> {
            for (param, arg) in body.params.iter().zip(args.iter()) {
                if !param.name.is_empty() {
                    self.declare_var(&param.name, param.ty.clone(), Some(arg.clone()))?;
                }
            }
            match self.exec_fn_stmts(&body.stmts, name)? {
                FnFlow::Return(value) => Ok(value),
                FnFlow::Normal => Ok(Value::Int(0)),
                FnFlow::Break => Err(format!("'break' outside a loop in function '{name}'")),
                FnFlow::Continue => Err(format!("'continue' outside a loop in function '{name}'")),
            }
        })();
        self.pop();
        self.fn_depth -= 1;
        outcome.map_err(|e| format!("in function '{name}': {e}"))
    }

    /// Execute a block of fn statements in the current scope. Loop bodies
    /// and branches run in their own pushed scope (see exec_fn_scoped);
    /// the body's own declarations live in the caller's pushed scope.
    fn exec_fn_stmts(&mut self, stmts: &[FnStmt], fname: &str) -> Result<FnFlow, String> {
        for stmt in stmts {
            match stmt {
                FnStmt::PlacedDecl(decl) => {
                    crate::template::decode_fn_placed(self, decl)?;
                }
                FnStmt::Decl { name, ty, init } => {
                    let value = match init {
                        Some(expr) => Some(self.eval(expr)?),
                        None => None,
                    };
                    self.declare_var(name, ty.clone(), value)?;
                }
                FnStmt::Assign { target, op, expr } => {
                    let value = self.eval(expr)?;
                    self.assign_target(target, *op, value)?;
                }
                FnStmt::Expr(expr) => {
                    self.eval(expr)?;
                }
                FnStmt::Block(inner) => {
                    let flow = self.exec_fn_scoped(inner, fname)?;
                    if flow != FnFlow::Normal {
                        return Ok(flow);
                    }
                }
                FnStmt::If { cond, then, otherwise } => {
                    let branch = if truthy(&self.eval(cond)?) { then } else { otherwise };
                    let flow = self.exec_fn_scoped(branch, fname)?;
                    if flow != FnFlow::Normal {
                        return Ok(flow);
                    }
                }
                FnStmt::While { cond, body } => {
                    let mut iterations: u64 = 0;
                    loop {
                        iterations += 1;
                        if iterations > MAX_FN_LOOP_ITERATIONS {
                            return Err(loop_limit_error(fname));
                        }
                        if !truthy(&self.eval(cond)?) {
                            break;
                        }
                        match self.exec_fn_scoped(body, fname)? {
                            FnFlow::Normal | FnFlow::Continue => {}
                            FnFlow::Break => break,
                            flow @ FnFlow::Return(_) => return Ok(flow),
                        }
                    }
                }
                FnStmt::DoWhile { cond, body } => {
                    let mut iterations: u64 = 0;
                    loop {
                        iterations += 1;
                        if iterations > MAX_FN_LOOP_ITERATIONS {
                            return Err(loop_limit_error(fname));
                        }
                        match self.exec_fn_scoped(body, fname)? {
                            FnFlow::Normal | FnFlow::Continue => {}
                            FnFlow::Break => break,
                            flow @ FnFlow::Return(_) => return Ok(flow),
                        }
                        if !truthy(&self.eval(cond)?) {
                            break;
                        }
                    }
                }
                FnStmt::For { init, cond, step, body } => {
                    // The init declaration lives in the loop scope, which
                    // stays pushed for the whole loop; bodies get a fresh
                    // scope per iteration inside it.
                    self.push();
                    let outcome = (|| -> Result<FnFlow, String> {
                        if let Some(init) = init {
                            match self.exec_fn_stmts(std::slice::from_ref(init.as_ref()), fname)? {
                                FnFlow::Normal => {}
                                flow => return Ok(flow),
                            }
                        }
                        let mut iterations: u64 = 0;
                        loop {
                            iterations += 1;
                            if iterations > MAX_FN_LOOP_ITERATIONS {
                                return Err(loop_limit_error(fname));
                            }
                            if let Some(cond) = cond {
                                if !truthy(&self.eval(cond)?) {
                                    break;
                                }
                            }
                            match self.exec_fn_scoped(body, fname)? {
                                FnFlow::Normal | FnFlow::Continue => {}
                                FnFlow::Break => break,
                                flow @ FnFlow::Return(_) => return Ok(flow),
                            }
                            if let Some(step) = step {
                                match self.exec_fn_stmts(std::slice::from_ref(step.as_ref()), fname)? {
                                    FnFlow::Normal => {}
                                    FnFlow::Break => break,
                                    FnFlow::Continue => {}
                                    flow @ FnFlow::Return(_) => return Ok(flow),
                                }
                            }
                        }
                        Ok(FnFlow::Normal)
                    })();
                    self.pop();
                    match outcome? {
                        FnFlow::Normal | FnFlow::Break => {}
                        flow => return Ok(flow),
                    }
                }
                FnStmt::ForIn {
                    var,
                    iterable,
                    body,
                } => {
                    let items = value_items(self.eval(iterable)?, var)?;
                    let mut iterations: u64 = 0;
                    for item in items {
                        iterations += 1;
                        if iterations > MAX_FN_LOOP_ITERATIONS {
                            return Err(loop_limit_error(fname));
                        }
                        self.push();
                        let outcome = (|| -> Result<FnFlow, String> {
                            self.declare_var(var, VarType::Any, Some(item))?;
                            self.exec_fn_stmts(body, fname)
                        })();
                        self.pop();
                        match outcome? {
                            FnFlow::Normal | FnFlow::Continue => {}
                            FnFlow::Break => break,
                            flow @ FnFlow::Return(_) => return Ok(flow),
                        }
                    }
                }
                FnStmt::Return(expr) => {
                    let value = match expr {
                        Some(expr) => self.eval(expr)?,
                        None => Value::Int(0),
                    };
                    return Ok(FnFlow::Return(value));
                }
                FnStmt::Break => return Ok(FnFlow::Break),
                FnStmt::Continue => return Ok(FnFlow::Continue),
            }
        }
        Ok(FnFlow::Normal)
    }

    /// Execute statements in a fresh pushed scope (a block, a branch, or
    /// one loop iteration), popping it on every path.
    fn exec_fn_scoped(&mut self, stmts: &[FnStmt], fname: &str) -> Result<FnFlow, String> {
        self.push();
        let result = self.exec_fn_stmts(stmts, fname);
        self.pop();
        result
    }
    pub fn get(&mut self, name: &str) -> Result<Value, String> {
        let id = self.scope_id();
        if let Some(v) = self.variables[id].get(name).cloned() {
            return Ok(v);
        }
        if let Some(v) = self.scopes[id].get(name).cloned() {
            return Ok(v);
        }
        if self.lazy[id].contains_key(name) {
            return self.resolve_lazy(id, name, true);
        }
        let stack = self.stack.clone();
        for &sid in stack.iter().rev().skip(1) {
            if let Some(v) = self.variables[sid].get(name).cloned() {
                return Ok(v);
            }
            if self.outer_names_visible {
                // .hexpat: a struct/fn body reads globals by plain name.
                if let Some(v) = self.scopes[sid].get(name).cloned() {
                    return Ok(v);
                }
                if self.lazy[sid].contains_key(name) {
                    return self.resolve_lazy(sid, name, true);
                }
            }
        }
        Err(format!("unknown identifier '{name}'"))
    }

    /// Evaluate an expression in this environment.
    pub fn eval(&mut self, expr: &Expr) -> Result<Value, String> {
        self.eval_node(&expr.node)
    }

    fn eval_node(&mut self, node: &Node) -> Result<Value, String> {
        match node {
            Node::Int(v) => Ok(Value::Int(*v)),
            Node::Float(bits) => Ok(Value::Float(f64::from_bits(*bits))),
            Node::Bool(v) => Ok(Value::Bool(*v)),
            Node::Str(s) => Ok(Value::Str(s.clone())),
            Node::Ident(name) => self.get(name),
            Node::Scope(scope) => Err(format!(
                "bare '{}' is not a value",
                scope.keyword()
            )),
            Node::Scoped(Scope::Io, field) => match field.as_str() {
                "size" => Ok(Value::Int(self.size() as i128)),
                "pos" => Ok(Value::Int(self.pos() as i128)),
                "eof" => Ok(Value::Bool(self.pos() >= self.size())),
                _ => unreachable!("parser rejects other _io fields"),
            },
            Node::Scoped(scope, field) => {
                let idx = self.scope_index(*scope)?;
                if let Some(v) = self.scopes[idx].get(field).cloned() {
                    // A struct snapshot may be stale; fields bound in the
                    // arena scope after the snapshot was taken win when the
                    // snapshot does not carry the name at all (handled by
                    // the concrete check first).
                    return Ok(v);
                }
                if self.lazy[idx].contains_key(field) {
                    return self.resolve_lazy(idx, field, true);
                }
                Err(format!("unknown identifier '{}.{field}'", scope.keyword()))
            }
            Node::List(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    values.push(self.eval_node(item)?);
                }
                Ok(Value::List(values))
            }
            Node::Index { base, index } => {
                let base = self.eval_node(base)?;
                let index = as_int(self.eval_node(index)?, "[]")?;
                if index < 0 {
                    return Err("negative index".into());
                }
                let index = index as usize;
                match base {
                    Value::Bytes(bytes) => bytes
                        .get(index)
                        .map(|b| Value::Int(i128::from(*b)))
                        .ok_or_else(|| format!("index {index} out of range")),
                    Value::List(items) => items
                        .get(index)
                        .cloned()
                        .ok_or_else(|| format!("index {index} out of range")),
                    Value::Str(s) => s
                        .chars()
                        .nth(index)
                        .map(|c| Value::Int(i128::from(c as u32)))
                        .ok_or_else(|| format!("index {index} out of range")),
                    other => Err(format!("cannot index {}", short_kind(&other))),
                }
            }
            Node::Call { base, method, args } => {
                let base = self.eval_node(base)?;
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval_node(arg)?);
                }
                call_method(base, method, &values)
            }
            Node::FuncCall { name, args } => self.eval_func_call(name, args),
            Node::Sizeof(inner) => self.sizeof_node(inner),
            Node::Offsetof(inner) => self.offsetof_node(inner),
            Node::Member { base, field } if field == "_sizeof" => self.sizeof_node(base),
            Node::Member { base, field } => match self.eval_node(base)? {
                Value::Struct(s) => {
                    // The declaring arena scope is fresher than this
                    // snapshot (repeated fields bind as lists there, and
                    // instances bound after the snapshot was taken only
                    // exist there), so consult it first, then the snapshot,
                    // then lazy resolution.
                    if let Some(sid) = s.scope_id {
                        if let Some(v) = self.scopes[sid].get(field).cloned() {
                            return Ok(v);
                        }
                        if self.lazy[sid].contains_key(field) {
                            return self.resolve_lazy(sid, field, true);
                        }
                    }
                    if let Some(v) = s.fields.get(field).cloned() {
                        return Ok(v);
                    }
                    Err(format!("unknown member '{field}'"))
                }
                other => Err(format!(
                    "cannot access member '{field}' of {}",
                    short_kind(&other)
                )),
            },
            Node::Neg(inner) => match self.eval_node(inner)? {
                Value::Int(v) => v
                    .checked_neg()
                    .map(Value::Int)
                    .ok_or_else(|| "integer overflow in unary '-'".to_string()),
                Value::Float(v) => Ok(Value::Float(-v)),
                Value::Bool(v) => Ok(Value::Int(-i128::from(v))),
                Value::Str(_) => Err("operator '-' cannot be applied to a string".to_string()),
                other => Err(format!(
                    "operator '-' cannot be applied to {}",
                    short_kind(&other)
                )),
            },
            Node::Not(inner) => Ok(Value::Bool(!truthy(&self.eval_node(inner)?))),
            Node::Binary { op, lhs, rhs } => {
                let left = self.eval_node(lhs)?;
                if *op == BinOp::And && !truthy(&left) {
                    return Ok(Value::Bool(false));
                }
                if *op == BinOp::Or && truthy(&left) {
                    return Ok(Value::Bool(true));
                }
                let right = self.eval_node(rhs)?;
                eval_binary(*op, left, right)
            }
            Node::Ternary { cond, yes, no } => {
                if truthy(&self.eval_node(cond)?) {
                    self.eval_node(yes)
                } else {
                    self.eval_node(no)
                }
            }
        }
    }
}

impl Env {
    /// Search the document bytes for the occurrence-th (0-based) match of
    /// 'sequence' with its start in the stream-relative range [from, to).
    /// Offsets are relative to the innermost substream, like
    /// '_read_unsigned'; the result is stream-relative, or -1 when the
    /// sequence does not occur that many times in the range.
    fn find_sequence(
        &self,
        name: &str,
        occurrence: i128,
        from: i128,
        to: i128,
        sequence: &[u8],
    ) -> Result<Value, String> {
        if sequence.is_empty() {
            return Err(format!("{name} called with an empty byte sequence"));
        }
        if occurrence < 0 {
            return Err(format!("{name} occurrence index {occurrence} is negative"));
        }
        if from < 0 || to < 0 {
            return Err(format!(
                "{name} search range out of range (from {from}, to {to})"
            ));
        }
        let base = i128::try_from(self.io_base()).unwrap_or(i128::MAX);
        let data_len = self.data.len() as i128;
        let start = (base + from).min(data_len);
        let end = (base + to).min(data_len);
        let mut remaining = occurrence;
        let mut at = start;
        // Match starts must leave room for the whole sequence inside the
        // clamped range end.
        while at + sequence.len() as i128 <= end {
            let from = at as usize;
            if &self.data[from..from + sequence.len()] == sequence {
                if remaining == 0 {
                    return Ok(Value::Int(at - base));
                }
                remaining -= 1;
            }
            at += 1;
        }
        Ok(Value::Int(-1))
    }

    fn eval_func_call(&mut self, name: &str, args: &[Node]) -> Result<Value, String> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.eval_node(arg)?);
        }
        let arity = |want: &str| -> String {
            format!(
                "function '{name}' called with {} argument(s) (expected {want})",
                values.len()
            )
        };
        match name {
            "_call_fn" => {
                if values.is_empty() {
                    return Err("_call_fn requires a function name".to_string());
                }
                let fname = match &values[0] {
                    Value::Str(s) => s.clone(),
                    _ => return Err("_call_fn requires a function name".to_string()),
                };
                self.call_fn(&fname, values[1..].to_vec())
            }
            "_find_sequence_in_range" | "_find_string_in_range" => {
                let is_string = name == "_find_string_in_range";
                let (occurrence, from, to, sequence) = if is_string {
                    if values.len() != 4 {
                        return Err(arity("4"));
                    }
                    let mut values = values.into_iter();
                    (
                        as_int(values.next().unwrap(), name)?,
                        as_int(values.next().unwrap(), name)?,
                        as_int(values.next().unwrap(), name)?,
                        sequence_bytes(&values.next().unwrap(), name)?,
                    )
                } else {
                    if values.len() < 4 {
                        return Err(arity("at least 4 (occurrence, start, end, bytes...)"));
                    }
                    let mut rest = values.into_iter();
                    let occurrence = as_int(rest.next().unwrap(), name)?;
                    let from = as_int(rest.next().unwrap(), name)?;
                    let to = as_int(rest.next().unwrap(), name)?;
                    (occurrence, from, to, sequence_bytes_multi(&rest.collect::<Vec<_>>(), name)?)
                };
                self.find_sequence(name, occurrence, from, to, &sequence)
            }
            "_find_sequence" | "_find_string" => {
                let is_string = name == "_find_string";
                let (occurrence, sequence) = if is_string {
                    if values.len() != 2 {
                        return Err(arity("2"));
                    }
                    let mut values = values.into_iter();
                    (
                        as_int(values.next().unwrap(), name)?,
                        sequence_bytes(&values.next().unwrap(), name)?,
                    )
                } else {
                    if values.len() < 2 {
                        return Err(arity("at least 2 (occurrence, bytes...)"));
                    }
                    let mut rest = values.into_iter();
                    let occurrence = as_int(rest.next().unwrap(), name)?;
                    (occurrence, sequence_bytes_multi(&rest.collect::<Vec<_>>(), name)?)
                };
                let size = i128::try_from(self.size()).unwrap_or(i128::MAX);
                self.find_sequence(name, occurrence, 0, size, &sequence)
            }
            "_to_str" => {
                if values.len() != 1 {
                    return Err(arity("1"));
                }
                match values.into_iter().next().unwrap() {
                    Value::Str(s) => Ok(Value::Str(s)),
                    Value::Int(v) => {
                        let bytes = (v as u64).to_le_bytes();
                        let len = bytes
                            .iter()
                            .rposition(|b| *b != 0)
                            .map_or(0, |p| p + 1);
                        let mut text: String = bytes[..len].iter().map(|b| *b as char).collect();
                        if v < 0 {
                            text.clear();
                        }
                        Ok(Value::Str(text))
                    }
                    Value::Bytes(bytes) => Ok(Value::Str(bytes.iter().map(|b| *b as char).collect())),
                    other => Err(format!(
                        "str() cast is not defined for {}",
                        short_kind(&other)
                    )),
                }
            }
            "_strlen" => {
                if values.len() != 1 {
                    return Err(arity("1"));
                }
                match values.into_iter().next().unwrap() {
                    Value::Str(s) => Ok(Value::Int(s.chars().count() as i128)),
                    Value::Bytes(b) => Ok(Value::Int(b.len() as i128)),
                    other => Err(format!(
                        "std::string::length is not defined for {}",
                        short_kind(&other)
                    )),
                }
            }
            "_substr" => {
                if values.len() != 3 {
                    return Err(arity("3 (string, offset, count)"));
                }
                let mut values = values.into_iter();
                let text = match values.next().unwrap() {
                    Value::Str(s) => s,
                    other => {
                        return Err(format!(
                            "std::string::substr requires a string, got {}",
                            short_kind(&other)
                        ))
                    }
                };
                let offset = as_int(values.next().unwrap(), name)?;
                let count = as_int(values.next().unwrap(), name)?;
                if offset < 0 || count < 0 {
                    return Err("std::string::substr offset/count must not be negative".to_string());
                }
                let chars: Vec<char> = text.chars().collect();
                let start = (offset as usize).min(chars.len());
                let end = start.saturating_add(count as usize).min(chars.len());
                Ok(Value::Str(chars[start..end].iter().collect()))
            }
            "_starts_with" | "_ends_with" | "_contains" => {
                if values.len() != 2 {
                    return Err(arity("2"));
                }
                let mut values = values.into_iter();
                let hay = match values.next().unwrap() {
                    Value::Str(s) => s,
                    other => {
                        return Err(format!(
                            "std::string::{name} requires a string, got {}",
                            short_kind(&other)
                        ))
                    }
                };
                let needle = match values.next().unwrap() {
                    Value::Str(s) => s,
                    other => {
                        return Err(format!(
                            "std::string::{name} requires a string argument, got {}",
                            short_kind(&other)
                        ))
                    }
                };
                let result = match name {
                    "_starts_with" => hay.starts_with(&needle),
                    "_ends_with" => hay.ends_with(&needle),
                    _ => hay.contains(&needle),
                };
                Ok(Value::Bool(result))
            }
            "_member_count" => {
                if values.len() != 1 {
                    return Err(arity("1"));
                }
                let count = match values.into_iter().next().unwrap() {
                    Value::List(items) => items.len(),
                    Value::Bytes(bytes) => bytes.len(),
                    Value::Str(s) => s.chars().count(),
                    Value::Struct(s) => {
                        if let Some(sid) = s.scope_id {
                            let mut keys: std::collections::HashSet<&String> =
                                s.fields.keys().collect();
                            if let Some(scope) = self.scopes.get(sid) {
                                keys.extend(scope.keys());
                            }
                            if let Some(vars) = self.variables.get(sid) {
                                keys.extend(vars.keys());
                            }
                            keys.len()
                        } else {
                            s.fields.len()
                        }
                    }
                    other => {
                        return Err(format!(
                            "_member_count requires a list, bytes, string or struct, got {}",
                            short_kind(&other)
                        ))
                    }
                };
                Ok(Value::Int(count as i128))
            }
            "_pow" => {
                if values.len() != 2 {
                    return Err(arity("2"));
                }
                match (&values[0], &values[1]) {
                    (Value::Int(b), Value::Int(e)) => {
                        let exp = u32::try_from(*e)
                            .map_err(|_| "exponent of _pow is negative or too large".to_string())?;
                        b.checked_pow(exp)
                            .map(Value::Int)
                            .ok_or_else(|| "integer overflow in _pow".to_string())
                    }
                    _ => {
                        let b = as_number(&values[0])
                            .ok_or_else(|| "_pow requires numbers".to_string())?;
                        let e = as_number(&values[1])
                            .ok_or_else(|| "_pow requires numbers".to_string())?;
                        Ok(Value::Float(b.powf(e)))
                    }
                }
            }
            "_min" | "_max" => {
                if values.len() != 2 {
                    return Err(arity("2"));
                }
                let is_min = name == "_min";
                match (&values[0], &values[1]) {
                    (Value::Int(a), Value::Int(b)) => {
                        Ok(Value::Int(if is_min { (*a).min(*b) } else { (*a).max(*b) }))
                    }
                    _ => {
                        let a = as_number(&values[0])
                            .ok_or_else(|| format!("{name} requires numbers"))?;
                        let b = as_number(&values[1])
                            .ok_or_else(|| format!("{name} requires numbers"))?;
                        Ok(Value::Float(if is_min { a.min(b) } else { a.max(b) }))
                    }
                }
            }
            "_abs" => {
                if values.len() != 1 {
                    return Err(arity("1"));
                }
                match values.into_iter().next().unwrap() {
                    Value::Int(v) => v
                        .checked_abs()
                        .map(Value::Int)
                        .ok_or_else(|| "integer overflow in _abs".to_string()),
                    Value::Float(v) => Ok(Value::Float(v.abs())),
                    other => Err(format!(
                        "_abs requires a number, got {}",
                        short_kind(&other)
                    )),
                }
            }
            "_read_unsigned" | "_read_signed" | "_read_string" => {
                if values.len() < 2 || values.len() > 3 {
                    return Err(arity("2 or 3"));
                }
                let pos = as_int(values[0].clone(), name)?;
                let n = as_int(values[1].clone(), name)?;
                // Unsigned reads go up to 16 bytes (the value fits i128);
                // signed reads stay at 8 so sign extension is well-defined.
                let max = if name == "_read_unsigned" { 16 } else { 8 };
                if pos < 0 || n < 0 || n > max {
                    return Err(format!(
                        "{name} offset/size out of range (offset {pos}, size {n})"
                    ));
                }
                let at = self.io_base().saturating_add(pos as u64);
                let end = at.saturating_add(n as u64);
                if end > self.data.len() as u64 {
                    return Err(format!(
                        "{name} out of bounds at offset {pos} (size {n}, data {} byte(s))",
                        self.data.len()
                    ));
                }
                let raw = &self.data[at as usize..end as usize];
                match name {
                    "_read_string" => Ok(Value::Str(String::from_utf8_lossy(raw).into_owned())),
                    "_read_signed" => {
                        let endian = if values.len() == 3 {
                            as_int(values[2].clone(), name)?
                        } else {
                            1
                        };
                        let mut v: i128 = 0;
                        if endian == 0 {
                            // big
                            for &b in raw {
                                v = (v << 8) | i128::from(b);
                            }
                        } else {
                            // little / native
                            for &b in raw.iter().rev() {
                                v = (v << 8) | i128::from(b);
                            }
                        }
                        let bits = (n as u32) * 8;
                        if bits > 0 && bits < 128 && (v >> (bits - 1)) & 1 == 1 {
                            v -= 1i128 << bits;
                        }
                        Ok(Value::Int(v))
                    }
                    _ => {
                        let endian = if values.len() == 3 {
                            as_int(values[2].clone(), name)?
                        } else {
                            1
                        };
                        // u128 accumulation keeps 9..16-byte reads exact.
                        let mut v: u128 = 0;
                        if endian == 0 {
                            for &b in raw {
                                v = (v << 8) | u128::from(b);
                            }
                        } else {
                            for &b in raw.iter().rev() {
                                v = (v << 8) | u128::from(b);
                            }
                        }
                        Ok(Value::Int(v as i128))
                    }
                }
            }
            other => Err(format!("unknown function '{other}'")),
        }
    }
}

/// Byte sequence from one find_sequence argument: a string, raw bytes or
/// a list of byte integers (the builtin variadic form passes one array).
fn sequence_bytes(value: &Value, name: &str) -> Result<Vec<u8>, String> {
    match value {
        Value::Str(s) => Ok(s.as_bytes().to_vec()),
        Value::Bytes(b) => Ok(b.clone()),
        Value::List(items) => byte_values(items.iter(), name),
        other => Err(format!(
            "{name} requires a byte sequence, got {}",
            short_kind(other)
        )),
    }
}

/// Byte sequence from the variadic find_sequence arguments: either one
/// array/string argument, or one integer byte per argument.
fn sequence_bytes_multi(values: &[Value], name: &str) -> Result<Vec<u8>, String> {
    if values.len() == 1 {
        return sequence_bytes(&values[0], name);
    }
    byte_values(values.iter(), name)
}

fn byte_values<'a>(values: impl Iterator<Item = &'a Value>, name: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for value in values {
        match value {
            Value::Int(v) if (0..=255).contains(v) => out.push(*v as u8),
            Value::Bool(b) => out.push(u8::from(*b)),
            _ => {
                return Err(format!(
                    "{name} byte values must be integers in 0..=255, got {value}"
                ))
            }
        }
    }
    Ok(out)
}

/// The small method subset used by real .ksy files: stringification and
/// integer parsing. Encoding arguments are accepted but decoded as UTF-8.
fn call_method(base: Value, method: &str, _args: &[Value]) -> Result<Value, String> {
    match method {
        "to_s" => Ok(match base {
            Value::Str(s) => Value::Str(s),
            Value::Bytes(bytes) => Value::Str(String::from_utf8_lossy(&bytes).into_owned()),
            Value::Int(v) => Value::Str(v.to_string()),
            Value::WideInt(v) => Value::Str(v.to_string()),
            Value::Float(v) => Value::Str(v.to_string()),
            Value::Bool(v) => Value::Str(v.to_string()),
            other => return Err(format!("to_s is not defined for {}", short_kind(&other))),
        }),
        "to_i" => match base {
            Value::Int(v) => Ok(Value::Int(v)),
            Value::WideInt(v) => v
                .try_into()
                .map(Value::Int)
                .map_err(|_| format!("128-bit value {v} is too large for to_i")),
            // Float -> int truncates toward zero, like Kaitai/Python.
            Value::Float(v) => Ok(Value::Int(v as i128)),
            Value::Bool(v) => Ok(Value::Int(i128::from(v))),
            Value::Str(s) => s
                .trim()
                .parse::<i128>()
                .map(Value::Int)
                .map_err(|_| format!("cannot convert \"{s}\" to an integer")),
            other => Err(format!("to_i is not defined for {}", short_kind(&other))),
        },
        "length" => match base {
            Value::Str(s) => Ok(Value::Int(s.chars().count() as i128)),
            Value::Bytes(b) => Ok(Value::Int(b.len() as i128)),
            Value::List(items) => Ok(Value::Int(items.len() as i128)),
            other => Err(format!("length is not defined for {}", short_kind(&other))),
        },
        other => Err(format!("unknown method '{other}'")),
    }
}

/// Element read for assignment targets: byte/list/string indexing,
/// mirroring Node::Index evaluation.
fn read_element(base: &Value, index: usize, describe: &str) -> Result<Value, String> {
    match base {
        Value::Bytes(bytes) => bytes
            .get(index)
            .map(|b| Value::Int(i128::from(*b)))
            .ok_or_else(|| format!("index {index} out of range in assignment to '{describe}'")),
        Value::List(items) => items.get(index).cloned().ok_or_else(|| {
            format!("index {index} out of range in assignment to '{describe}'")
        }),
        Value::Str(s) => s
            .chars()
            .nth(index)
            .map(|c| Value::Int(i128::from(c as u32)))
            .ok_or_else(|| format!("index {index} out of range in assignment to '{describe}'")),
        other => Err(format!(
            "cannot assign element of '{describe}': {} is not indexable",
            short_kind(other)
        )),
    }
}

/// Element write for assignment targets: byte lists/strings validate the
/// new element kind (bytes must be 0..=255, strings take one character).
fn write_element(base: &mut Value, index: usize, value: Value, describe: &str) -> Result<(), String> {
    match base {
        Value::Bytes(bytes) => {
            let byte = match &value {
                Value::Int(v) if (0..=255).contains(v) => *v as u8,
                Value::Bool(b) => u8::from(*b),
                _ => {
                    return Err(format!(
                        "cannot assign {value} to byte element {index} of '{describe}' (expected an integer in 0..=255)"
                    ))
                }
            };
            let slot = bytes
                .get_mut(index)
                .ok_or_else(|| format!("index {index} out of range in assignment to '{describe}'"))?;
            *slot = byte;
            Ok(())
        }
        Value::List(items) => {
            let slot = items
                .get_mut(index)
                .ok_or_else(|| format!("index {index} out of range in assignment to '{describe}'"))?;
            *slot = value;
            Ok(())
        }
        Value::Str(s) => {
            let ch = match &value {
                Value::Int(v) => u32::try_from(*v)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| format!("cannot assign {value} to character element of '{describe}'"))?,
                Value::Bool(b) => char::from_digit(u32::from(*b), 10).unwrap(),
                Value::Str(text) => {
                    let mut chars = text.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => c,
                        _ => {
                            return Err(format!(
                                "cannot assign {value} to character element of '{describe}' (expected a single character)"
                            ))
                        }
                    }
                }
                _ => {
                    return Err(format!(
                        "cannot assign {value} to character element of '{describe}'"
                    ))
                }
            };
            let mut chars: Vec<char> = s.chars().collect();
            let slot = chars
                .get_mut(index)
                .ok_or_else(|| format!("index {index} out of range in assignment to '{describe}'"))?;
            *slot = ch;
            *s = chars.into_iter().collect();
            Ok(())
        }
        other => Err(format!(
            "cannot assign element of '{describe}': {} is not indexable",
            short_kind(other)
        )),
    }
}

/// Combine the current variable value with an assignment right-hand side.
fn apply_assign_op(
    op: AssignOp,
    current: Value,
    value: Value,
    name: &str,
) -> Result<Value, String> {
    match op.binop() {
        None => Ok(value),
        Some(binop) => eval_binary(binop, current, value)
            .map_err(|e| format!("{e} (in assignment to '{name}')")),
    }
}

/// Type-check a value against a variable's declared type and normalize it
/// for storage (bool variables are stored as 0/1 integers, float variables
/// as floats). 'auto' variables keep the value as-is; their kind matching
/// against the previous value is handled by the caller via re-normalizing
/// against the declared type only, so plain assignments to an 'auto'
/// variable are checked here against the stored kind instead.
fn normalize_var_value(ty: &VarType, value: Value, name: &str) -> Result<Value, String> {
    let mismatch = |value: &Value| {
        format!(
            "type mismatch: cannot assign {} value {} to {} variable '{name}'",
            short_kind(value),
            value,
            ty.display()
        )
    };
    match ty {
        VarType::Any => Ok(value),
        VarType::UInt(bits) | VarType::SInt(bits) => {
            let v = match &value {
                Value::Int(v) => *v,
                Value::WideInt(v) if *v <= i128::MAX as u128 => *v as i128,
                Value::WideInt(v) => {
                    return Err(format!(
                        "128-bit value {v} does not fit in {} variable '{name}'",
                        ty.display()
                    ))
                }
                Value::Bool(b) => i128::from(*b),
                _ => return Err(mismatch(&value)),
            };
            let (min, max) = int_range(*ty == VarType::SInt(*bits), *bits);
            if v < min || v > max {
                return Err(format!(
                    "type mismatch: value {v} is out of range for {} variable '{name}'",
                    ty.display()
                ));
            }
            Ok(Value::Int(v))
        }
        VarType::Float(_) => match value {
            Value::Float(f) => Ok(Value::Float(f)),
            Value::WideInt(v) => Ok(Value::Float(v as f64)),
            Value::Int(v) => Ok(Value::Float(v as f64)),
            Value::Bool(b) => Ok(Value::Float(f64::from(b))),
            other => Err(mismatch(&other)),
        },
        VarType::Bool => match value {
            Value::Bool(b) => Ok(Value::Int(i128::from(b))),
            Value::Int(v) => Ok(Value::Int(i128::from(v != 0))),
            Value::Float(f) => Ok(Value::Int(i128::from(f != 0.0))),
            other => Err(mismatch(&other)),
        },
        VarType::Str => match value {
            Value::Str(s) => Ok(Value::Str(s)),
            Value::WideInt(v) => Ok(Value::Str(v.to_string())),
            Value::Int(v) => {
                let c = u32::try_from(v)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| mismatch(&Value::Int(v)))?;
                Ok(Value::Str(c.to_string()))
            }
            other => Err(mismatch(&other)),
        },
        VarType::Bytes => match value {
            Value::Bytes(b) => Ok(Value::Bytes(b)),
            Value::WideInt(v) => Ok(Value::Bytes(v.to_le_bytes().to_vec())),
            Value::Str(s) => Ok(Value::Bytes(s.into_bytes())),
            other => Err(mismatch(&other)),
        },
        VarType::Struct => match value {
            // Struct-typed parameters also receive repeated fields (an
            // array of structs binds as a list, e.g. zip's extraFields).
            Value::Struct(_) | Value::List(_) => Ok(value),
            other => Err(mismatch(&other)),
        },
    }
}

fn int_range(signed: bool, bits: u32) -> (i128, i128) {
    if bits >= 127 {
        return (i128::MIN, i128::MAX);
    }
    if signed {
        let half = 1i128 << (bits - 1);
        (-half, half - 1)
    } else {
        (0, (1i128 << bits) - 1)
    }
}
/// Kind check for 'auto' variables: later assignments must match the kind
/// established by the first value (int/bool share a family; an integer may
/// widen a float variable).
fn auto_normalize(current: Value, computed: Value, name: &str) -> Result<Value, String> {
    let family = |v: &Value| match v {
        Value::Int(_) | Value::Bool(_) | Value::WideInt(_) => 0,
        Value::Float(_) => 1,
        Value::Str(_) => 2,
        Value::Bytes(_) => 3,
        Value::List(_) => 4,
        Value::Struct(_) => 5,
    };
    match (&current, &computed) {
        (Value::Float(_), Value::Int(v)) => Ok(Value::Float(*v as f64)),
        (Value::Float(_), Value::WideInt(v)) => Ok(Value::Float(*v as f64)),
        (Value::Int(_), Value::Bool(b)) => Ok(Value::Int(i128::from(*b))),
        (Value::WideInt(_), Value::Int(v)) => Ok(Value::WideInt(*v as u128)),
        (Value::Int(_), Value::WideInt(v)) => Ok(Value::WideInt(*v as u128)),
        _ if family(&current) == family(&computed) => Ok(computed),
        _ => Err(format!(
            "type mismatch: cannot assign {} value {} to auto variable '{name}' (currently {})",
            short_kind(&computed),
            computed,
            short_kind(&current)
        )),
    }
}
fn as_int(value: Value, op: &str) -> Result<i128, String> {
    match value {
        Value::Int(v) => Ok(v),
        Value::WideInt(_) => Err(format!(
            "128-bit arithmetic is not supported by the template engine"
        )),
        Value::Float(_) => Err(format!("operator '{op}' requires an integer, got a float")),
        // .hexpat treats bool as a 1-byte C-like integer in arithmetic.
        Value::Bool(v) => Ok(i128::from(v)),
        Value::Str(_) => Err(format!("operator '{op}' cannot be applied to a string")),
        other => Err(format!(
            "operator '{op}' cannot be applied to {}",
            short_kind(&other)
        )),
    }
}

/// Numeric value for mixed int/float arithmetic and comparisons.
/// None for non-numbers (strings included -> clear error at the call site).
fn as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Int(v) => Some(*v as f64),
        Value::WideInt(v) => Some(*v as f64),
        Value::Float(v) => Some(*v),
        Value::Bool(v) => Some(f64::from(*v)),
        _ => None,
    }
}

fn short_kind(value: &Value) -> &'static str {
    match value {
        Value::Float(_) => "a float",
        Value::Int(_) | Value::Bool(_) => "a number",
        Value::WideInt(_) => "a 128-bit integer",
        Value::Str(_) => "a string",
        Value::Bytes(_) => "bytes",
        Value::List(_) => "a list",
        Value::Struct(_) => "a struct",
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Int(v) => *v != 0,
        Value::WideInt(v) => *v != 0,
        Value::Float(v) => *v != 0.0,
        Value::Bool(v) => *v,
        Value::Str(s) => !s.is_empty(),
        Value::Bytes(b) => !b.is_empty(),
        Value::List(items) => !items.is_empty(),
        Value::Struct(_) => true,
    }
}

/// Element-wise equality for `bytes` vs a list of integer literals, as used
/// by `.ksy` `value:` instances comparing magic byte arrays.
fn bytes_like_eq(left: &Value, right: &Value) -> Option<bool> {
    fn ints(value: &Value) -> Option<Vec<i128>> {
        match value {
            Value::Bytes(bytes) => Some(bytes.iter().map(|b| i128::from(*b)).collect()),
            Value::List(items) => items
                .iter()
                .map(|item| match item {
                    Value::Int(v) => Some(*v),
                    Value::Bytes(b) if b.len() == 1 => Some(i128::from(b[0])),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }
    Some(ints(left)? == ints(right)?)
}

/// Truthiness used by `and`/`or`/`not`, ternaries and `.ksy` `if:` fields.
pub fn is_truthy(value: Value) -> bool {
    truthy(&value)
}

/// Integer view of a comparison operand for 128-bit comparisons. Negative
/// i128 values map to their two's-complement u128 bits, matching how
/// signed 128-bit fields are stored.
fn wide_number(value: &Value) -> Option<u128> {
    match value {
        Value::WideInt(v) => Some(*v),
        Value::Int(v) => Some(*v as u128),
        Value::Bool(v) => Some(u128::from(*v)),
        _ => None,
    }
}

fn eval_binary(op: BinOp, left: Value, right: Value) -> Result<Value, String> {
    // String concatenation (`"0" + second.to_s`, dos_datetime padding).
    if op == BinOp::Add {
        if let (Value::Str(a), Value::Str(b)) = (&left, &right) {
            return Ok(Value::Str(format!("{a}{b}")));
        }
    }
    match op {
        // Both operands are already evaluated by eval_node; only the
        // last value of a comma sequence is observable.
        BinOp::Comma => Ok(right),
        BinOp::And => Ok(Value::Bool(truthy(&left) && truthy(&right))),
        BinOp::Or => Ok(Value::Bool(truthy(&left) || truthy(&right))),
        BinOp::Eq | BinOp::Ne => {
            if matches!(left, Value::WideInt(_)) || matches!(right, Value::WideInt(_)) {
                let equal = match (wide_number(&left), wide_number(&right)) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                };
                return Ok(Value::Bool(if op == BinOp::Eq { equal } else { !equal }));
            }
            // Mixed int/float equality compares numerically (2.0 == 2).
            let numeric_eq = if matches!(left, Value::Float(_)) || matches!(right, Value::Float(_)) {
                match (as_number(&left), as_number(&right)) {
                    (Some(a), Some(b)) => Some(a == b),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(equal) = numeric_eq {
                return Ok(Value::Bool(if op == BinOp::Eq { equal } else { !equal }));
            }
            let equal = match (left, right) {
                (Value::Str(a), Value::Str(b)) => a == b,
                (Value::Bytes(a), Value::Bytes(b)) => a == b,
                (Value::List(a), Value::List(b)) => a == b,
                (Value::Struct(a), Value::Struct(b)) => a == b,
                (left, right) => {
                    if let Some(equal) = bytes_like_eq(&left, &right) {
                        equal
                    } else {
                        match (left, right) {
                            (Value::Int(a), Value::Int(b)) => a == b,
                            (Value::Bool(a), Value::Bool(b)) => a == b,
                            (Value::Int(a), Value::Bool(b)) | (Value::Bool(b), Value::Int(a)) => {
                                a == i128::from(b)
                            }
                            // Cross-type equality is simply false.
                            _ => false,
                        }
                    }
                }
            };
            Ok(Value::Bool(if op == BinOp::Eq { equal } else { !equal }))
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if matches!(left, Value::WideInt(_)) || matches!(right, Value::WideInt(_)) {
                let bad = |v: &Value| match v {
                    Value::Float(_) => Some("cannot compare a 128-bit integer with a float".to_string()),
                    other if wide_number(other).is_none() => Some(format!(
                        "operator '{}' cannot be applied to {}",
                        op.text(),
                        short_kind(other)
                    )),
                    _ => None,
                };
                if let Some(message) = bad(&left).or_else(|| bad(&right)) {
                    return Err(message);
                }
                let a = wide_number(&left).unwrap();
                let b = wide_number(&right).unwrap();
                return Ok(Value::Bool(match op {
                    BinOp::Lt => a < b,
                    BinOp::Le => a <= b,
                    BinOp::Gt => a > b,
                    _ => a >= b,
                }));
            }
            if matches!(left, Value::Float(_)) || matches!(right, Value::Float(_)) {
                let (av, bv) = (&left, &right);
                let a = as_number(av).ok_or_else(|| match av {
                    Value::Str(_) => {
                        format!("operator '{}' cannot be applied to a string", op.text())
                    }
                    other => format!(
                        "operator '{}' cannot be applied to {}",
                        op.text(),
                        short_kind(other)
                    ),
                })?;
                let b = as_number(bv).ok_or_else(|| match bv {
                    Value::Str(_) => {
                        format!("operator '{}' cannot be applied to a string", op.text())
                    }
                    other => format!(
                        "operator '{}' cannot be applied to {}",
                        op.text(),
                        short_kind(other)
                    ),
                })?;
                return Ok(Value::Bool(match op {
                    BinOp::Lt => a < b,
                    BinOp::Le => a <= b,
                    BinOp::Gt => a > b,
                    _ => a >= b,
                }));
            }
            let a = as_int(left, op.text())?;
            let b = as_int(right, op.text())?;
            Ok(Value::Bool(match op {
                BinOp::Lt => a < b,
                BinOp::Le => a <= b,
                BinOp::Gt => a > b,
                _ => a >= b,
            }))
        }
        BinOp::Shl | BinOp::Shr => {
            let a = as_int(left, op.text())?;
            let b = as_int(right, op.text())?;
            if !(0..128).contains(&b) {
                return Err(format!("shift count {b} out of range for {}", op.text()));
            }
            Ok(Value::Int(if op == BinOp::Shl {
                a << b
            } else {
                a >> b
            }))
        }
        _ => {
            if matches!(left, Value::Float(_)) || matches!(right, Value::Float(_)) {
                let bad = |v: &Value| match v {
                    Value::Str(_) => Some(format!("operator '{}' cannot be applied to a string", op.text())),
                    _ if as_number(v).is_none() => Some(format!("operator '{}' cannot be applied to {}", op.text(), short_kind(v))),
                    _ => None,
                };
                if let Some(msg) = bad(&left).or_else(|| bad(&right)) {
                    return Err(msg);
                }
                let a = as_number(&left).expect("checked above");
                let b = as_number(&right).expect("checked above");
                if matches!(op, BinOp::Div | BinOp::Mod) && b == 0.0 {
                    return Err("division by zero".into());
                }
                let value = match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    BinOp::Mod => a % b,
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                        return Err(format!(
                            "operator '{}' requires an integer, got a float",
                            op.text()
                        ));
                    }
                    _ => unreachable!(),
                };
                return Ok(Value::Float(value));
            }
            let a = as_int(left, op.text())?;
            let b = as_int(right, op.text())?;
            let value = match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div | BinOp::Mod if b == 0 => {
                    return Err("division by zero".into());
                }
                BinOp::Div => a.checked_div(b),
                BinOp::Mod => a.checked_rem(b),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitXor => Some(a ^ b),
                _ => unreachable!(),
            };
            value
                .map(Value::Int)
                .ok_or_else(|| format!("integer overflow in '{}'", op.text()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(src: &str) -> Value {
        parse_expr(src)
            .unwrap_or_else(|e| panic!("parse_expr({src:?}): {e}"))
            .eval(&mut Env::new(0))
            .unwrap_or_else(|e| panic!("eval({src:?}): {e}"))
    }


    #[test]
    fn comma_expression_yields_last_value() {
        assert_eq!(val("(1, 2, 3)"), Value::Int(3));
        assert_eq!(val("1, 2 + 3"), Value::Int(5));
        assert_eq!(val("(0, 1) and 1"), Value::Bool(true));
        // Commas still separate call arguments and list items.
        assert_eq!(val("_max(1, 7)"), Value::Int(7));
        assert_eq!(val("[1, 2, 3].length"), Value::Int(3));
    }
    #[test]
    fn precedence_and_parens() {
        assert_eq!(val("1 + 2 * 3"), Value::Int(7));
        assert_eq!(val("(1 + 2) * 3"), Value::Int(9));
        assert_eq!(val("2 << 3 + 1"), Value::Int(32));
        assert_eq!(val("(2 << 3) + 1"), Value::Int(17));
        assert_eq!(val("-2 * 3 + 10"), Value::Int(4));
        assert_eq!(val("0x10 + 2"), Value::Int(18));
        assert_eq!(val("17 % 5"), Value::Int(2));
        assert_eq!(val("1 | 2 ^ 3 & 4"), Value::Int(1 | (2 ^ (3 & 4))));
    }

    #[test]
    fn comparisons_and_logical() {
        assert_eq!(val("1 < 2 and 3 >= 3"), Value::Bool(true));
        assert_eq!(val("1 == 2 or 3 != 4"), Value::Bool(true));
        assert_eq!(val("not 1 == 2"), Value::Bool(true));
        assert_eq!(val("!true"), Value::Bool(false));
        assert_eq!(val("not (1 < 2)"), Value::Bool(false));
        assert_eq!(val("true and false or true"), Value::Bool(true));
        assert_eq!(val("0 and (1 / 0 == 0)"), Value::Bool(false));
    }

    #[test]
    fn ternary() {
        assert_eq!(val("1 > 0 ? 10 : 20"), Value::Int(10));
        assert_eq!(val("1 < 0 ? 10 : 20"), Value::Int(20));
        assert_eq!(val("false ? 1 : true ? 2 : 3"), Value::Int(2));
        assert_eq!(val("(1 == 1) ? (2 + 3) : 0"), Value::Int(5));
    }

    #[test]
    fn scope_resolution() {
        let mut env = Env::new(100);
        env.set("x", Value::Int(3));
        env.push();
        env.set("y", Value::Int(4));
        env.push();
        env.set("z", Value::Int(5));
        let expr = parse_expr("_root.x + _parent.y + z + _io.size").unwrap();
        assert_eq!(expr.eval(&mut env).unwrap(), Value::Int(112));
        assert_eq!(parse_expr("this.z").unwrap().eval(&mut env).unwrap(), Value::Int(5));
        assert_eq!(parse_expr("_parent.y").unwrap().eval(&mut env).unwrap(), Value::Int(4));
        // Plain names never reach outer scopes.
        assert!(expr_plain_error(&mut env, "x"));
        assert!(expr_plain_error(&mut env, "y"));
        env.pop();
        assert_eq!(parse_expr("_root.x").unwrap().eval(&mut env).unwrap(), Value::Int(3));
        assert!(parse_expr("_parent.y").unwrap().eval(&mut env).is_err());
    }

    #[test]
    fn parent_chain_resolution() {
        let mut env = Env::new(100);
        env.set("x", Value::Int(3));
        env.set_size("x", 9);
        env.push();
        env.set("y", Value::Int(4));
        env.push();
        env.set("z", Value::Int(5));
        assert_eq!(parse_expr("_parent._parent.x").unwrap().eval(&mut env).unwrap(), Value::Int(3));
        assert_eq!(parse_expr("_parent.y").unwrap().eval(&mut env).unwrap(), Value::Int(4));
        assert_eq!(parse_expr("_parent._parent.x + _parent.y + z").unwrap().eval(&mut env).unwrap(), Value::Int(12));
        // One level too many is a clear error, not a panic.
        let err = parse_expr("_parent._parent._parent.x").unwrap().eval(&mut env).unwrap_err();
        assert!(err.contains("not enough enclosing scopes"), "{err}");
        // _sizeof/_offsetof follow the same chain.
        assert_eq!(parse_expr("_sizeof(_parent._parent.x)").unwrap().eval(&mut env).unwrap(), Value::Int(9));
    }

    fn expr_plain_error(env: &mut Env, src: &str) -> bool {
        match parse_expr(src).unwrap().eval(env) {
            Err(e) => e.contains("unknown identifier"),
            Ok(_) => false,
        }
    }

    #[test]
    fn sizeof_and_bare_method_calls() {
        let mut env = Env::new(0);
        env.set("n", Value::Int(7));
        env.set_size("n", 4);
        assert_eq!(
            parse_expr("_sizeof(n)").unwrap().eval(&mut env).unwrap(),
            Value::Int(4)
        );
        assert_eq!(
            parse_expr("n._sizeof + 1").unwrap().eval(&mut env).unwrap(),
            Value::Int(5)
        );
        assert!(parse_expr("_sizeof(nope)")
            .unwrap()
            .eval(&mut env)
            .unwrap_err()
            .contains("unknown identifier 'nope' in _sizeof"));
        // Kaitai zero-arg methods may omit parens (enumref.to_i).
        assert_eq!(val("12.to_i"), Value::Int(12));
    }

    #[test]
    fn read_helpers_and_offsetof() {
        let mut env = Env::new(4);
        env.set_data(&[0xAA, 0xBB, 0xCC, 0xDD]);
        env.set("n", Value::Int(7));
        env.set_offset("n", 2);
        assert_eq!(
            parse_expr("_read_unsigned(0, 1)").unwrap().eval(&mut env).unwrap(),
            Value::Int(0xAA)
        );
        assert_eq!(
            parse_expr("_read_unsigned(1, 2)").unwrap().eval(&mut env).unwrap(),
            Value::Int(0xCCBB)
        );
        assert_eq!(
            parse_expr("_read_unsigned(1, 2, 0)").unwrap().eval(&mut env).unwrap(),
            Value::Int(0xBBCC)
        );
        assert_eq!(
            parse_expr("_read_signed(3, 1)").unwrap().eval(&mut env).unwrap(),
            Value::Int(-35)
        );
        assert_eq!(
            parse_expr("_read_string(1, 2)").unwrap().eval(&mut env).unwrap(),
            Value::Str("\u{fffd}\u{fffd}".to_string())
        );
        assert!(parse_expr("_read_unsigned(3, 2)")
            .unwrap()
            .eval(&mut env)
            .unwrap_err()
            .contains("out of bounds"));
        assert_eq!(
            parse_expr("_pow(2, 10) + _min(3, 9) + _max(3, 9) + _abs(0 - 5)")
                .unwrap()
                .eval(&mut env)
                .unwrap(),
            Value::Int(1024 + 3 + 9 + 5)
        );
        assert_eq!(
            parse_expr("_offsetof(n)").unwrap().eval(&mut env).unwrap(),
            Value::Int(2)
        );
    }

    #[test]
    fn errors_are_clear() {
        assert!(parse_expr("1 +").is_err());
        assert!(parse_expr("(1 + 2").is_err());
        assert!(parse_expr("unknown + 1")
            .unwrap()
            .eval(&mut Env::new(0))
            .unwrap_err()
            .contains("unknown identifier 'unknown'"));
        assert_eq!(
            parse_expr("1 / 0").unwrap().eval(&mut Env::new(0)).unwrap_err(),
            "division by zero"
        );
        assert!(parse_expr("_io.nope").is_err());
        assert!(parse_expr("_root").unwrap().eval(&mut Env::new(0)).is_err());
    }

    #[test]
    fn string_equality_and_errors() {
        let mut env = Env::new(0);
        env.set("tag", Value::Str("IHDR".into()));
        assert_eq!(
            parse_expr("tag == \"IHDR\"").unwrap().eval(&mut env).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            parse_expr("tag != \"IEND\"").unwrap().eval(&mut env).unwrap(),
            Value::Bool(true)
        );
        // Strings never compare equal to numbers.
        assert_eq!(
            parse_expr("tag == 1").unwrap().eval(&mut env).unwrap(),
            Value::Bool(false)
        );
        // Non-equality operators are rejected with a message naming them.
        let err = parse_expr("tag + 1").unwrap().eval(&mut env).unwrap_err();
        assert!(
            err.contains("operator '+' cannot be applied to a string"),
            "{err}"
        );
        let err = parse_expr("tag < \"IHDR\"")
            .unwrap()
            .eval(&mut env)
            .unwrap_err();
        assert!(
            err.contains("operator '<' cannot be applied to a string"),
            "{err}"
        );
        assert_eq!(
            parse_expr("tag").unwrap().eval(&mut env).unwrap(),
            Value::Str("IHDR".into())
        );
    }

    #[test]
    fn float_literals_and_arithmetic() {
        assert_eq!(val("1.5"), Value::Float(1.5));
        assert_eq!(val("0.0001"), Value::Float(0.0001));
        assert_eq!(val("1.0e-5"), Value::Float(0.00001));
        assert_eq!(val("1e5"), Value::Float(100000.0));
        assert_eq!(val(".5 + .25"), Value::Float(0.75));
        assert_eq!(val("1_000.5"), Value::Float(1000.5));
        // Int/float mixing promotes to float (PNG gamma-style instances).
        assert_eq!(val("45455 / 100000.0"), Value::Float(45455.0 / 100000.0));
        assert_eq!(val("100000.0 / 4"), Value::Float(25000.0));
        assert_eq!(val("4 * 0.0001"), Value::Float(4.0 * 0.0001));
        assert_eq!(val("1 + 2.5"), Value::Float(3.5));
        assert_eq!(val("-1.5 * 2"), Value::Float(-3.0));
        assert_eq!(val("5.5 % 2.0"), Value::Float(1.5));
        assert_eq!(val("2.0 == 2"), Value::Bool(true));
        assert_eq!(val("2.5 != 2"), Value::Bool(true));
        assert_eq!(val("1 < 1.5"), Value::Bool(true));
        assert_eq!(val("1.5 >= 1.5"), Value::Bool(true));
        assert_eq!(val("0.0 ? 1 : 2"), Value::Int(2));
        assert_eq!(val("1.5.to_i"), Value::Int(1));
        assert_eq!(val("(-1.5).to_i"), Value::Int(-1));
        assert_eq!(val("1.5.to_s"), Value::Str("1.5".into()));
        // `12.to_i` still lexes as int + method call, not a float.
        assert_eq!(val("12.to_i"), Value::Int(12));
        // Clear errors for floats in integer-only contexts and bad mixing.
        assert!(parse_expr("1.5 << 1").unwrap().eval(&mut Env::new(0)).unwrap_err().contains("got a float"));
        assert!(parse_expr("1.5 & 1").unwrap().eval(&mut Env::new(0)).unwrap_err().contains("got a float"));
        assert!(parse_expr("\"x\" + 1.0").unwrap().eval(&mut Env::new(0)).unwrap_err().contains("cannot be applied to a string"));
        assert!(parse_expr("1.0 / 0.0").unwrap().eval(&mut Env::new(0)).unwrap_err().contains("division by zero"));
    }

    #[test]
    fn string_concatenation() {
        assert_eq!(val("\"0\" + \"9\""), Value::Str("09".into()));
        assert_eq!(
            val("(2 <= 9 ? \"0\" : \"\") + 2.to_s"),
            Value::Str("02".into())
        );
        // Str + Int is still an error (to_s is required explicitly).
        let err = parse_expr("\"0\" + 9").unwrap().eval(&mut Env::new(0)).unwrap_err();
        assert!(err.contains("cannot be applied to a string"), "{err}");
    }

    #[test]
    fn lazy_instance_cached_value_and_failure() {
        let mut env = Env::new(10);
        env.set("x", Value::Int(3));
        env.define_lazy_value("doubled", parse_expr("x * 2").unwrap());
        assert_eq!(parse_expr("doubled").unwrap().eval(&mut env).unwrap(), Value::Int(6));
        // Cached: later changes to the dependency do not re-evaluate.
        env.set("x", Value::Int(10));
        assert_eq!(parse_expr("doubled").unwrap().eval(&mut env).unwrap(), Value::Int(6));
        // Failures are cached too.
        env.define_lazy_value("bad", parse_expr("nope + 1").unwrap());
        let err = parse_expr("bad").unwrap().eval(&mut env).unwrap_err();
        assert!(err.contains("unknown identifier 'nope'"), "{err}");
        env.set("nope", Value::Int(41));
        let err = parse_expr("bad").unwrap().eval(&mut env).unwrap_err();
        assert!(err.contains("unknown identifier 'nope'"), "{err}");
    }

    #[test]
    fn lazy_instance_never_referenced_is_never_evaluated() {
        let mut env = Env::new(10);
        env.set("x", Value::Int(1));
        env.define_lazy_value("bad", parse_expr("nope + 1").unwrap());
        assert_eq!(parse_expr("x").unwrap().eval(&mut env).unwrap(), Value::Int(1));
        let id = env.scope_id();
        let inst = &env.lazy[id]["bad"];
        assert!(matches!(inst.state, LazyState::Unresolved));
        assert!(!inst.referenced);
    }

    #[test]
    fn lazy_instance_cycle_is_reported_not_recursed() {
        let mut env = Env::new(10);
        env.define_lazy_value("a", parse_expr("b + 1").unwrap());
        env.define_lazy_value("b", parse_expr("a + 1").unwrap());
        let err = parse_expr("a").unwrap().eval(&mut env).unwrap_err();
        assert!(err.contains("instance cycle detected: a -> b -> a"), "{err}");
        let err_b = parse_expr("b").unwrap().eval(&mut env).unwrap_err();
        assert!(err_b.contains("instance cycle"), "{err_b}");
    }

}
