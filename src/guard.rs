//! Guard expressions: pflow-tokenmodel's shared AST, and what of it a
//! contract translates.
//!
//! The lexer, parser and AST are `pflow_tokenmodel::guard` (go-pflow's
//! `tokenmodel/guard`, ported), the ones pflow-solidity and pflow-cel use, so
//! a guard parses to the same [`Node`] tree in every backend. This module
//! adds only what this backend needs on top:
//!
//! - [`parse`]: the shared parse, then the refusals below, as [`Error::Guard`];
//! - [`split_and`]: the top-level `&&` clauses, each its own contract check;
//! - [`text`]: the canonical text of a clause, which
//!   `ContractError::GuardFailed` carries as `expr`;
//! - small readers ([`is_zero_address`], [`index_chain`], [`int`]) the
//!   translators share.
//!
//! [`crate::codegen`] translates each clause into a Rust check and
//! [`crate::reference`] evaluates the same tree against a pflow marking, so a
//! guard cannot mean one thing in the contract and another in the reference.
//!
//! Translated: identifiers, unsigned integer literals, `true`/`false`,
//! indexing `m[k]`, calls (only `address(0)` is typed), unary `!`, and
//! `|| && == != < <= > >= + - *`. Refused, as by go-pflow's Solidity backend:
//! `/` and `%` (go-pflow's evaluator divides as float64, a contract as
//! integers), fractional literals, unary minus (a `uint256` has no
//! negatives), string literals, and field access (no struct states).

use std::fmt;

use pflow_tokenmodel::guard::parser::{binary_precedence, PREC_POSTFIX, PREC_UNARY};
pub use pflow_tokenmodel::guard::Node;

use crate::Error;

/// Parses a guard expression with the shared parser, then refuses what a
/// contract would compute differently from the net.
pub fn parse(src: &str) -> Result<Node, Error> {
    let node =
        pflow_tokenmodel::guard::parse(src).map_err(|e| Error::Guard(format!("{src:?}: {e}")))?;
    let mut refusal: Option<String> = None;
    node.walk(&mut |n| {
        if refusal.is_some() {
            return;
        }
        refusal = match n {
            Node::Binary { op, .. } if op == "/" || op == "%" => Some(format!(
                "operator {op} is not translated: go-pflow's guard divides as float64, a contract as integers"
            )),
            Node::Unary { op, .. } if op == "-" => {
                Some("unary minus: a contract's uint256 has no negatives".into())
            }
            Node::Float(v) => Some(format!(
                "fractional literal {v}: a contract's uint256 has none"
            )),
            Node::Str(s) => Some(format!(
                "string literal {s:?}: no state holds a string"
            )),
            Node::Field { field, .. } => Some(format!(
                "field access .{field} is not translated (no struct states)"
            )),
            _ => None,
        };
    });
    match refusal {
        Some(m) => Err(Error::Guard(format!("{src:?}: {m}"))),
        None => Ok(node),
    }
}

/// The top-level `&&` clauses, in order: each becomes its own check, and the
/// first one that fails is the one both sides report.
pub fn split_and(e: &Node) -> Vec<Node> {
    e.conjuncts().into_iter().cloned().collect()
}

/// True for `address(0)`.
pub fn is_zero_address(e: &Node) -> bool {
    matches!(e, Node::Call { func, args } if func == "address" && args.len() == 1 && args[0] == Node::Number(0))
}

/// The identifier an index chain starts from (`operators` in
/// `operators[a][b]`), with its keys in order.
pub fn index_chain(e: &Node) -> Option<(&str, Vec<&Node>)> {
    let mut keys = Vec::new();
    let mut cur = e;
    while let Node::Index { object, index } = cur {
        keys.push(index.as_ref());
        cur = object;
    }
    match cur {
        Node::Identifier(name) if !keys.is_empty() => {
            keys.reverse();
            Some((name, keys))
        }
        _ => None,
    }
}

/// An integer literal's value. [`parse`] admits no negative literal (the
/// shared parser reads a leading `-` as unary minus, which is refused).
pub fn int(n: i64) -> u128 {
    u128::try_from(n).expect("guard integer literals are non-negative")
}

/// True for the comparison operators.
pub fn is_comparison(op: &str) -> bool {
    matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=")
}

/// The canonical text of an expression: what `ContractError::GuardFailed`
/// carries as `expr`. Parenthesised only where the guard grammar needs it
/// (the shared [`Node`]'s own `Display` is go-pflow's fully parenthesised
/// `String()`, kept for diagnostics).
pub fn text(e: &Node) -> Text<'_> {
    Text(e)
}

/// See [`text`].
pub struct Text<'a>(pub &'a Node);

impl fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `parent` is the binding strength the context needs; a binary node
        // weaker than that is parenthesised. Left operands are printed at the
        // operator's own strength, right operands one tighter, so `a - (b -
        // c)` keeps its parentheses and `a - b - c` gets none.
        fn go(e: &Node, parent: u8, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match e {
                Node::Identifier(n) => f.write_str(n),
                Node::Number(n) => write!(f, "{n}"),
                Node::Bool(b) => write!(f, "{b}"),
                Node::Float(v) => write!(f, "{v}"),
                Node::Str(s) => write!(f, "{s:?}"),
                Node::Index { object, index } => {
                    go(object, PREC_POSTFIX, f)?;
                    f.write_str("[")?;
                    go(index, 0, f)?;
                    f.write_str("]")
                }
                Node::Field { object, field } => {
                    go(object, PREC_POSTFIX, f)?;
                    write!(f, ".{field}")
                }
                Node::Call { func, args } => {
                    write!(f, "{func}(")?;
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            f.write_str(", ")?;
                        }
                        go(a, 0, f)?;
                    }
                    f.write_str(")")
                }
                Node::Unary { op, operand } => {
                    f.write_str(op)?;
                    go(operand, PREC_UNARY, f)
                }
                Node::Binary { op, left, right } => {
                    let p = binary_precedence(op).expect("parser emits binary operators only");
                    let paren = p < parent;
                    if paren {
                        f.write_str("(")?;
                    }
                    go(left, p, f)?;
                    write!(f, " {op} ")?;
                    go(right, p + 1, f)?;
                    if paren {
                        f.write_str(")")?;
                    }
                    Ok(())
                }
            }
        }
        go(self.0, 0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(e: &Node) -> String {
        text(e).to_string()
    }

    #[test]
    fn precedence_and_clauses() {
        let e = parse("owners[tokenId] == from && (caller == from || approved[tokenId] == caller || operators[from][caller])").unwrap();
        let c = split_and(&e);
        assert_eq!(c.len(), 2);
        assert_eq!(t(&c[0]), "owners[tokenId] == from");
        assert_eq!(
            t(&c[1]),
            "caller == from || approved[tokenId] == caller || operators[from][caller]"
        );
    }

    #[test]
    fn nested_index() {
        let e = parse("operators[owners[tokenId]][caller]").unwrap();
        let (root, keys) = index_chain(&e).unwrap();
        assert_eq!(root, "operators");
        assert_eq!(keys.len(), 2);
        assert_eq!(t(keys[0]), "owners[tokenId]");
    }

    #[test]
    fn zero_address_and_arith() {
        let e = parse("to != address(0) && a + b * 2 >= c").unwrap();
        let c = split_and(&e);
        assert!(
            matches!(&c[0], Node::Binary { op, right, .. } if op == "!=" && is_zero_address(right))
        );
        assert_eq!(t(&c[1]), "a + b * 2 >= c");
        assert_eq!(t(&parse("(a + b) * 2 > c").unwrap()), "(a + b) * 2 > c");
        assert_eq!(t(&parse("a - (b - c) > 0").unwrap()), "a - (b - c) > 0");
        assert_eq!(t(&parse("!(a > b) || !c").unwrap()), "!(a > b) || !c");
    }

    #[test]
    fn refuses_what_a_contract_computes_differently() {
        assert!(parse("a / 2 > b").is_err());
        assert!(parse("a % 2 == 0").is_err());
        assert!(parse("a > 1.5").is_err());
        assert!(parse("s.total > 0").is_err());
        assert!(parse("-a < 1").is_err());
        assert!(parse("name == \"x\"").is_err());
    }

    #[test]
    fn shared_parser_errors_surface() {
        // Comparisons do not chain in the shared grammar.
        assert!(parse("a < b < c").is_err());
        assert!(parse("a > ").is_err());
        assert!(parse("a & b").is_err());
    }

    /// The shared AST is the tree pflow-solidity and pflow-cel read: the
    /// same guard is the same `Node`, and its go-pflow `String()` is kept.
    #[test]
    fn same_tree_as_the_shared_parser() {
        let src = "balances[from] >= amount && to != address(0)";
        let ours = parse(src).unwrap();
        assert_eq!(ours, pflow_tokenmodel::guard::parse(src).unwrap());
        assert_eq!(
            ours.to_string(),
            "((balances[from] >= amount) && (to != address(0)))"
        );
    }
}
