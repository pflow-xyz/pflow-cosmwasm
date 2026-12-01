//! A contract's refusal as a pflow violation kind.
//!
//! Every `ContractError` but `Std` starts with `[pflow:<kind> at=<x> ...]`
//! (`<kind>` a `firing::Kind` name). A message the contract cannot read
//! fails in serde before the contract runs; its text names the field.

use pflow_cosmwasm::snake;

/// What the contract said, as `(kind, at)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub kind: String,
    pub at: String,
    /// The guard clause (0-based), for a guard refusal.
    pub clause: Option<u32>,
    /// The OpenZeppelin error name, when the contract raised one.
    pub oz: Option<String>,
    pub text: String,
}

fn between<'a>(t: &'a str, open: &str, close: char) -> Option<&'a str> {
    let i = t.find(open)? + open.len();
    let j = t[i..].find(close)? + i;
    Some(&t[i..j])
}

/// Reads a contract error's text.
pub fn refusal(text: &str) -> Refusal {
    let last = |k: &str| Refusal {
        kind: k.into(),
        at: String::new(),
        clause: None,
        oz: None,
        text: text.into(),
    };
    if let Some(tag) = between(text, "[pflow:", ']') {
        let mut parts = tag.split(' ');
        let kind = parts.next().unwrap_or_default().to_string();
        let mut at = String::new();
        let mut clause = None;
        for p in parts {
            if let Some(v) = p.strip_prefix("at=") {
                at = v.to_string();
            } else if let Some(v) = p.strip_prefix("clause=") {
                clause = v.parse().ok();
            }
        }
        let after = &text[text.find("[pflow:").unwrap() + tag.len() + 8..];
        let oz = after
            .trim_start()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .filter(|w| {
                w.starts_with("ERC") || w.starts_with("Ownable") || w.starts_with("AccessControl")
            })
            .map(str::to_string);
        return Refusal {
            kind,
            at,
            clause,
            oz,
            text: text.into(),
        };
    }
    if let Some(f) = between(text, "missing field `", '`') {
        return Refusal {
            at: f.to_string(),
            ..last("missing_binding")
        };
    }
    if let Some(f) = between(text, "unknown field `", '`') {
        return Refusal {
            at: f.to_string(),
            ..last("unknown_field")
        };
    }
    if let Some(f) = between(text, "unknown variant `", '`') {
        return Refusal {
            at: f.to_string(),
            ..last("unknown_transition")
        };
    }
    if text.contains("Error parsing into type")
        || text.contains("invalid type")
        || text.contains("kind: Parsing")
    {
        return last("malformed_bindings");
    }
    last("other")
}

/// Whether a refusal is the reference's violation `(kind, at)`.
pub fn agrees(r: &Refusal, kind: &str, at: &str) -> bool {
    match (r.kind.as_str(), kind) {
        ("missing_binding", "missing_binding") => r.at == snake(at) || r.at == at,
        ("unknown_field", "binding_shadows_state") => r.at == snake(at),
        ("unknown_transition", "unknown_transition") => true,
        ("malformed_bindings", "malformed_bindings") => r.at.is_empty() || r.at == at,
        (k, want) => k == want && r.at == at,
    }
}

/// Whether a message holds a negative integer where a `uint256` field is:
/// pflow's integers are int64, and the walks' client can propose `-3`, but
/// no CosmWasm client can send it (the `Uint256` field does not parse).
/// Such a firing is not a call.
pub fn unsendable(msg: &serde_json::Value, text: &str) -> bool {
    fn negative(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::String(s) => s
                .strip_prefix('-')
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())),
            serde_json::Value::Array(a) => a.iter().any(negative),
            serde_json::Value::Object(o) => o.values().any(negative),
            _ => false,
        }
    }
    negative(msg) && text.contains("u256")
}
