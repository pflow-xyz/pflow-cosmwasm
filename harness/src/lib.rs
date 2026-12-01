//! Holds a generated CosmWasm contract to pflow's firing rule
//! (`pflow_tokenmodel::firing`, through `pflow_tokenmodel::Runtime`): the
//! harness the generated `tests/parity.rs`, the conformance runner
//! (`conformance/`) and the cosmwasm-vm walks (`wasm-parity/`) share.

pub mod addr;
pub mod bridge;
pub mod chain;
pub mod evidence;
pub mod oz;
pub mod parity;
pub mod vectors;
pub mod verdict;
