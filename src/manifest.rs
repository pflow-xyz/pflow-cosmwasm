//! The ontology's `pflow-contract-manifest` v1 realizations manifest.

use crate::Error;

/// The realizations manifest (stub until written).
pub fn realizations(_results: &str) -> Result<String, Error> {
    Err(Error::Unsupported("manifest: not yet".into()))
}
