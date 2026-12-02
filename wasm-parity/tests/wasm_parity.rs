//! The parity walks and pflow-cel's conformance vectors again, against the
//! `.wasm` files `make wasm` builds (after the wasm-opt lowering, the bytes
//! cosmwasm-check passed), executed in cosmwasm-vm.
//!
//! The vectors must give the verdicts cw-multi-test gave: for the
//! canonical standards, each vector's `result` and `contract` in the
//! committed manifest (`ontology/cosmwasm.json`); for every vector, no
//! disagreement.
//!
//! `#[ignore]`d because they need the wasm built first: `make wasm-parity`.

use std::collections::BTreeMap;

use pflow_cosmwasm::ir;
use pflow_cosmwasm_conformance::{root, route, vectors, Route, MANIFEST};
use pflow_cosmwasm_harness::chain::Deploy;
use pflow_cosmwasm_harness::parity;
use pflow_cosmwasm_harness::vectors::{self as runner, Class};
use pflow_cosmwasm_wasm_parity::{wasm_of, VmChain};
use serde_json::Value;

fn dirs() -> Vec<String> {
    let mut d: Vec<String> = std::fs::read_dir(root().join("generated"))
        .expect("generated/")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|d| {
            root()
                .join("generated")
                .join(d)
                .join("pflow/schema.json")
                .exists()
        })
        .collect();
    d.sort();
    d
}

#[test]
#[ignore = "needs the contracts built: make wasm-parity"]
fn walks_in_cosmwasm_vm() {
    for dir in dirs() {
        let wasm = wasm_of(&dir);
        let schema = std::fs::read_to_string(
            root()
                .join("generated")
                .join(&dir)
                .join("pflow/schema.json"),
        )
        .unwrap();
        let s: Value = serde_json::from_str(&schema).unwrap();
        let mut focuses: Vec<Option<String>> = vec![None];
        for a in s["actions"].as_array().unwrap() {
            focuses.push(Some(a["id"].as_str().unwrap().to_string()));
        }
        for f in &focuses {
            parity::check_with(&schema, &|d: &Deploy| VmChain::new(&wasm, d), f.as_deref())
                .assert_covered();
        }
        eprintln!("{dir}: wasm parity OK ({} walks)", focuses.len());
    }
}

#[test]
#[ignore = "needs the contracts built: make wasm-parity"]
fn vectors_in_cosmwasm_vm() {
    let doc = vectors();
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(root().join(MANIFEST)).unwrap()).unwrap();
    let mut committed: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for n in manifest["nets"].as_array().unwrap() {
        for v in n["vectors"].as_array().unwrap() {
            committed.insert(
                v["id"].as_str().unwrap().to_string(),
                (
                    v["result"].as_str().unwrap().to_string(),
                    v["contract"].as_str().unwrap().to_string(),
                    v["not_a_call"].as_str().unwrap_or_default().to_string(),
                ),
            );
        }
    }
    let mut wasms: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut routes: BTreeMap<String, Route> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    for v in doc["firings"].as_array().unwrap() {
        let net = v["net"].as_str().unwrap().to_string();
        let r = routes
            .entry(net.clone())
            .or_insert_with(|| route(&doc, &net))
            .clone();
        let (dir, schema) = match r {
            Route::Standard { dir, schema } | Route::Example { dir, schema } => (dir, schema),
            _ => continue,
        };
        let wasm = wasms.entry(dir.clone()).or_insert_with(|| wasm_of(&dir));
        let ir = ir::build(&schema).unwrap();
        let run = runner::run(&ir, &schema, &doc, v, &|d: &Deploy| VmChain::new(wasm, d));
        *tally.entry(run.class.result()).or_default() += 1;
        if let Class::Disagree(d) = &run.class {
            failures.push(format!("{}: {d}", run.name));
        }
        if let Some((result, contract, class)) = committed.get(&run.name) {
            let ours = match &run.class {
                Class::NotACall(c) => c.as_str(),
                _ => "",
            };
            if (result.as_str(), contract.as_str(), class.as_str())
                != (run.class.result(), run.contract.as_str(), ours)
            {
                failures.push(format!(
                    "{}: cosmwasm-vm says {} ({}) {ours}, cw-multi-test said {result} ({contract}) {class}",
                    run.name,
                    run.class.result(),
                    run.contract
                ));
            }
        }
    }
    eprintln!("vectors in cosmwasm-vm: {tally:?}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Conformance v6 in cosmwasm-vm: every trace of every routed net, on the
/// built `.wasm`, state carried (`vectors::run_trace`).
#[test]
#[ignore = "needs the contracts built: make wasm-parity"]
fn traces_in_cosmwasm_vm() {
    let doc = vectors();
    let mut wasms: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut routes: BTreeMap<String, Route> = BTreeMap::new();
    let mut failures = Vec::new();
    let (mut traces, mut steps) = (0, 0);
    for t in doc["traces"].as_array().unwrap() {
        let net = t["net"].as_str().unwrap().to_string();
        let r = routes
            .entry(net.clone())
            .or_insert_with(|| route(&doc, &net))
            .clone();
        let (dir, schema) = match r {
            Route::Standard { dir, schema } | Route::Example { dir, schema } => (dir, schema),
            _ => continue,
        };
        let wasm = wasms.entry(dir.clone()).or_insert_with(|| wasm_of(&dir));
        let ir = ir::build(&schema).unwrap();
        let run = runner::run_trace(&ir, &schema, &doc, t, &|d: &Deploy| VmChain::new(wasm, d));
        traces += 1;
        steps += run.steps;
        failures.extend(run.failures);
    }
    eprintln!("traces in cosmwasm-vm: {traces} traces, {steps} steps");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
