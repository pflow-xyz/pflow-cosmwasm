//! The schema's type strings (`uint256`, `address`, `bytes32`, `bool`, a
//! declared struct, `map[K]V`) as the value types a CosmWasm contract
//! stores and passes.

use std::fmt;

use pflow_tokenmodel::Schema;

use crate::Error;

/// A stored or passed value: everything a token model's data states hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scalar {
    /// `uint256` / `uint*` / `int` (token places): `cosmwasm_std::Uint256`
    /// in the contract, held within int64 as every pflow implementation
    /// holds it.
    Uint,
    /// `address`: a bech32 `String`; the empty string is `address(0)`.
    Addr,
    /// `bool`.
    Bool,
    /// `bytes32`: a `0x` + 64 lowercase hex digits `String` (a role id).
    Bytes32,
    /// A struct the schema declares in `types`, by its index there.
    Struct(usize),
    /// A list of `uint256`: the array bindings of a batch arc (`ids`,
    /// `values`). Only ever a parameter.
    Uints,
}

impl fmt::Display for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Scalar::Uint => f.write_str("uint256"),
            Scalar::Addr => f.write_str("address"),
            Scalar::Bool => f.write_str("bool"),
            Scalar::Bytes32 => f.write_str("bytes32"),
            Scalar::Struct(i) => write!(f, "struct#{i}"),
            Scalar::Uints => f.write_str("uint256[]"),
        }
    }
}

impl Scalar {
    /// Whether arcs add and subtract it (else they assign and clear it).
    pub fn is_numeric(self) -> bool {
        self == Scalar::Uint
    }
}

/// The shape of one state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateTy {
    /// A Petri-net place (`:kind token`): a token count, fired by the
    /// pflow-metamodel firing rule.
    Token,
    /// A single value.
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

/// Parses a scalar type name; a declared struct resolves through `schema`.
pub fn parse_scalar(s: &str, schema: &Schema) -> Result<Scalar, Error> {
    match s.trim() {
        "" | "uint256" | "uint" | "int" | "uint64" | "uint128" => Ok(Scalar::Uint),
        "address" => Ok(Scalar::Addr),
        "bool" => Ok(Scalar::Bool),
        "bytes32" => Ok(Scalar::Bytes32),
        other => match schema.types.iter().position(|t| t.name == other) {
            Some(i) => Ok(Scalar::Struct(i)),
            None => Err(Error::Unsupported(format!("type {other:?}"))),
        },
    }
}

/// Parses a data state's type string.
pub fn parse_state_type(s: &str, schema: &Schema) -> Result<StateTy, Error> {
    let mut rest = s.trim();
    let mut keys = Vec::new();
    while let Some(after) = rest.strip_prefix("map[") {
        let close = after
            .find(']')
            .ok_or_else(|| Error::Unsupported(format!("type {s:?}: unclosed map[")))?;
        let k = parse_scalar(&after[..close], schema)?;
        if !matches!(k, Scalar::Uint | Scalar::Addr | Scalar::Bytes32) {
            return Err(Error::Unsupported(format!("type {s:?}: {k} map keys")));
        }
        keys.push(k);
        rest = &after[close + 1..];
    }
    let value = parse_scalar(rest, schema)?;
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
        let s = Schema::default();
        assert_eq!(
            parse_state_type("map[address]map[address]uint256", &s).unwrap(),
            StateTy::Map {
                keys: vec![Scalar::Addr, Scalar::Addr],
                value: Scalar::Uint
            }
        );
        assert_eq!(
            parse_state_type("map[bytes32]map[address]bool", &s).unwrap(),
            StateTy::Map {
                keys: vec![Scalar::Bytes32, Scalar::Addr],
                value: Scalar::Bool
            }
        );
        assert_eq!(
            parse_state_type("uint256", &s).unwrap(),
            StateTy::Scalar(Scalar::Uint)
        );
        assert!(parse_state_type("map[address]VestingSchedule", &s).is_err());
        assert!(parse_state_type("map[bool]uint256", &s).is_err());
    }

    #[test]
    fn declared_structs() {
        let mut s = Schema::default();
        s.types.push(pflow_tokenmodel::schema::StructType {
            name: "VestingSchedule".into(),
            fields: vec![],
        });
        assert_eq!(
            parse_state_type("map[uint256]VestingSchedule", &s).unwrap(),
            StateTy::Map {
                keys: vec![Scalar::Uint],
                value: Scalar::Struct(0)
            }
        );
    }
}
