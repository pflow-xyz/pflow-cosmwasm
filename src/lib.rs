//! CosmWasm contract generation for pflow token models.
//!
//! The third pflow contract backend, beside pflow-solidity (EVM) and
//! pflow-solana (Anchor). Given a pflow-tokenmodel [`Schema`] (read from the
//! pflow-dsl S-expression form or the schema JSON), [`generate`] writes a
//! CosmWasm contract crate (cosmwasm-std + cw-storage-plus):
//!
//! - one storage item or map per state, holding the marking;
//! - `InstantiateMsg` with the schema's genesis parameters;
//! - one `ExecuteMsg` variant per transition (unknown fields refused), its
//!   fields the transition's parameters plus the evidence its declared
//!   bindings need (an ERC-2612 signature, a verifier proof);
//! - the access modifier (`onlyOwner`, `onlyRole(R)`) checked before the
//!   guard, with OpenZeppelin's errors, then each top-level `&&` clause of
//!   the guard as a check with CEL's semantics ([`guard`]), reverting with
//!   the OpenZeppelin error the schema declares for it or `PflowGuardFalse`;
//! - the declared bindings computed in the contract: the block time, the
//!   ERC-4626 and ERC-5725 views, the permit signature, receiver callbacks
//!   as `SubMsg`s settled in `reply`, a stub proof verifier;
//! - the effect, by `pflow_tokenmodel::firing`'s rule;
//! - an event per fired transition;
//! - `QueryMsg::Marking {}`, a point query per state and `QueryMsg::Model {}`;
//! - `tests/parity.rs`: seeded walks fired on `pflow_tokenmodel::Runtime`
//!   and on the contract in cw-multi-test, which must agree after every step
//!   (the harness is `harness/`).

pub mod codegen;
pub mod guard;
pub mod ir;
pub mod oz;
pub mod types;

use std::path::Path;

pub use pflow_tokenmodel::Schema;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("schema: {0}")]
    Schema(String),
    #[error("guard: {0}")]
    Guard(String),
    #[error("type: {0}")]
    Type(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Generation options.
#[derive(Debug, Clone)]
pub struct Options {
    /// The contract crate's package name (`pflow-erc20`).
    pub crate_name: String,
    /// The dependency line the generated parity tests use for the harness
    /// crate. The default is a path two directories up and into `harness/`
    /// (`generated/<name>/` in this repo).
    pub harness_dep: String,
}

impl Options {
    pub fn new(crate_name: &str) -> Self {
        Options {
            crate_name: crate_name.to_string(),
            harness_dep: r#"{ path = "../../harness" }"#.to_string(),
        }
    }
}

/// Reads a schema from pflow-dsl S-expression text (`(schema ...)`) or
/// pflow-tokenmodel schema JSON.
pub fn parse_schema(text: &str) -> Result<Schema, Error> {
    let t = text.trim_start();
    if t.starts_with('{') {
        let s: Schema = serde_json::from_str(t).map_err(|e| Error::Schema(e.to_string()))?;
        s.validate().map_err(|e| Error::Schema(e.to_string()))?;
        Ok(s)
    } else {
        pflow_dsl::parse_schema(t).map_err(Error::Schema)
    }
}

/// Reads a schema file (`.sexpr`/`.pflow` DSL or `.json`).
pub fn load_schema(path: &Path) -> Result<Schema, Error> {
    parse_schema(&std::fs::read_to_string(path)?)
}

/// One generated file, its path relative to the contract crate root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub contents: String,
}

/// Generates the contract crate for `schema`.
pub fn generate(schema: &Schema, opts: &Options) -> Result<Vec<File>, Error> {
    let ir = ir::build(schema)?;
    codegen::contract_crate(schema, &ir, opts)
}

/// The crate (and `generated/` directory) name of a canonical standard:
/// `pflow/ERC20` -> `pflow-erc20`.
pub fn standard_dir(id: &str) -> String {
    format!(
        "pflow-{}",
        id.split_once('/')
            .map(|(_, n)| n)
            .unwrap_or(id)
            .to_ascii_lowercase()
    )
}

/// Writes `files` under `dir`, creating directories as needed.
pub fn write_files(dir: &Path, files: &[File]) -> Result<(), Error> {
    for f in files {
        let p = dir.join(&f.path);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, &f.contents)?;
    }
    Ok(())
}

/// `transferFrom` -> `transfer_from`, `tokenId` -> `token_id`: the Rust
/// field and the JSON message name of a schema identifier.
pub fn snake(s: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c == '-' || c == ' ' || c == '.' || c == ':' {
            out.push('_');
            prev_lower = false;
        } else if c.is_ascii_uppercase() {
            if prev_lower {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
            prev_lower = false;
        } else {
            out.push(c);
            prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        }
    }
    const KEYWORDS: &[&str] = &[
        "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
        "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
        "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final",
        "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
    ];
    if KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// `transferFrom` -> `TransferFrom`: the Rust variant name.
pub fn camel(s: &str) -> String {
    snake(s)
        .trim_end_matches('_')
        .split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(snake("transferFrom"), "transfer_from");
        assert_eq!(snake("tokenId"), "token_id");
        assert_eq!(snake("totalSupply"), "total_supply");
        assert_eq!(snake("type"), "type_");
        assert_eq!(camel("setApprovalForAll"), "SetApprovalForAll");
        assert_eq!(camel("mint"), "Mint");
    }
}
