//! pflow-cel's conformance vectors (v5), every one, against the committed
//! contracts in cw-multi-test (the runner is
//! `pflow_cosmwasm_harness::vectors`).
//!
//! Every vector is either run or its net refused by the generator. A run
//! vector agrees with the contract, or carries a `not_a_call` class no
//! CosmWasm message can express (`vectors::NOT_A_CALL`), or one where the contract computes a binding the vector
//! gives otherwise and that changes pflow's verdict
//! (`known_disagreement`). `skip.json` lists every vector that does not
//! simply agree and every refused net, each with its reason; the test
//! requires the list to be exactly what happens, so a fix fails until its
//! entry goes. A vector that disagrees outright fails the test.
//!
//! The verdicts are then written as the ontology's realizations manifest
//! (`ontology/cosmwasm.json`) and the README's parity table: the test
//! regenerates both and fails on any difference. `PFLOW_COSMWASM_REGEN=1`
//! (`make manifest`) writes them instead.

use std::collections::BTreeMap;

use cosmwasm_std::Empty;
use cw_multi_test::{Contract, ContractWrapper};
use pflow_cosmwasm::ir;
use pflow_cosmwasm_conformance::{
    denominator_table, manifest_text, parity_table, root, route, skip, vectors,
    with_denominator_table, with_parity_table, Route, MANIFEST, VECTORS, VECTORS_SHA256,
};
use pflow_cosmwasm_harness::chain::{Deploy, MultiTest};
use pflow_cosmwasm_harness::vectors::{self as runner, Class, Run};
use serde_json::Value;
use sha2::{Digest, Sha256};

macro_rules! code {
    ($krate:ident) => {
        (|| -> Box<dyn Contract<Empty>> {
            Box::new(ContractWrapper::new(
                $krate::contract::execute,
                $krate::contract::instantiate,
                $krate::contract::query,
            ))
        }) as Code
    };
    ($krate:ident, reply) => {
        (|| -> Box<dyn Contract<Empty>> {
            Box::new(
                ContractWrapper::new(
                    $krate::contract::execute,
                    $krate::contract::instantiate,
                    $krate::contract::query,
                )
                .with_reply($krate::contract::reply),
            )
        }) as Code
    };
}

/// A contract's code for cw-multi-test.
type Code = fn() -> Box<dyn Contract<Empty>>;

/// Every committed contract, by its `generated/` directory.
fn contracts() -> BTreeMap<&'static str, Code> {
    BTreeMap::from([
        ("pflow-ownable", code!(pflow_ownable)),
        ("pflow-accesscontrol", code!(pflow_accesscontrol)),
        (
            "pflow-accesscontrolenumerable",
            code!(pflow_accesscontrolenumerable),
        ),
        ("pflow-erc20", code!(pflow_erc20)),
        ("pflow-erc721", code!(pflow_erc721, reply)),
        ("pflow-erc1155", code!(pflow_erc1155, reply)),
        ("pflow-erc2612", code!(pflow_erc2612)),
        ("pflow-erc1363", code!(pflow_erc1363, reply)),
        ("pflow-erc4626", code!(pflow_erc4626)),
        ("pflow-erc4907", code!(pflow_erc4907, reply)),
        ("pflow-erc5192", code!(pflow_erc5192, reply)),
        ("pflow-erc5725", code!(pflow_erc5725, reply)),
        ("pflow-zkpoll", code!(pflow_zkpoll)),
        ("pflow-combined", code!(pflow_combined, reply)),
        ("bitwrap-erc20", code!(pflow_bitwrap_erc20)),
        ("bitwrap-erc721", code!(pflow_bitwrap_erc721)),
        ("bitwrap-erc1155", code!(pflow_bitwrap_erc1155)),
        ("cel-gate", code!(pflow_cel_gate)),
        ("go-pflow-counter", code!(pflow_go_pflow_counter)),
        ("go-pflow-erc20", code!(pflow_go_pflow_erc20)),
        ("go-pflow-erc721", code!(pflow_go_pflow_erc721)),
        ("go-pflow-erc1155", code!(pflow_go_pflow_erc1155)),
        ("go-pflow-testtoken", code!(pflow_go_pflow_testtoken)),
        ("tickets", code!(pflow_tickets)),
    ])
}

fn regen() -> bool {
    std::env::var("PFLOW_COSMWASM_REGEN").is_ok_and(|v| v == "1")
}

/// Holds `path` (relative to the root) to `text`, or writes it.
fn hold(path: &str, text: &str) {
    let p = root().join(path);
    if regen() {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        eprintln!("wrote {path}");
        return;
    }
    let have = std::fs::read_to_string(&p).unwrap_or_default();
    assert!(
        have == text,
        "{path} is stale: run `make manifest` (PFLOW_COSMWASM_REGEN=1) and commit it"
    );
}

#[test]
fn every_vector() {
    let digest = format!("{:x}", Sha256::digest(VECTORS.as_bytes()));
    assert_eq!(
        digest, VECTORS_SHA256,
        "testdata/conformance.json is not the pinned v6"
    );
    let doc = vectors();
    let suite = runner::suite(&doc);
    let skip = skip();
    let code = contracts();

    let mut runs: Vec<Run> = Vec::new();
    let mut refused: BTreeMap<String, String> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut routes: BTreeMap<String, Route> = BTreeMap::new();
    for v in doc["firings"].as_array().expect("firings") {
        let net = v["net"].as_str().expect("net").to_string();
        let r = routes
            .entry(net.clone())
            .or_insert_with(|| route(&doc, &net))
            .clone();
        let (dir, schema) = match r {
            Route::Standard { dir, schema } | Route::Example { dir, schema } => (dir, schema),
            Route::Refused(e) => {
                refused.insert(net, e);
                continue;
            }
            Route::Missing => {
                failures.push(format!(
                    "{net}: the generator compiles it, and no committed contract is it"
                ));
                continue;
            }
        };
        let c = *code
            .get(dir.as_str())
            .unwrap_or_else(|| panic!("generated/{dir}: not in this test's contract list"));
        let ir = ir::build(&schema).expect("a committed contract's schema builds");
        let run = runner::run(&ir, &schema, &doc, v, &|d: &Deploy| MultiTest::new(c(), d));
        println!(
            "{:<58} {:<34} expect {:<22} contract {:<40} {}",
            run.name,
            format!("{}#{}", run.net, run.transition),
            run.expect,
            run.contract,
            run.class.result()
        );
        if let Class::Disagree(d) = &run.class {
            failures.push(format!("{} ({}): {d}", run.name, run.net));
        }
        runs.push(run);
    }

    // The skip list is exactly what happened.
    let listed_nets = skip["nets"].as_object().cloned().unwrap_or_default();
    for (net, e) in &refused {
        match listed_nets.get(net) {
            Some(x) if x["error"].as_str() == Some(e.as_str()) => {}
            Some(x) => failures.push(format!(
                "{net}: refused with {e:?}, skip.json says {:?}",
                x["error"]
            )),
            None => failures.push(format!(
                "{net}: refused ({e}), and skip.json does not list it"
            )),
        }
    }
    for net in listed_nets.keys() {
        if !refused.contains_key(net) {
            failures.push(format!(
                "{net}: skip.json lists it as refused, and it compiles: drop the entry"
            ));
        }
    }
    let listed: BTreeMap<String, Value> = skip["vectors"]
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    // The classes skip.json says this backend cannot express are the
    // runner's.
    let classes: std::collections::BTreeSet<String> = skip["not_a_call_classes"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let ours: std::collections::BTreeSet<String> = runner::NOT_A_CALL
        .iter()
        .map(|(c, _)| c.to_string())
        .collect();
    if classes != ours {
        failures.push(format!(
            "skip.json's not_a_call_classes {classes:?}, the runner's {ours:?}"
        ));
    }
    for r in &runs {
        let kind = match &r.class {
            Class::KnownDisagreement(_) => Some("known_disagreement"),
            Class::NotACall(_) => Some("not_a_call"),
            _ => None,
        };
        match (kind, listed.get(&r.name)) {
            (None, None) => {}
            (Some("not_a_call"), Some(x)) if x["kind"] == "not_a_call" => {
                let Class::NotACall(c) = &r.class else {
                    unreachable!()
                };
                if x["class"].as_str() != Some(c.as_str()) {
                    failures.push(format!(
                        "{}: not a call as {c}, skip.json says {}",
                        r.name, x["class"]
                    ));
                }
            }
            (Some(k), Some(x)) if x["kind"] == k => {}
            (Some(k), Some(x)) => {
                failures.push(format!("{}: {k}, skip.json says {}", r.name, x["kind"]))
            }
            (Some(k), None) => failures.push(format!(
                "{}: {k} ({:?}), and skip.json does not list it",
                r.name, r.class
            )),
            (None, Some(_)) if matches!(r.class, Class::Agree) => {
                failures.push(format!("{}: agrees now: drop its skip.json entry", r.name))
            }
            (None, Some(_)) => {}
        }
    }
    for name in listed.keys() {
        if !runs.iter().any(|r| &r.name == name) {
            failures.push(format!("{name}: in skip.json, and no such vector ran"));
        }
    }

    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &runs {
        *tally.entry(r.class.result()).or_default() += 1;
    }
    println!(
        "{} vectors: {} run {tally:?}, {} on refused nets",
        doc["firings"].as_array().unwrap().len(),
        runs.len(),
        doc["firings"].as_array().unwrap().len() - runs.len()
    );
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );

    // The manifest and the README's table, from these verdicts.
    let text = manifest_text(&runs, &suite);
    hold(MANIFEST, &text);
    let m: Value = serde_json::from_str(&text).unwrap();
    let readme = std::fs::read_to_string(root().join("README.md")).unwrap();
    let new = with_parity_table(&readme, &parity_table(&m))
        .expect("README.md has the parity table markers");
    let new = with_denominator_table(&new, &denominator_table(&m))
        .expect("README.md has the denominator table markers");
    hold("README.md", &new);
}

/// Conformance v6: every trace of every routed net, on one deployment each,
/// the state carried from step to step (`vectors::run_trace`): the
/// contract's own marking must be the net's after every step, a refused
/// step is refused as the net says and changes nothing, and every invariant
/// of the net holds over the contract's marking.
#[test]
fn every_trace() {
    let doc = vectors();
    let code = contracts();
    let mut routes: BTreeMap<String, Route> = BTreeMap::new();
    let (mut traces, mut steps, mut valid, mut refused, mut skipped) = (0, 0, 0, 0, 0);
    let mut failures = Vec::new();
    for t in doc["traces"].as_array().expect("traces") {
        let net = t["net"].as_str().expect("net").to_string();
        let r = routes
            .entry(net.clone())
            .or_insert_with(|| route(&doc, &net))
            .clone();
        let (dir, schema) = match r {
            Route::Standard { dir, schema } | Route::Example { dir, schema } => (dir, schema),
            Route::Refused(_) => continue,
            Route::Missing => {
                failures.push(format!("{net}: no committed contract"));
                continue;
            }
        };
        let c = *code
            .get(dir.as_str())
            .unwrap_or_else(|| panic!("generated/{dir}: not in this test's contract list"));
        let ir = ir::build(&schema).expect("a committed contract's schema builds");
        let run = runner::run_trace(&ir, &schema, &doc, t, &|d: &Deploy| MultiTest::new(c(), d));
        traces += 1;
        steps += run.steps;
        valid += run.valid;
        refused += run.refused;
        skipped += run.skipped;
        failures.extend(run.failures);
    }
    println!(
        "{traces} traces, {steps} steps: {valid} valid, {refused} refused as the net says, {skipped} not a call"
    );
    assert!(traces > 100, "too few traces: {traces}");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
