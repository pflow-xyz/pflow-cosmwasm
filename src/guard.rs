//! Guard expressions as an AST.
//!
//! One parser, two consumers: [`crate::codegen`] translates each top-level
//! `&&` clause into a Rust check returning `ContractError::GuardFailed`, and
//! [`crate::reference`] evaluates the same AST against a pflow marking. Both
//! walk the tree this module builds, so a guard cannot mean one thing in the
//! contract and another in the reference.
//!
//! The grammar is go-pflow's `tokenmodel/guard` as far as the token-standard
//! guards use it: identifiers, unsigned integer literals, `true`/`false`,
//! indexing `m[k]`, calls (only `address(0)` is translated), unary `!`, and
//! `|| && == != < <= > >= + - *` with the usual precedence. As in go-pflow's
//! Solidity backend, `/`, `%` and fractional literals are refused: go-pflow's
//! evaluator divides as float64, a contract as integers.

use std::fmt;

use crate::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    Ident(String),
    Num(u128),
    Bool(bool),
    Index(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Not(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Or => "||",
            BinOp::And => "&&",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
        }
    }

    fn precedence(self) -> u8 {
        match self {
            BinOp::Or => 1,
            BinOp::And => 2,
            BinOp::Eq | BinOp::Ne => 3,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 4,
            BinOp::Add | BinOp::Sub => 5,
            BinOp::Mul => 6,
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }
}

impl Expr {
    /// True for `address(0)`.
    pub fn is_zero_address(&self) -> bool {
        matches!(self, Expr::Call(f, args) if f == "address" && args.len() == 1 && args[0] == Expr::Num(0))
    }

    /// The identifier an index chain starts from (`operators` in
    /// `operators[a][b]`), with its keys in order.
    pub fn index_chain(&self) -> Option<(&str, Vec<&Expr>)> {
        let mut keys = Vec::new();
        let mut cur = self;
        while let Expr::Index(obj, key) = cur {
            keys.push(key.as_ref());
            cur = obj;
        }
        match cur {
            Expr::Ident(name) if !keys.is_empty() => {
                keys.reverse();
                Some((name, keys))
            }
            _ => None,
        }
    }
}

impl fmt::Display for Expr {
    /// The canonical text of an expression: what `ContractError::GuardFailed`
    /// carries as `expr`, fully parenthesised below the top level.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn go(e: &Expr, parent: u8, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match e {
                Expr::Ident(n) => f.write_str(n),
                Expr::Num(n) => write!(f, "{n}"),
                Expr::Bool(b) => write!(f, "{b}"),
                Expr::Index(o, k) => {
                    go(o, 9, f)?;
                    f.write_str("[")?;
                    go(k, 0, f)?;
                    f.write_str("]")
                }
                Expr::Call(name, args) => {
                    write!(f, "{name}(")?;
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            f.write_str(", ")?;
                        }
                        go(a, 0, f)?;
                    }
                    f.write_str(")")
                }
                Expr::Not(x) => {
                    f.write_str("!")?;
                    go(x, 8, f)
                }
                Expr::Bin(op, l, r) => {
                    let p = op.precedence();
                    let paren = p < parent;
                    if paren {
                        f.write_str("(")?;
                    }
                    go(l, p, f)?;
                    write!(f, " {} ", op.symbol())?;
                    go(r, p + 1, f)?;
                    if paren {
                        f.write_str(")")?;
                    }
                    Ok(())
                }
            }
        }
        go(self, 0, f)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(u128),
    Op(&'static str),
}

fn lex(src: &str) -> Result<Vec<Tok>, Error> {
    let err = |m: String| Error::Guard(format!("{src:?}: {m}"));
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    const OPS: [&str; 19] = [
        "&&", "||", "==", "!=", ">=", "<=", "=>", ">", "<", "!", "+", "-", "*", "(", ")", "[", "]",
        ",", ".",
    ];
    'outer: while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(src[start..i].to_string()));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                return Err(err(format!(
                    "fractional literal at {start}: a contract's uint256 has none"
                )));
            }
            let n: u128 = src[start..i]
                .parse()
                .map_err(|_| err(format!("integer literal at {start} exceeds u128")))?;
            out.push(Tok::Num(n));
            continue;
        }
        if c == b'/' || c == b'%' {
            return Err(err(format!(
                "operator {} is not translated: go-pflow's guard divides as float64, a contract as integers",
                c as char
            )));
        }
        for op in OPS {
            if src[i..].starts_with(op) {
                out.push(Tok::Op(op));
                i += op.len();
                continue 'outer;
            }
        }
        return Err(err(format!("unexpected {:?} at {i}", c as char)));
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    src: String,
}

impl Parser {
    fn err(&self, m: impl Into<String>) -> Error {
        Error::Guard(format!("{:?}: {}", self.src, m.into()))
    }

    fn peek_op(&self) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(Tok::Op(o)) => Some(o),
            _ => None,
        }
    }

    fn expect(&mut self, op: &str) -> Result<(), Error> {
        if self.peek_op() == Some(op) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(format!("expected {op:?} at token {}", self.pos)))
        }
    }

    fn binop(&self) -> Option<BinOp> {
        Some(match self.peek_op()? {
            "||" => BinOp::Or,
            "&&" => BinOp::And,
            "==" => BinOp::Eq,
            "!=" => BinOp::Ne,
            "<" => BinOp::Lt,
            "<=" => BinOp::Le,
            ">" => BinOp::Gt,
            ">=" => BinOp::Ge,
            "+" => BinOp::Add,
            "-" => BinOp::Sub,
            "*" => BinOp::Mul,
            _ => return None,
        })
    }

    fn expr(&mut self, min_prec: u8) -> Result<Expr, Error> {
        let mut lhs = self.unary()?;
        while let Some(op) = self.binop() {
            let p = op.precedence();
            if p < min_prec {
                break;
            }
            self.pos += 1;
            let rhs = self.expr(p + 1)?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, Error> {
        if self.peek_op() == Some("!") {
            self.pos += 1;
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        if self.peek_op() == Some("-") {
            return Err(self.err("unary minus: a contract's uint256 has no negatives"));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, Error> {
        let mut e = self.primary()?;
        loop {
            match self.peek_op() {
                Some("[") => {
                    self.pos += 1;
                    let k = self.expr(0)?;
                    self.expect("]")?;
                    e = Expr::Index(Box::new(e), Box::new(k));
                }
                Some("(") => {
                    let name = match &e {
                        Expr::Ident(n) => n.clone(),
                        _ => return Err(self.err("only a name can be called")),
                    };
                    self.pos += 1;
                    let mut args = Vec::new();
                    if self.peek_op() != Some(")") {
                        loop {
                            args.push(self.expr(0)?);
                            if self.peek_op() == Some(",") {
                                self.pos += 1;
                                continue;
                            }
                            break;
                        }
                    }
                    self.expect(")")?;
                    e = Expr::Call(name, args);
                }
                Some(".") => {
                    return Err(self.err("field access is not translated (no struct states)"))
                }
                _ => return Ok(e),
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, Error> {
        let t = self
            .toks
            .get(self.pos)
            .cloned()
            .ok_or_else(|| self.err("unexpected end"))?;
        self.pos += 1;
        match t {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Ident(n) if n == "true" => Ok(Expr::Bool(true)),
            Tok::Ident(n) if n == "false" => Ok(Expr::Bool(false)),
            Tok::Ident(n) => Ok(Expr::Ident(n)),
            Tok::Op("(") => {
                let e = self.expr(0)?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Op(o) => Err(self.err(format!("unexpected {o:?}"))),
        }
    }
}

/// Parses a guard expression.
pub fn parse(src: &str) -> Result<Expr, Error> {
    let toks = lex(src)?;
    if toks.contains(&Tok::Op("=>")) {
        return Err(Error::Guard(format!(
            "{src:?}: `=>` is a constraint form, not a guard"
        )));
    }
    let mut p = Parser {
        toks,
        pos: 0,
        src: src.to_string(),
    };
    let e = p.expr(0)?;
    if p.pos != p.toks.len() {
        return Err(p.err(format!("trailing input at token {}", p.pos)));
    }
    Ok(e)
}

/// The top-level `&&` clauses, in order: each becomes its own check, and the
/// first one that fails is the one both sides report.
pub fn split_and(e: &Expr) -> Vec<Expr> {
    match e {
        Expr::Bin(BinOp::And, l, r) => {
            let mut v = split_and(l);
            v.extend(split_and(r));
            v
        }
        other => vec![other.clone()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_clauses() {
        let e = parse("owners[tokenId] == from && (caller == from || approved[tokenId] == caller || operators[from][caller])").unwrap();
        let c = split_and(&e);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].to_string(), "owners[tokenId] == from");
        assert_eq!(
            c[1].to_string(),
            "caller == from || approved[tokenId] == caller || operators[from][caller]"
        );
    }

    #[test]
    fn nested_index() {
        let e = parse("operators[owners[tokenId]][caller]").unwrap();
        let (root, keys) = e.index_chain().unwrap();
        assert_eq!(root, "operators");
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].to_string(), "owners[tokenId]");
    }

    #[test]
    fn zero_address_and_arith() {
        let e = parse("to != address(0) && a + b * 2 >= c").unwrap();
        let c = split_and(&e);
        assert!(matches!(&c[0], Expr::Bin(BinOp::Ne, _, r) if r.is_zero_address()));
        assert_eq!(c[1].to_string(), "a + b * 2 >= c");
        assert_eq!(
            parse("(a + b) * 2 > c").unwrap().to_string(),
            "(a + b) * 2 > c"
        );
    }

    #[test]
    fn refuses_what_a_contract_computes_differently() {
        assert!(parse("a / 2 > b").is_err());
        assert!(parse("a % 2 == 0").is_err());
        assert!(parse("a > 1.5").is_err());
        assert!(parse("s.total > 0").is_err());
    }
}
