//! Bazel only: `//backends/cosmwasm:<Name>_conformance` (docs/bazel.md).
//!
//! One canonical standard's conformance vectors against its committed
//! contract in cw-multi-test: what `conformance/tests/conformance.rs` does
//! for every net at once, for one net, on that net's slice of
//! `conformance/testdata/conformance.json` (`CW_CONFORMANCE_VECTORS`,
//! `CW_CONFORMANCE_NET`). The contract is linked as `contract_under_test`
//! (a rules_rust crate alias), with `--cfg with_reply` when it has a reply
//! entry point, so each standard's target links only its own contract and a
//! change to one contract re-runs only its own target.
//!
//! Every vector must agree, or be listed in `conformance/skip.json` with the
//! kind it is (a not_a_call vector with its shared class) (and every listed vector of this net must run). The manifest
//! and the README's parity table stay with the whole-file test.

use std::collections::BTreeMap;

use contract_under_test as c;
use cosmwasm_std::Empty;
use cw_multi_test::{Contract, ContractWrapper};
use pflow_cosmwasm::ir;
use pflow_cosmwasm_harness::chain::{Deploy, MultiTest};
use pflow_cosmwasm_harness::vectors::{self as runner, Class};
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

#[test]
fn every_vector_of_the_net() {
    let path = env("CW_CONFORMANCE_VECTORS");
    let net = env("CW_CONFORMANCE_NET");
    let doc: Value = serde_json::from_slice(&std::fs::read(&path).expect("read the slice"))
        .expect("parse the slice");
    let nets: Vec<&String> = doc["nets"].as_object().expect("nets").keys().collect();
    assert_eq!(nets, [&net], "{path} is not the slice for {net}");

    let (dir, schema) = standard(&net);
    let ir = ir::build(&schema).expect("the committed contract's schema builds");
    let skip: Value =
        serde_json::from_slice(&std::fs::read(env("CW_SKIP")).expect("read skip.json"))
            .expect("parse skip.json");
    let listed: BTreeMap<String, Value> = skip["vectors"]
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();

    let mut failures = Vec::new();
    let mut ran = Vec::new();
    let firings = doc["firings"].as_array().expect("firings");
    assert!(!firings.is_empty(), "{net}: no vectors");
    for v in firings {
        let run = runner::run(&ir, &schema, &doc, v, &|d: &Deploy| {
            MultiTest::new(code(), d)
        });
        println!(
            "{:<58} expect {:<22} contract {:<40} {}",
            run.name,
            run.expect,
            run.contract,
            run.class.result()
        );
        let kind = match &run.class {
            Class::KnownDisagreement(_) => Some("known_disagreement"),
            Class::NotACall(_) => Some("not_a_call"),
            Class::Disagree(d) => {
                failures.push(format!("{}: {d}", run.name));
                None
            }
            _ => None,
        };
        match (kind, listed.get(&run.name)) {
            (None, None) => {}
            (Some("not_a_call"), Some(x)) if x["kind"] == "not_a_call" => {
                let Class::NotACall(c) = &run.class else {
                    unreachable!()
                };
                if x["class"].as_str() != Some(c.as_str()) {
                    failures.push(format!(
                        "{}: not a call as {c}, skip.json says {}",
                        run.name, x["class"]
                    ));
                }
            }
            (Some(k), Some(x)) if x["kind"] == k => {}
            (Some(k), Some(x)) => {
                failures.push(format!("{}: {k}, skip.json says {}", run.name, x["kind"]))
            }
            (Some(k), None) => {
                failures.push(format!("{}: {k}, and skip.json does not list it", run.name))
            }
            (None, Some(_)) if matches!(run.class, Class::Agree) => failures.push(format!(
                "{}: agrees now: drop its skip.json entry",
                run.name
            )),
            (None, Some(_)) => {}
        }
        ran.push(run.name);
    }
    // skip.json's entries for this net's vectors (vector names start with
    // the standard's name) all ran.
    let prefix = format!("{}/", net.trim_start_matches("pflow/"));
    for name in listed.keys().filter(|n| n.starts_with(&prefix)) {
        if !ran.contains(name) {
            failures.push(format!("{name}: in skip.json, and no such vector ran"));
        }
    }
    println!("{net} ({dir}): {} vectors", ran.len());
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Conformance v6, on this net's slice: each trace on one deployment, the
/// state carried (`vectors::run_trace`).
#[test]
fn every_trace_of_the_net() {
    let path = env("CW_CONFORMANCE_VECTORS");
    let net = env("CW_CONFORMANCE_NET");
    let doc: Value = serde_json::from_slice(&std::fs::read(&path).expect("read the slice"))
        .expect("parse the slice");
    let (dir, schema) = standard(&net);
    let ir = ir::build(&schema).expect("the committed contract's schema builds");
    let traces = runner::traces_of(&doc, &net);
    assert!(!traces.is_empty(), "{net}: no traces");
    let mut failures = Vec::new();
    let (mut steps, mut valid, mut refused, mut skipped) = (0, 0, 0, 0);
    for t in &traces {
        let run = runner::run_trace(&ir, &schema, &doc, t, &|d: &Deploy| MultiTest::new(code(), d));
        steps += run.steps;
        valid += run.valid;
        refused += run.refused;
        skipped += run.skipped;
        failures.extend(run.failures);
    }
    println!(
        "{net} ({dir}): {} traces, {steps} steps: {valid} valid, {refused} refused as the net says, {skipped} not a call",
        traces.len()
    );
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}
