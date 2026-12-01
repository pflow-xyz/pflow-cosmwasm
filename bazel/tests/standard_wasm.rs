//! Bazel only: `//backends/cosmwasm:<Name>_wasm_test` (docs/bazel.md).
//!
//! One canonical standard's contract as the chain runs it: the `.wasm`
//! Bazel built for wasm32 with the release profile and lowered by wasm-opt
//! (`CW_WASM`, the bytes `<Name>_wasm_check` passes through cosmwasm-check),
//! executed in cosmwasm-vm. What `wasm-parity/tests/wasm_parity.rs` does for
//! every contract once `make wasm` has built them, for one:
//!
//! - the seeded parity walks (unfocused, then focused on each action), held
//!   to pflow_tokenmodel::Runtime step by step;
//! - every vector of its slice (`CW_CONFORMANCE_VECTORS`), whose verdict in
//!   cosmwasm-vm must be the one cw-multi-test gives the same contract's
//!   Rust (linked as `contract_under_test`). The whole-file test compares to
//!   the committed manifest instead; comparing here keeps the target's
//!   inputs to this one standard.

use contract_under_test as c;
use cosmwasm_std::Empty;
use cw_multi_test::{Contract, ContractWrapper};
use pflow_cosmwasm::ir;
use pflow_cosmwasm_harness::chain::{Deploy, MultiTest};
use pflow_cosmwasm_harness::parity;
use pflow_cosmwasm_harness::vectors::{self as runner, Class};
use pflow_cosmwasm_wasm_parity::VmChain;
use serde_json::Value;

#[cfg(not(with_reply))]
fn code() -> Box<dyn Contract<Empty>> {
    Box::new(ContractWrapper::new(
        c::contract::execute,
        c::contract::instantiate,
        c::contract::query,
    ))
}

#[cfg(with_reply)]
fn code() -> Box<dyn Contract<Empty>> {
    Box::new(
        ContractWrapper::new(
            c::contract::execute,
            c::contract::instantiate,
            c::contract::query,
        )
        .with_reply(c::contract::reply),
    )
}

/// The canonical standard `net` names: its generated/ directory and its
/// schema (genesis parameters unsubstituted), as the conformance crate's
/// `route` gives for a standard. Not that crate itself: it include_str!s the
/// whole vectors file, which would make every standard's target re-run on
/// any vector edit.
fn standard(net: &str) -> (String, pflow_tokenmodel::Schema) {
    let s = pflow_tokenmodel::standards::all()
        .into_iter()
        .find(|s| s.id == net)
        .unwrap_or_else(|| panic!("{net} is not a canonical standard"));
    (pflow_cosmwasm::standard_dir(&s.id), s.schema)
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set (a Bazel target sets it)"))
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn walks_in_cosmwasm_vm() {
    let wasm = read(&env("CW_WASM"));
    let schema = String::from_utf8(read(&env("CW_SCHEMA"))).expect("UTF-8");
    let s: Value = serde_json::from_str(&schema).expect("schema JSON");
    let mut focuses: Vec<Option<String>> = vec![None];
    for a in s["actions"].as_array().expect("actions") {
        focuses.push(Some(a["id"].as_str().expect("id").to_string()));
    }
    for f in &focuses {
        parity::check_with(&schema, &|d: &Deploy| VmChain::new(&wasm, d), f.as_deref())
            .assert_covered();
    }
    println!("wasm parity OK ({} walks)", focuses.len());
}

#[test]
fn vectors_in_cosmwasm_vm_as_in_cw_multi_test() {
    let wasm = read(&env("CW_WASM"));
    let net = env("CW_CONFORMANCE_NET");
    let doc: Value = serde_json::from_slice(&read(&env("CW_CONFORMANCE_VECTORS"))).expect("JSON");
    let (_, schema) = standard(&net);
    let ir = ir::build(&schema).expect("the schema builds");
    let mut failures = Vec::new();
    for v in doc["firings"].as_array().expect("firings") {
        let vm = runner::run(&ir, &schema, &doc, v, &|d: &Deploy| VmChain::new(&wasm, d));
        let mt = runner::run(&ir, &schema, &doc, v, &|d: &Deploy| {
            MultiTest::new(code(), d)
        });
        if let Class::Disagree(d) = &vm.class {
            failures.push(format!("{}: {d}", vm.name));
        }
        let other_class =
            matches!((&vm.class, &mt.class), (Class::NotACall(a), Class::NotACall(b)) if a != b);
        if other_class
            || (vm.class.result(), vm.contract.as_str())
                != (mt.class.result(), mt.contract.as_str())
        {
            failures.push(format!(
                "{}: cosmwasm-vm says {} ({}), cw-multi-test says {} ({})",
                vm.name,
                vm.class.result(),
                vm.contract,
                mt.class.result(),
                mt.contract
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn traces_in_cosmwasm_vm_as_in_cw_multi_test() {
    let wasm = read(&env("CW_WASM"));
    let net = env("CW_CONFORMANCE_NET");
    let doc: Value = serde_json::from_slice(&read(&env("CW_CONFORMANCE_VECTORS"))).expect("JSON");
    let (_, schema) = standard(&net);
    let ir = ir::build(&schema).expect("the schema builds");
    let traces = runner::traces_of(&doc, &net);
    assert!(!traces.is_empty(), "{net}: no traces");
    let mut failures = Vec::new();
    for t in traces {
        let vm = runner::run_trace(&ir, &schema, &doc, t, &|d: &Deploy| VmChain::new(&wasm, d));
        let mt = runner::run_trace(&ir, &schema, &doc, t, &|d: &Deploy| MultiTest::new(code(), d));
        failures.extend(vm.failures.iter().map(|f| format!("cosmwasm-vm: {f}")));
        if (vm.valid, vm.refused, vm.skipped) != (mt.valid, mt.refused, mt.skipped) {
            failures.push(format!(
                "{}: cosmwasm-vm ran {}/{}/{} (valid/refused/skipped), cw-multi-test {}/{}/{}",
                vm.name, vm.valid, vm.refused, vm.skipped, mt.valid, mt.refused, mt.skipped
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
