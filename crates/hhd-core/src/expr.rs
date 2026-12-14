//! Kaitai-style expression subset used by the `.ksy` compiler.
//!
//! Supports integer/bool literals, identifiers, `_root`/`_parent`/`this`
//! scope references, `_io.size`, unary `-`/`not`, the usual arithmetic,
//! comparison, bitwise, shift and logical operators, parentheses and a
//! ternary. Binding powers (loose -> tight) are: ternary, `or`, `and`,
//! `not`, comparisons, `|`, `^`, `&`, shifts, `+ -`, `* / %`, unary `-`.
//! All identifiers except explicitly scoped ones resolve in the current
//! scope only, matching the template DSL's local-scope rule.

use std::collections::HashMap;
use std::fmt;

/// A value produced by an expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i128),
    Bool(bool),
    /// Text decoded from a str field; comparable with == / != only.
    Str(String),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(v) => write!(f, "{v}"),
            Self::Bool(v) => write!(f, "{}", if *v { "true" } else { "false" }),
            Self::Str(v) => write!(f, "\"{v}\""),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Root,
    Parent,
    This,
    Io,
}

impl Scope {
    fn keyword(self) -> &'static str {
        match self {
            Self::Root => "_root",
            Self::Parent => "_parent",
            Self::This => "this",
            Self::Io => "_io",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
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
    Bool(bool),
    Str(String),
    Ident(String),
    Scope(Scope),
    Scoped(Scope, String),
    Neg(Box<Node>),
    Not(Box<Node>),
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
    pub fn eval(&self, env: &Env) -> Result<Value, String> {
        env.eval(self)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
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
                while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
                if i == start {
                    return Err("invalid hexadecimal literal".into());
                }
                out.push(Tok::Int(
                    i128::from_str_radix(&src[start..i], 16)
                        .map_err(|_| "hexadecimal literal is too large".to_string())?,
                ));
            } else {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                out.push(Tok::Int(
                    src[start..i]
                        .parse::<i128>()
                        .map_err(|_| "integer literal is too large".to_string())?,
                ));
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
                if !"+-*/%()?:.&|!^<>".contains(ch) {
                    return Err(format!("unexpected character '{ch}' in expression"));
                }
                out.push(Tok::Sym(ch.to_string()));
                i += 1;
            }
        }
    }
    Ok(out)
}

fn binding_power(tok: &Tok) -> Option<(u8, BinOp)> {
    let (bp, op) = match tok {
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
            if self.peek() == Some(&Tok::Sym("?".to_string())) {
                if min_bp > 10 {
                    break;
                }
                self.take();
                let yes = self.parse_bp(0)?;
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
            Some(Tok::Int(v)) => Ok(Node::Int(v)),
            Some(Tok::Str(s)) => Ok(Node::Str(s)),
            Some(Tok::Word(w)) => match w.as_str() {
                "true" => Ok(Node::Bool(true)),
                "false" => Ok(Node::Bool(false)),
                "not" => Ok(Node::Not(Box::new(self.parse_bp(35)?))),
                "_root" | "_parent" | "this" | "_io" => {
                    let scope = match w.as_str() {
                        "_root" => Scope::Root,
                        "_parent" => Scope::Parent,
                        "this" => Scope::This,
                        _ => Scope::Io,
                    };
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
                        if scope == Scope::Io && field != "size" {
                            return Err(format!("unknown _io field '{field}'"));
                        }
                        Ok(Node::Scoped(scope, field))
                    } else {
                        Ok(Node::Scope(scope))
                    }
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
            other => Err(format!("expected an expression, found {}", describe(other.as_ref()))),
        }
    }
}

fn describe(tok: Option<&Tok>) -> String {
    match tok {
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
    let mut parser = Parser {
        toks,
        pos: 0,
    };
    let node = parser.parse_bp(0)?;
    if parser.pos != parser.toks.len() {
        return Err(format!(
            "unexpected token {} after expression",
            describe(parser.peek())
        ));
    }
    Ok(Expr { node })
}

/// Scope stack for expression evaluation. Index 0 is the root document
/// scope; the last scope is the one a plain identifier resolves in.
#[derive(Debug, Clone)]
pub struct Env {
    scopes: Vec<HashMap<String, Value>>,
    size: u64,
}

impl Env {
    /// Create a root-only environment. `size` backs `_io.size`.
    pub fn new(size: u64) -> Self {
        Self {
            scopes: vec![HashMap::new()],
            size,
        }
    }

    /// Total document size, exposed as `_io.size`.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Number of live scopes (at least 1).
    pub fn depth(&self) -> usize {
        self.scopes.len()
    }

    /// Enter a fresh local scope (e.g. one user-type element).
    pub fn push(&mut self) {
        self.scopes.push(HashMap::new());
    }

    /// Leave the innermost scope, unless it is the root.
    pub fn pop(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    /// Define a name in the current scope only.
    pub fn set(&mut self, name: &str, value: Value) {
        self.scopes
            .last_mut()
            .expect("Env always has a root scope")
            .insert(name.to_string(), value);
    }

    /// Look up a plain name in the current scope only.
    pub fn get(&self, name: &str) -> Result<Value, String> {
        self.scopes
            .last()
            .and_then(|scope| scope.get(name))
            .cloned()
            .ok_or_else(|| format!("unknown identifier '{name}'"))
    }

    /// Evaluate an expression in this environment.
    pub fn eval(&self, expr: &Expr) -> Result<Value, String> {
        self.eval_node(&expr.node)
    }

    fn eval_node(&self, node: &Node) -> Result<Value, String> {
        match node {
            Node::Int(v) => Ok(Value::Int(*v)),
            Node::Bool(v) => Ok(Value::Bool(*v)),
            Node::Str(s) => Ok(Value::Str(s.clone())),
            Node::Ident(name) => self.get(name),
            Node::Scope(scope) => Err(format!(
                "bare '{}' is not a value",
                scope.keyword()
            )),
            Node::Scoped(Scope::Io, field) => {
                debug_assert_eq!(field, "size");
                Ok(Value::Int(self.size as i128))
            }
            Node::Scoped(scope, field) => {
                let idx = match scope {
                    Scope::Root => 0,
                    Scope::This => self.scopes.len() - 1,
                    Scope::Parent => {
                        if self.scopes.len() < 2 {
                            return Err("no parent scope".into());
                        }
                        self.scopes.len() - 2
                    }
                    Scope::Io => unreachable!(),
                };
                self.scopes[idx]
                    .get(field)
                    .cloned()
                    .ok_or_else(|| format!("unknown identifier '{}.{field}'", scope.keyword()))
            }
            Node::Neg(inner) => {
                let v = as_int(self.eval_node(inner)?, "-")?;
                v.checked_neg()
                    .map(Value::Int)
                    .ok_or_else(|| "integer overflow in unary '-'".to_string())
            }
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

fn as_int(value: Value, op: &str) -> Result<i128, String> {
    match value {
        Value::Int(v) => Ok(v),
        Value::Bool(_) => Err(format!("operator '{op}' requires integers")),
        Value::Str(_) => Err(format!("operator '{op}' cannot be applied to a string")),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Int(v) => *v != 0,
        Value::Bool(v) => *v,
        Value::Str(s) => !s.is_empty(),
    }
}

/// Truthiness used by `and`/`or`/`not`, ternaries and `.ksy` `if:` fields.
pub fn is_truthy(value: Value) -> bool {
    truthy(&value)
}

fn eval_binary(op: BinOp, left: Value, right: Value) -> Result<Value, String> {
    match op {
        BinOp::And => Ok(Value::Bool(truthy(&left) && truthy(&right))),
        BinOp::Or => Ok(Value::Bool(truthy(&left) || truthy(&right))),
        BinOp::Eq | BinOp::Ne => {
            let equal = match (left, right) {
                (Value::Str(a), Value::Str(b)) => a == b,
                // Cross-type equality is simply false rather than an error.
                (Value::Str(_), _) | (_, Value::Str(_)) => false,
                (Value::Int(a), Value::Int(b)) => a == b,
                (Value::Bool(a), Value::Bool(b)) => a == b,
                (Value::Int(a), Value::Bool(b)) | (Value::Bool(b), Value::Int(a)) => {
                    a == i128::from(b)
                }
            };
            Ok(Value::Bool(if op == BinOp::Eq { equal } else { !equal }))
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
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
            .eval(&Env::new(0))
            .unwrap_or_else(|e| panic!("eval({src:?}): {e}"))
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
        assert_eq!(expr.eval(&env).unwrap(), Value::Int(112));
        assert_eq!(parse_expr("this.z").unwrap().eval(&env).unwrap(), Value::Int(5));
        assert_eq!(parse_expr("_parent.y").unwrap().eval(&env).unwrap(), Value::Int(4));
        // Plain names never reach outer scopes.
        assert!(expr_plain_error(&env, "x"));
        assert!(expr_plain_error(&env, "y"));
        env.pop();
        assert_eq!(parse_expr("_root.x").unwrap().eval(&env).unwrap(), Value::Int(3));
        assert!(parse_expr("_parent.y").unwrap().eval(&env).is_err());
    }

    fn expr_plain_error(env: &Env, src: &str) -> bool {
        match parse_expr(src).unwrap().eval(env) {
            Err(e) => e.contains("unknown identifier"),
            Ok(_) => false,
        }
    }

    #[test]
    fn errors_are_clear() {
        assert!(parse_expr("1 +").is_err());
        assert!(parse_expr("(1 + 2").is_err());
        assert!(parse_expr("unknown + 1")
            .unwrap()
            .eval(&Env::new(0))
            .unwrap_err()
            .contains("unknown identifier 'unknown'"));
        assert_eq!(
            parse_expr("1 / 0").unwrap().eval(&Env::new(0)).unwrap_err(),
            "division by zero"
        );
        assert!(parse_expr("_io.nope").is_err());
        assert!(parse_expr("_root").unwrap().eval(&Env::new(0)).is_err());
    }

    #[test]
    fn string_equality_and_errors() {
        let mut env = Env::new(0);
        env.set("tag", Value::Str("IHDR".into()));
        assert_eq!(
            parse_expr("tag == \"IHDR\"").unwrap().eval(&env).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            parse_expr("tag != \"IEND\"").unwrap().eval(&env).unwrap(),
            Value::Bool(true)
        );
        // Strings never compare equal to numbers.
        assert_eq!(
            parse_expr("tag == 1").unwrap().eval(&env).unwrap(),
            Value::Bool(false)
        );
        // Non-equality operators are rejected with a message naming them.
        let err = parse_expr("tag + 1").unwrap().eval(&env).unwrap_err();
        assert!(
            err.contains("operator '+' cannot be applied to a string"),
            "{err}"
        );
        let err = parse_expr("tag < \"IHDR\"")
            .unwrap()
            .eval(&env)
            .unwrap_err();
        assert!(
            err.contains("operator '<' cannot be applied to a string"),
            "{err}"
        );
        assert_eq!(
            parse_expr("tag").unwrap().eval(&env).unwrap(),
            Value::Str("IHDR".into())
        );
    }
}
