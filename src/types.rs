//! The schema's type strings (`uint256`, `address`, `bool`, `map[K]V`) as
//! the three scalar types a CosmWasm contract stores.

use std::fmt;

use crate::Error;

/// A stored or passed value: everything a token model's data states hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scalar {
    /// `uint256` / `int`: `cosmwasm_std::Uint256` in the contract.
    Uint,
    /// `address`: a bech32 `String`; the empty string is `address(0)`.
    Addr,
    /// `bool`.
    Bool,
}

impl fmt::Display for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Scalar::Uint => "uint256",
            Scalar::Addr => "address",
            Scalar::Bool => "bool",
        })
    }
}

/// The shape of one state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateTy {
    /// A Petri-net place (`:kind token`): a token count, fired by the
    /// pflow-metamodel firing rule.
    Token,
    /// A single value (`uint256`, `address`, `bool`).
    Scalar(Scalar),
    /// `map[K1]...map[Kn]V`, n in 1..=3.
    Map { keys: Vec<Scalar>, value: Scalar },
}

impl StateTy {
    pub fn value(&self) -> Scalar {
        match self {
            StateTy::Token => Scalar::Uint,
            StateTy::Scalar(s) => *s,
            StateTy::Map { value, .. } => *value,
        }
    }

    pub fn keys(&self) -> &[Scalar] {
        match self {
            StateTy::Map { keys, .. } => keys,
            _ => &[],
        }
    }
}

/// Parses a scalar type name.
pub fn parse_scalar(s: &str) -> Result<Scalar, Error> {
    match s.trim() {
        "" | "uint256" | "uint" | "int" | "uint64" | "uint128" => Ok(Scalar::Uint),
        "address" => Ok(Scalar::Addr),
        "bool" => Ok(Scalar::Bool),
        other => Err(Error::Unsupported(format!("type {other:?}"))),
    }
}

/// Parses a data state's type string.
pub fn parse_state_type(s: &str) -> Result<StateTy, Error> {
    let mut rest = s.trim();
    let mut keys = Vec::new();
    while let Some(after) = rest.strip_prefix("map[") {
        let close = after
            .find(']')
            .ok_or_else(|| Error::Unsupported(format!("type {s:?}: unclosed map[")))?;
        keys.push(parse_scalar(&after[..close])?);
        rest = &after[close + 1..];
    }
    let value = parse_scalar(rest)?;
    if keys.is_empty() {
        return Ok(StateTy::Scalar(value));
    }
    if keys.len() > 3 {
        return Err(Error::Unsupported(format!(
            "type {s:?}: more than 3 map keys"
        )));
    }
    Ok(StateTy::Map { keys, value })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_maps() {
        assert_eq!(
            parse_state_type("map[address]map[address]uint256").unwrap(),
            StateTy::Map {
                keys: vec![Scalar::Addr, Scalar::Addr],
                value: Scalar::Uint
            }
        );
        assert_eq!(
            parse_state_type("map[uint256]address").unwrap(),
            StateTy::Map {
                keys: vec![Scalar::Uint],
                value: Scalar::Addr
            }
        );
        assert_eq!(
            parse_state_type("uint256").unwrap(),
            StateTy::Scalar(Scalar::Uint)
        );
        assert!(parse_state_type("map[address]VestingSchedule").is_err());
    }
}
