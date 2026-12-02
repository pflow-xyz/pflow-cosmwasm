//! pflow-cel's conformance vectors (v5) against a deployed contract, in
//! cw-multi-test (`conformance/`) or cosmwasm-vm (`wasm-parity/`).
//!
//! A vector names a net, a transition, its bindings, `marking_in` and a
//! proposed `marking_out`, and says whether the firing is valid, else the
//! violation (`kind`, `at`) and, from v3, the custom error the standard
//! mandates (`error`, OpenZeppelin's). For one vector:
//!
//! 1. the contract is deployed with the walks' genesis arguments
//!    (`standards::walk::genesis_args`), its genesis marking cleared from
//!    storage and `marking_in` written in its place, then read back
//!    through the `Marking {}` query;
//! 2. the transition is executed as the message a client sends
//!    ([`bridge::prepare`] in [`Mode::Vector`]): the bindings as its
//!    fields, `caller` as the sender, the block time at the vector's `now`,
//!    a permit signed by the vector's `signer`, a receiver contract at the
//!    callback's account answering as the vector says;
//! 3. the contract's verdict (it fired, and the marking it then reports;
//!    or it refused, and why) must be the vector's: the same validity, the
//!    same violation kind at the same place, binding or transition, and
//!    the same custom error; a valid firing's event too.
//!
//! Some vectors check the validator rather than a contract. Version 4
//! marks each such vector with `not_a_call`, the classes of the file's
//! shared vocabulary that apply to it; this backend cannot send the
//! classes in [`NOT_A_CALL`], and a vector carrying one is
//! [`Class::NotACall`] with that class, without running. A vector it finds
//! it cannot send that carries none of them is a failure: the vocabulary
//! and this backend disagree.
//!
//! The contract computes some bindings itself. One whose value is not the
//! one the contract computes from `marking_in` is run with the computed
//! value: if that changes pflow's own verdict the vector is a
//! [`Class::KnownDisagreement`], held to pflow's verdict under the
//! computed value instead.

use pflow_cosmwasm::ir::{Ir, Source};
use pflow_tokenmodel::firing::{self, Bindings, Marking, Native, Net, Violation};
use pflow_tokenmodel::Schema;
use serde_json::{json, Value};

use crate::addr::Addrs;
use crate::bridge::{self, prepare, ChainInfo, Mode, Note, DEFAULT_TIME};
use crate::chain::{contract_addr, Chain, Deploy};
use crate::parity::deployed;
use crate::verdict::{agrees, refusal, unsendable};

/// The latest block time a CosmWasm `Timestamp` (nanoseconds in a u64)
/// holds, in seconds.
pub const MAX_TIME: u64 = u64::MAX / 1_000_000_000;

/// The `not_a_call` classes (conformance v5, `not_a_call_classes`) no
/// CosmWasm message can express, each with why. `field_omitted` is not one:
/// a struct field a message leaves out is its zero (`#[serde(default)]`),
/// as the vector means.
pub const NOT_A_CALL: &[(&str, &str)] = &[
    ("missing_binding", "a message carries every field of its variant, and the contract computes its declared bindings itself (a receiver's answer, a view, the block time, a permit's signer)"),
    ("zero_caller", "the sender of a CosmWasm message is the address of a key that signed it; no key has the empty address"),
    ("malformed_marking", "no contract storage holds the marking (an unknown place, a negative count, a non-canonical key, a value of the wrong type)"),
    ("timestamp_range", "a block time is a Timestamp, u64 nanoseconds: at most 18446744073 seconds"),
    ("negative_uint", "a Uint256 field does not parse a negative integer"),
];

/// The first class of `v`'s `not_a_call` this backend cannot express.
pub fn not_a_call(v: &Value) -> Option<String> {
    v["not_a_call"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|c| NOT_A_CALL.iter().any(|(k, _)| k == c))
        .map(str::to_string)
}

/// The suite label the manifest gives these vectors.
pub fn suite(doc: &Value) -> String {
    format!(
        "pflow-cel/conformance.json@{}",
        doc["version"].as_u64().expect("a version")
    )
}

/// How a vector stands against the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Class {
    /// The contract's verdict is the vector's.
    Agree,
    /// The contract computes a binding the vector gives otherwise, and
    /// that changes pflow's verdict; the contract agrees with pflow under
    /// the computed value.
    KnownDisagreement(String),
    /// No message can say what the vector says: the `not_a_call` class.
    NotACall(String),
    /// The contract's verdict is not the vector's (a failure).
    Disagree(String),
}

impl Class {
    /// The manifest's `result`.
    pub fn result(&self) -> &'static str {
        match self {
            Class::Agree => "agree",
            Class::KnownDisagreement(_) => "known_disagreement",
            Class::NotACall(_) => "not_a_contract_call",
            Class::Disagree(_) => "fail",
        }
    }
}

/// One vector's run.
#[derive(Debug, Clone)]
pub struct Run {
    pub name: String,
    pub net: String,
    pub transition: String,
    /// `valid` or the violation kind.
    pub expect: String,
    /// The contract's verdict: `valid`, or the refusal's kind (and custom
    /// error), or `not run`.
    pub contract: String,
    pub class: Class,
}

/// What pflow says of a firing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Want {
    valid: bool,
    kind: String,
    at: String,
    error: String,
}

impl Want {
    fn of_vector(v: &Value) -> Want {
        let e = &v["expect"];
        let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
        Want {
            valid: e["valid"].as_bool().unwrap_or(false),
            kind: s("violation"),
            at: s("at"),
            error: s("error"),
        }
    }

    fn of_firing(r: &Result<Marking, Violation>, marking_out: &Marking) -> Want {
        match r {
            Ok(m) if m == marking_out => Want {
                valid: true,
                kind: String::new(),
                at: String::new(),
                error: String::new(),
            },
            Ok(m) => {
                let at = m
                    .keys()
                    .chain(marking_out.keys())
                    .find(|k| m.get(*k) != marking_out.get(*k))
                    .cloned()
                    .unwrap_or_default();
                Want {
                    valid: false,
                    kind: "marking_mismatch".into(),
                    at,
                    error: String::new(),
                }
            }
            Err(v) => Want {
                valid: false,
                kind: v.kind.to_string(),
                at: v.at.clone(),
                error: v.error.clone(),
            },
        }
    }
}

/// The net a vector names, as the vectors file gives it.
pub fn net_of(doc: &Value, net: &str) -> Net {
    serde_json::from_value(doc["nets"][net].clone()).unwrap_or_else(|e| panic!("{net}: net: {e}"))
}

fn obj(v: &Value) -> Marking {
    v.as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

/// The block time at which the contract's ERC-5725 view gives the
/// vector's value, for an action with no clock of its own.
fn vesting_time(ir: &Ir, action: &str, m: &Marking, b: &Bindings) -> u64 {
    let Some(a) = ir.action(action) else {
        return DEFAULT_TIME;
    };
    if a.bindings.iter().any(|d| matches!(d.source, Source::Clock)) {
        return DEFAULT_TIME;
    }
    for d in &a.bindings {
        let Source::Vested { schedules, token } = &d.source else {
            continue;
        };
        let Some(want) = b.get(&d.name).and_then(Value::as_i64) else {
            continue;
        };
        let k = match b.get(token) {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => continue,
        };
        let end = m
            .get(schedules)
            .and_then(|s| s.get(&k))
            .and_then(|s| s.get("end"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut times = vec![DEFAULT_TIME];
        times.extend(0..=end.min(100_000) + 1);
        for t in times {
            if bridge::vested(m, schedules, &k, t as i64) == Some(want) {
                return t;
            }
        }
    }
    DEFAULT_TIME
}

/// Runs vector `v` (of `doc`) on the contract `make` deploys; `standard`
/// is the schema the contract was generated from (genesis parameters
/// unsubstituted).
pub fn run<C: Chain>(
    ir: &Ir,
    standard: &Schema,
    doc: &Value,
    v: &Value,
    make: &dyn Fn(&Deploy) -> C,
) -> Run {
    let name = v["name"].as_str().expect("name").to_string();
    let net_id = v["net"].as_str().expect("net").to_string();
    let transition = v["transition"].as_str().expect("transition").to_string();
    let net = net_of(doc, &net_id);
    let s = &net.schema;
    let want = Want::of_vector(v);
    let expect = if want.valid {
        "valid".to_string()
    } else {
        want.kind.clone()
    };
    let mut out = Run {
        name: name.clone(),
        net: net_id,
        transition: transition.clone(),
        expect,
        contract: "not run".into(),
        class: Class::Agree,
    };
    if let Some(c) = not_a_call(v) {
        out.class = Class::NotACall(c);
        return out;
    }
    // Past here every vector is a call: one this backend finds it cannot
    // send is a failure (`no_call`).
    let no_call = |why: String| {
        Class::Disagree(format!(
            "no message can say this ({why}), and the vector carries no not_a_call class for it"
        ))
    };
    if want.kind == "malformed_marking" {
        out.class = no_call("a malformed marking".into());
        return out;
    }
    let bindings: Bindings = obj(&v["bindings"]);
    if let Some(a) = ir.action(&transition) {
        if let Some(p) = a
            .params
            .iter()
            .find(|p| !bindings.contains_key(&p.name) && !a.default_true.contains(&p.name))
        {
            out.class = no_call(format!(
                "the vector leaves out `{}`, a field of every {} message",
                p.name, transition
            ));
            return out;
        }
    }
    let m_in = firing::canonical(s, &obj(&v["marking_in"]));
    let m_out = firing::canonical(s, &obj(&v["marking_out"]));
    let mut addrs = Addrs::new();
    let time = vesting_time(ir, &transition, &m_in, &bindings);

    // What the contract computes: the vector's declared bindings at the
    // values the transaction makes it compute.
    let probe = ChainInfo {
        chain_id: String::new(),
        contract: contract_addr(),
        receiver: None,
    };
    let tx0 = prepare(
        ir,
        s,
        &m_in,
        &transition,
        &bindings,
        time,
        &probe,
        &mut addrs,
        Mode::Vector,
    );
    if let Some(Note::Withheld { binding }) = tx0
        .notes
        .iter()
        .find(|n| matches!(n, Note::Withheld { .. }))
    {
        out.class = no_call(format!(
            "the vector leaves out `{binding}`, which the contract computes itself"
        ));
        return out;
    }

    let init = bridge::instantiate_msg(
        ir,
        &pflow_tokenmodel::standards::walk::genesis_args(),
        &mut addrs,
    );
    let mut chain = make(&Deploy::new(init, tx0.wants_receiver_at.clone()));
    let info = chain.info();
    let tx = prepare(
        ir,
        s,
        &m_in,
        &transition,
        &bindings,
        time,
        &info,
        &mut addrs,
        Mode::Vector,
    );

    // Load marking_in in place of the genesis marking.
    let genesis = pflow_tokenmodel::Runtime::new(deployed(standard)).marking_json();
    let old = bridge::storage_of(ir, &genesis, &mut addrs).expect("the genesis marking stores");
    chain.remove_storage(&old.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>());
    match bridge::storage_of(ir, &m_in, &mut addrs) {
        Ok(kv) => chain.write_storage(&kv),
        Err(e) => {
            out.class = no_call(format!("marking_in cannot be stored: {e}"));
            return out;
        }
    }
    let marking = |chain: &mut C, addrs: &Addrs| -> Marking {
        let q = chain.query(&json!({ "marking": {} }));
        bridge::marking_of(ir, s, &q, addrs).expect("the marking reads back")
    };
    let loaded = marking(&mut chain, &addrs);
    assert_eq!(loaded, m_in, "{name}: marking_in did not load");

    // pflow's verdict under what the contract computes, when that differs.
    let differs: Vec<String> = tx
        .notes
        .iter()
        .filter_map(|n| match n {
            Note::Differs {
                binding,
                value,
                chain,
            } => Some(format!(
                "`{binding}`: the vector's {value}, the contract's {chain}"
            )),
            Note::Withheld { .. } => None,
        })
        .collect();
    let mut target = want.clone();
    let mut disagreement = None;
    if !differs.is_empty() {
        let mut b2 = bindings.clone();
        for n in &tx.notes {
            if let Note::Differs { binding, chain, .. } = n {
                b2.insert(binding.clone(), chain.clone());
            }
        }
        let r = firing::propose_firing(&net, &m_in, &transition, &b2, &Native);
        let under = Want::of_firing(&r, &m_out);
        if under != want {
            disagreement = Some(format!(
                "the contract computes {}; pflow then says {}",
                differs.join(", "),
                if under.valid {
                    "valid".to_string()
                } else {
                    format!("{} at {} {}", under.kind, under.at, under.error)
                }
            ));
            target = under;
        }
    }

    if tx.time > MAX_TIME {
        out.class = no_call(format!(
            "block time {} is past what a chain's timestamp holds",
            tx.time
        ));
        return out;
    }
    let got = chain.execute(&tx.sender, &tx.msg, tx.time, tx.receiver_accepts);
    let (contract, verdict) = match &got {
        Ok(_) => {
            let after = marking(&mut chain, &addrs);
            let verdict = if target.valid {
                if after == m_out {
                    Ok(())
                } else {
                    Err(format!(
                        "fired, but the marking is {} not {}",
                        bridge::describe(&after),
                        bridge::describe(&m_out)
                    ))
                }
            } else if target.kind == "marking_mismatch" {
                if after != m_out && after.get(&target.at) != m_out.get(&target.at) {
                    Ok(())
                } else {
                    Err(format!(
                        "the output agrees with the tampered marking_out at {}",
                        target.at
                    ))
                }
            } else {
                Err(format!(
                    "fired; pflow refuses ({} at {})",
                    target.kind, target.at
                ))
            };
            ("valid".to_string(), verdict)
        }
        Err(text) if unsendable(&tx.msg, text) => {
            out.contract = "not a call".into();
            out.class = if target.valid {
                Class::Disagree(format!("a negative uint256 field, but pflow fires: {text}"))
            } else {
                no_call("a negative integer where the message has a uint256".into())
            };
            return out;
        }
        Err(text) => {
            let mut r = refusal(text);
            // A message without a permit's signature or a proof is
            // missing what its binding is computed from.
            if r.kind == "missing_binding" {
                if let Some(a) = ir.action(&transition) {
                    for b in &a.bindings {
                        let fields: &[&str] = match b.source {
                            Source::Permit { .. } => &["pubkey", "signature"],
                            Source::Verifier { .. } => &["proof"],
                            _ => &[],
                        };
                        if fields.contains(&r.at.as_str()) {
                            r.at = b.name.clone();
                        }
                    }
                }
            }
            let label = match &r.oz {
                Some(e) => format!("{} {e}", r.kind),
                None => r.kind.clone(),
            };
            let verdict = if target.valid || target.kind == "marking_mismatch" {
                Err(format!(
                    "refused: {}",
                    text.lines().last().unwrap_or_default()
                ))
            } else if !agrees(&r, &target.kind, &target.at) {
                Err(format!(
                    "refused with {} at {:?}, pflow {} at {}: {}",
                    r.kind,
                    r.at,
                    target.kind,
                    target.at,
                    text.lines().last().unwrap_or_default()
                ))
            } else if r.oz.clone().unwrap_or_default() != target.error {
                Err(format!(
                    "refused with error {:?}, pflow names {:?}",
                    r.oz, target.error
                ))
            } else {
                Ok(())
            };
            (label, verdict)
        }
    };
    out.contract = contract;
    out.class = match (verdict, disagreement) {
        (Ok(()), None) => Class::Agree,
        (Ok(()), Some(d)) => Class::KnownDisagreement(d),
        (Err(e), _) => Class::Disagree(e),
    };
    out
}

/// One trace's run: conformance v6 (`traces`, `invariants`).
#[derive(Debug, Clone, Default)]
pub struct TraceRun {
    pub name: String,
    pub net: String,
    pub steps: usize,
    pub valid: usize,
    pub refused: usize,
    /// Refused steps this backend cannot send (`not_a_call`).
    pub skipped: usize,
    pub failures: Vec<String>,
}

/// Replays trace `t` of `doc` on one deployment, the state carried from
/// step to step. After every step the contract's own `Marking {}` must be
/// the net's (the step's marking after a valid one, the marking as it was
/// after a refused one), a refused step must be refused the way the net
/// says (kind, place, custom error), and every invariant of the net must
/// hold over the contract's marking.
pub fn run_trace<C: Chain>(
    ir: &Ir,
    standard: &Schema,
    doc: &Value,
    t: &Value,
    make: &dyn Fn(&Deploy) -> C,
) -> TraceRun {
    use pflow_tokenmodel::invariants::{self, Invariant, Term};
    let name = t["name"].as_str().expect("name").to_string();
    let net_id = t["net"].as_str().expect("net").to_string();
    let net = net_of(doc, &net_id);
    let s = &net.schema;
    let mut out = TraceRun {
        name: name.clone(),
        net: net_id.clone(),
        ..Default::default()
    };
    let invs: Vec<Invariant> = doc["invariants"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|i| i["net"].as_str() == Some(net_id.as_str()))
        .map(|i| Invariant {
            id: i["id"].as_str().unwrap_or_default().to_string(),
            terms: i["terms"]
                .as_array()
                .unwrap_or(&Vec::new())
                .iter()
                .map(|x| Term {
                    place: x["place"].as_str().unwrap_or_default().to_string(),
                    weight: x["weight"].as_i64().unwrap_or(0),
                    count: x["agg"] == "count",
                })
                .collect(),
            total: i["total"].as_i64().unwrap_or(0).into(),
        })
        .collect();
    let steps = t["steps"].as_array().expect("steps");
    let mut addrs = Addrs::new();
    let mut cur = firing::canonical(s, &obj(&t["initial"]));

    // The receiver contracts the steps' callbacks answer at.
    let mut receivers: Vec<String> = Vec::new();
    let probe = ChainInfo {
        chain_id: String::new(),
        contract: contract_addr(),
        receiver: None,
    };
    for st in steps {
        let tr = st["transition"].as_str().unwrap_or_default();
        let b = obj(&st["bindings"]);
        let tx = prepare(
            ir,
            s,
            &cur,
            tr,
            &b,
            DEFAULT_TIME,
            &probe,
            &mut addrs,
            Mode::Vector,
        );
        if let Some(r) = tx.wants_receiver_at {
            if !receivers.contains(&r) {
                receivers.push(r);
            }
        }
    }
    let init = bridge::instantiate_msg(
        ir,
        &pflow_tokenmodel::standards::walk::genesis_args(),
        &mut addrs,
    );
    let mut first = receivers.iter().cloned();
    let mut d = Deploy::new(init, first.next());
    d.more_receivers = first.collect();
    let mut chain = make(&d);
    let marking = |chain: &mut C, addrs: &Addrs| -> Result<Marking, String> {
        let q = chain.query(&json!({ "marking": {} }));
        bridge::marking_of(ir, s, &q, addrs)
    };
    let check = |chain: &mut C,
                 addrs: &Addrs,
                 want: &Marking,
                 what: &str,
                 out: &mut TraceRun|
     -> bool {
        match marking(chain, addrs) {
            Err(e) => {
                out.failures.push(format!(
                    "{name}: {what}: the marking does not read back: {e}"
                ));
                false
            }
            Ok(got) => {
                let mut ok = true;
                if &got != want {
                    let at = got
                        .keys()
                        .chain(want.keys())
                        .find(|k| got.get(*k) != want.get(*k))
                        .cloned()
                        .unwrap_or_default();
                    out.failures.push(format!(
                        "{name}: {what}: the contract's marking differs from the net's at {at}: contract {} net {}",
                        got.get(&at).map(Value::to_string).unwrap_or_default(),
                        want.get(&at).map(Value::to_string).unwrap_or_default()
                    ));
                    ok = false;
                }
                for inv in &invs {
                    if !invariants::holds(inv, &got) {
                        out.failures.push(format!(
                            "{name}: {what}: invariant {} is broken over the contract's own marking (= {})",
                            inv.display(),
                            invariants::eval(inv, &got)
                        ));
                        ok = false;
                    }
                }
                ok
            }
        }
    };
    if !check(&mut chain, &addrs, &cur, "genesis", &mut out) {
        return out;
    }
    let _ = standard;
    for (i, st) in steps.iter().enumerate() {
        out.steps += 1;
        let tr = st["transition"].as_str().unwrap_or_default().to_string();
        let want = Want::of_vector(st);
        let what = format!("step {i} {tr}");
        if let Some(c) = not_a_call(st) {
            if want.valid {
                out.failures.push(format!(
                    "{name}: {what}: a valid step carries not_a_call ({c})"
                ));
            } else {
                out.skipped += 1;
            }
            continue;
        }
        let b = obj(&st["bindings"]);
        let time = vesting_time(ir, &tr, &cur, &b);
        let info = chain.info();
        let tx = prepare(ir, s, &cur, &tr, &b, time, &info, &mut addrs, Mode::Vector);
        if tx.notes.iter().any(|n| matches!(n, Note::Withheld { .. })) {
            out.failures.push(format!(
                "{name}: {what}: a binding the contract computes itself is left out"
            ));
            break;
        }
        // The contract computes some bindings itself: under its values the
        // net must still say what the step says.
        let differs: Vec<&Note> = tx
            .notes
            .iter()
            .filter(|n| matches!(n, Note::Differs { .. }))
            .collect();
        if !differs.is_empty() {
            let mut b2 = b.clone();
            for n in &differs {
                if let Note::Differs { binding, chain, .. } = n {
                    b2.insert(binding.clone(), chain.clone());
                }
            }
            let r = firing::propose_firing(&net, &cur, &tr, &b2, &Native);
            let marking_out = if want.valid {
                obj(&st["marking"])
            } else {
                cur.clone()
            };
            let under = Want::of_firing(&r, &firing::canonical(s, &marking_out));
            if under != want {
                out.failures.push(format!(
                    "{name}: {what}: the contract computes a binding the step gives otherwise, and the net then says {:?} not {:?}",
                    under, want
                ));
                break;
            }
        }
        if tx.time > MAX_TIME {
            out.failures.push(format!(
                "{name}: {what}: block time {} is past a chain's timestamp",
                tx.time
            ));
            break;
        }
        let got = chain.execute(&tx.sender, &tx.msg, tx.time, tx.receiver_accepts);
        match got {
            Ok(_) if want.valid => {
                out.valid += 1;
                cur = firing::canonical(s, &obj(&st["marking"]));
                if !check(&mut chain, &addrs, &cur, &what, &mut out) {
                    break;
                }
            }
            Ok(_) => {
                out.failures.push(format!(
                    "{name}: {what}: the contract fired; the net refuses ({} at {})",
                    want.kind, want.at
                ));
                break;
            }
            Err(text) if unsendable(&tx.msg, &text) => {
                if want.valid {
                    out.failures.push(format!(
                        "{name}: {what}: a negative uint256 field, but the net fires"
                    ));
                    break;
                }
                out.skipped += 1;
            }
            Err(text) => {
                let mut r = refusal(&text);
                if r.kind == "missing_binding" {
                    if let Some(a) = ir.action(&tr) {
                        for bd in &a.bindings {
                            let fields: &[&str] = match bd.source {
                                Source::Permit { .. } => &["pubkey", "signature"],
                                Source::Verifier { .. } => &["proof"],
                                _ => &[],
                            };
                            if fields.contains(&r.at.as_str()) {
                                r.at = bd.name.clone();
                            }
                        }
                    }
                }
                let last = text.lines().last().unwrap_or_default().to_string();
                if want.valid {
                    out.failures.push(format!(
                        "{name}: {what}: the contract refused a valid step: {last}"
                    ));
                    break;
                }
                out.refused += 1;
                if !agrees(&r, &want.kind, &want.at) {
                    out.failures.push(format!(
                        "{name}: {what}: refused with {} at {:?}, the net says {} at {}: {last}",
                        r.kind, r.at, want.kind, want.at
                    ));
                    break;
                }
                if r.oz.clone().unwrap_or_default() != want.error {
                    out.failures.push(format!(
                        "{name}: {what}: refused with error {:?}, the net names {:?}",
                        r.oz, want.error
                    ));
                    break;
                }
                // A refusal leaves the state as it was.
                if !check(
                    &mut chain,
                    &addrs,
                    &cur,
                    &format!("{what} (refused)"),
                    &mut out,
                ) {
                    break;
                }
            }
        }
    }
    out
}

/// The traces of `doc` for net `net`, in file order.
pub fn traces_of<'a>(doc: &'a Value, net: &str) -> Vec<&'a Value> {
    doc["traces"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|t| t["net"].as_str() == Some(net))
                .collect()
        })
        .unwrap_or_default()
}
