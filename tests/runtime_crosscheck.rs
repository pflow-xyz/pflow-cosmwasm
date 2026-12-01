//! The reference against pflow-tokenmodel's own `Runtime`.
//!
//! The parity tests hold the generated contract to [`Reference`]. This holds
//! the reference to pflow-rs itself: every step the reference accepts is
//! replayed through `pflow_tokenmodel::Runtime::execute_with_bindings`, and
//! the states that Runtime gives a meaning to must come out equal.
//!
//! What Runtime covers, and so what is compared: numeric map states (`map[K]
//! uint256`, one or two keys) whose arcs all carry keys. Two documented gaps
//! in pflow-tokenmodel's Runtime (at the pinned rev) are routed around, not
//! papered over:
//!
//! - a keyless data arc (`mint -> totalSupply`) is a no-op in Runtime's
//!   `apply_data_arc`, so scalar data states are not compared;
//! - an empty key binding makes Runtime skip the update, so `address(0)` is
//!   bound as the key text `"address(0)"` on the Runtime side (it treats keys
//!   as opaque strings) and mapped back for the comparison.
//!
//! Address and bool states (`owners`, `operators`) have no meaning in
//! Runtime's add/subtract data arcs and are covered by the contract parity
//! tests only. Rejected steps are not replayed: Runtime has no underflow
//! check and no guard evaluator of its own.

use std::collections::BTreeMap;

use pflow_cosmwasm::ir::{self, Effect, Operand};
use pflow_cosmwasm::parity::{cosmwasm_addrs, Walk};
use pflow_cosmwasm::reference::{Reference, Val};
use pflow_cosmwasm::types::{Scalar, StateTy};
use pflow_tokenmodel::{Bindings, Runtime};
use serde_json::Value;

const ZERO: &str = "address(0)";

fn runtime_key(v: &Val) -> Value {
    match v {
        Val::Addr(a) if a.is_empty() => Value::String(ZERO.into()),
        Val::Addr(a) => Value::String(a.clone()),
        Val::Uint(n) => Value::String(n.to_string()),
        Val::Bool(b) => Value::Bool(*b),
    }
}

/// Returns the compared states, or None when Runtime gives none of the
/// schema's states a meaning.
fn crosscheck(file: &str, min_steps: usize) -> Option<Vec<String>> {
    let schema = pflow_cosmwasm::load_schema(std::path::Path::new(file)).unwrap();
    let privileged: Vec<String> = ir::DEFAULT_PRIVILEGED
        .iter()
        .map(|s| s.to_string())
        .collect();
    let ir = ir::build(&schema, &privileged).unwrap();

    // The states Runtime gives a meaning to.
    let compared: Vec<String> = ir
        .states
        .iter()
        .filter(|s| matches!(&s.ty, StateTy::Map { keys, value: Scalar::Uint } if keys.len() <= 2))
        .map(|s| s.id.clone())
        .collect();
    if compared.is_empty() {
        return None;
    }

    let users = cosmwasm_addrs();
    let mut accepted = 0;
    for seed in [11, 12, 13] {
        let mut pflow = Reference::new(schema.clone(), ir.clone(), &users[0]);
        let mut rt = Runtime::new(schema.clone());
        rt.check_constraints = false;
        let mut walk = Walk::new(seed, None);
        for _ in 0..400 {
            let st = walk.step(&ir, None, &users);
            if pflow.fire(&st.action, &st.caller, &st.args).is_err() {
                continue;
            }
            accepted += 1;
            let a = ir.action(&st.action).unwrap();
            // Runtime reads a key binding as a string and a value binding as
            // a number, so a uint256 key (ERC-1155's id) is bound as text.
            let key_params: Vec<&str> = a
                .effects
                .iter()
                .flat_map(|e| match e {
                    Effect::Sub { keys, .. }
                    | Effect::Add { keys, .. }
                    | Effect::Clear { keys, .. }
                    | Effect::Set { keys, .. } => keys.as_slice(),
                    _ => &[],
                })
                .filter_map(|k| match k {
                    Operand::Param(p) => Some(p.as_str()),
                    _ => None,
                })
                .collect();
            let mut b = Bindings::new();
            for (k, v) in &st.args {
                let j = match v {
                    Val::Uint(n) if key_params.contains(&k.as_str()) => {
                        Value::String(n.to_string())
                    }
                    Val::Uint(n) => Value::Number((*n as u64).into()),
                    // address(0) as its key text: Runtime skips an
                    // update whose key binding is "".
                    other => runtime_key(other),
                };
                b.insert(k.clone(), j);
            }
            b.insert("caller".into(), Value::String(st.caller.clone()));
            // Literal arc values (`:value 1`): Runtime looks the value up
            // as a binding name.
            for e in &a.effects {
                if let Effect::Sub {
                    value: Operand::Lit(n),
                    ..
                }
                | Effect::Add {
                    value: Operand::Lit(n),
                    ..
                } = e
                {
                    b.insert(n.to_string(), Value::Number((*n as u64).into()));
                }
            }
            rt.execute_with_bindings(&st.action, &b)
                .unwrap_or_else(|e| panic!("{file} seed {seed}: Runtime refused {st:?}: {e}"));

            let want = pflow.marking();
            for id in &compared {
                let mut got: BTreeMap<Vec<String>, String> = BTreeMap::new();
                if let Some(Value::Object(m)) = rt.data(id) {
                    for (k1, v) in m {
                        let k1 = if k1 == ZERO {
                            String::new()
                        } else {
                            k1.clone()
                        };
                        match v {
                            Value::Object(inner) => {
                                for (k2, v2) in inner {
                                    let k2 = if k2 == ZERO {
                                        String::new()
                                    } else {
                                        k2.clone()
                                    };
                                    let n = v2.as_i64().unwrap();
                                    assert!(n >= 0, "{file}: Runtime went negative at {id}");
                                    if n != 0 {
                                        got.insert(vec![k1.clone(), k2], n.to_string());
                                    }
                                }
                            }
                            v => {
                                let n = v.as_i64().unwrap();
                                if n != 0 {
                                    got.insert(vec![k1], n.to_string());
                                }
                            }
                        }
                    }
                }
                assert_eq!(
                    &got, &want[id],
                    "{file} seed {seed}: {id} differs after {st:?}"
                );
            }
        }
    }
    assert!(
        accepted >= min_steps,
        "{file}: only {accepted} accepted steps"
    );
    Some(compared)
}

/// Every example with a numeric map state; the token-standard ones must be
/// among them.
#[test]
fn examples_match_pflow_tokenmodel_runtime() {
    let mut files: Vec<_> = std::fs::read_dir("examples")
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let mut checked = Vec::new();
    for f in &files {
        let f = f.to_str().unwrap();
        if let Some(states) = crosscheck(f, 100) {
            eprintln!("{f}: matches pflow-tokenmodel Runtime on {states:?}");
            checked.push(f.to_string());
        } else {
            eprintln!("{f}: no state Runtime gives a meaning to");
        }
    }
    for want in [
        "bitwrap-erc20",
        "bitwrap-erc721",
        "bitwrap-erc1155",
        "go-pflow-erc20",
    ] {
        assert!(
            checked.iter().any(|c| c.contains(want)),
            "{want} was not cross-checked: {checked:?}"
        );
    }
}
