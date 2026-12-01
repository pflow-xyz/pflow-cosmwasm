//! Seeded walks: each step proposes a transaction with
//! `pflow_tokenmodel::standards::walk`'s client (the one pflow-cel's
//! conformance generator uses), fires it on `pflow_tokenmodel::Runtime`
//! (pflow's one firing rule) and executes it on the contract, and requires:
//!
//! - both fire, or both refuse with the same violation kind at the same
//!   place, binding or transition;
//! - the same marking after every step (the `Marking {}` query against the
//!   Runtime's);
//! - on a firing, the transition's event, its `seq` and its attributes.
//!
//! Declared bindings are fired on the reference at the value the contract
//! computes ([`crate::bridge::prepare`] in [`Mode::Parity`]): the walk's
//! client draws them, the harness turns the draw into the block time, a
//! valid or forged signature or proof, and a receiver that accepts or
//! refuses. [`Report::assert_covered`] requires every transition to fire.

use std::collections::BTreeMap;

use pflow_cosmwasm::ir::{self, EventSrc, Ir, Operand};
use pflow_cosmwasm::types::Scalar;
use pflow_cosmwasm::Schema;
use pflow_tokenmodel::standards::walk::{self, Rng};
use pflow_tokenmodel::Runtime;
use serde_json::{json, Value};

use crate::addr::Addrs;
use crate::bridge::{self, marking_of, prepare, Mode, Tx};
use crate::chain::{Chain, Deploy, Event};
use crate::verdict::{agrees, refusal};

/// Seeds every check runs; each a fresh contract and Runtime.
pub const SEEDS: [u64; 3] = [1, 2, 3];
/// Block times a step draws when its transition names no `now`.
pub const TIMES: [u64; 5] = [1, 5, 50, 1_000, 100_000];

#[derive(Debug, Default, Clone)]
pub struct Tally {
    pub fired: usize,
    /// Refusals per violation kind (and guard clause).
    pub refused: BTreeMap<String, usize>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub name: String,
    pub steps: usize,
    pub per_action: BTreeMap<String, Tally>,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut s = format!("{}: {} steps\n", self.name, self.steps);
        for (a, t) in &self.per_action {
            s.push_str(&format!("  {a:<28} fired {:>4}  refused {:?}\n", t.fired, t.refused));
        }
        s
    }

    /// Every transition fired (in a focused walk, its own).
    pub fn assert_covered(&self) {
        eprintln!("{}", self.summary());
        let dead: Vec<&String> = self
            .per_action
            .iter()
            .filter(|(_, t)| t.fired == 0)
            .map(|(a, _)| a)
            .collect();
        assert!(
            dead.is_empty(),
            "{}: never fired: {dead:?}\n{}",
            self.name,
            self.summary()
        );
    }
}

/// The schema a walk deploys: genesis parameters substituted with
/// [`walk::genesis_args`].
pub fn deployed(schema: &Schema) -> Schema {
    if schema.genesis.is_empty() {
        schema.clone()
    } else {
        schema
            .instantiate(&walk::genesis_args())
            .expect("the walk's genesis arguments")
    }
}

/// The receiver contract's account in a walk: the walk's account C, when
/// the net has callbacks.
pub fn walk_receiver(ir: &Ir, addrs: &mut Addrs) -> Option<String> {
    let calls = ir.actions.iter().any(|a| a.callback().is_some());
    calls.then(|| addrs.to_chain(walk::C))
}

fn attr_text(v: &Value, t: Option<Scalar>, addrs: &mut Addrs) -> String {
    match (t, v) {
        (Some(Scalar::Uints), Value::Array(a)) => a
            .iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(","),
        (Some(Scalar::Addr), Value::String(s)) => {
            if crate::addr::is_hex_addr(s) {
                addrs.to_chain(s)
            } else {
                s.clone()
            }
        }
        (_, Value::String(s)) => s.clone(),
        (_, v) => v.to_string(),
    }
}

/// Checks the transition's event against the firing.
fn check_event(
    ir: &Ir,
    action: &str,
    tx: &Tx,
    seq: u64,
    events: &[Event],
    addrs: &mut Addrs,
) -> Result<(), String> {
    let a = ir.action(action).expect("action");
    let ty = format!("wasm-{}", a.event);
    let Some((_, attrs)) = events.iter().find(|(t, _)| *t == ty) else {
        return Err(format!("no {ty} event in {events:?}"));
    };
    let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    if get("seq") != Some(seq.to_string()) {
        return Err(format!("{ty}: seq {:?}, want {seq}", get("seq")));
    }
    let want: Vec<(String, String)> = match &a.event_attrs {
        Some(list) => list
            .iter()
            .filter_map(|(name, src)| {
                let v = match src {
                    EventSrc::Op(Operand::Caller) => tx.sender.clone(),
                    EventSrc::Op(Operand::Zero) => String::new(),
                    EventSrc::Op(Operand::Param(p)) => {
                        let t = a.params.iter().find(|x| &x.name == p).map(|x| x.ty);
                        attr_text(tx.bindings.get(p)?, t, addrs)
                    }
                    _ => return None,
                };
                Some((name.clone(), v))
            })
            .collect(),
        None => {
            let mut w = vec![("caller".to_string(), tx.sender.clone())];
            for p in &a.params {
                if let Some(v) = tx.bindings.get(&p.name) {
                    w.push((p.name.clone(), attr_text(v, Some(p.ty), addrs)));
                }
            }
            w
        }
    };
    for (k, v) in want {
        if get(&k).as_deref() != Some(v.as_str()) {
            return Err(format!("{ty}: {k} = {:?}, want {v:?}", get(&k)));
        }
    }
    Ok(())
}

/// One walk: `seed`, `steps` steps, every step on `focus` half the time.
#[allow(clippy::too_many_arguments)]
fn walk_once<C: Chain>(
    name: &str,
    schema: &Schema,
    ir: &Ir,
    make: &dyn Fn(&Deploy) -> C,
    seed: u64,
    steps: usize,
    focus: Option<&str>,
    report: &mut Report,
) {
    let mut addrs = Addrs::new();
    let mut rt = Runtime::new(deployed(schema));
    let receiver = walk_receiver(ir, &mut addrs);
    let init = bridge::instantiate_msg(ir, &walk::genesis_args(), &mut addrs);
    let mut chain = make(&Deploy {
        init,
        receiver: receiver.clone(),
    });
    let info = chain.info();
    let marking = |chain: &mut C, addrs: &Addrs| -> pflow_tokenmodel::firing::Marking {
        let q = chain.query(&json!({ "marking": {} }));
        marking_of(ir, schema, &q, addrs).unwrap_or_else(|e| panic!("{name}: marking: {e}"))
    };
    assert_eq!(
        marking(&mut chain, &addrs),
        rt.marking_json(),
        "{name}: the deployed contract's marking is not the initial marking"
    );
    let actions: Vec<String> = ir.actions.iter().map(|a| a.id.clone()).collect();
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut seq = 0u64;
    for step in 0..steps {
        let mut t = rng.pick(&actions).clone();
        if t.starts_with("renounce") && !rng.chance(10) {
            t = rng.pick(&actions).clone();
        }
        if let Some(f) = focus {
            if rng.chance(50) {
                t = f.to_string();
            }
        }
        let b = walk::propose_bindings(&mut rng, &rt, &t);
        let time = *rng.pick(&TIMES);
        let before = rt.marking_json();
        let tx = prepare(
            ir,
            &rt.schema,
            &before,
            &t,
            &b,
            time,
            &info,
            &mut addrs,
            Mode::Parity,
        );
        let want = rt.fire(&t, &tx.bindings);
        let got = chain.execute(&tx.sender, &tx.msg, tx.time, tx.receiver_accepts);
        let ctx = || {
            format!(
                "{name} seed {seed} step {step} ({}): {t} {}\n  message from {}: {}\n  before: {}",
                focus.unwrap_or("all"),
                serde_json::to_string(&tx.bindings).unwrap(),
                tx.sender,
                tx.msg,
                bridge::describe(&before)
            )
        };
        let tally = report.per_action.entry(t.clone()).or_default();
        match (&want, &got) {
            (Ok(()), Ok(events)) => {
                seq += 1;
                tally.fired += 1;
                if let Err(e) = check_event(ir, &t, &tx, seq, events, &mut addrs) {
                    panic!("{}\n  event: {e}", ctx());
                }
            }
            (Err(v), Err(text)) => {
                let r = refusal(text);
                if !agrees(&r, v.kind.as_str(), &v.at) {
                    panic!(
                        "{}\n  pflow refuses: {v}\n  contract refuses: {} at {:?}: {}",
                        ctx(),
                        r.kind,
                        r.at,
                        text.lines().last().unwrap_or_default()
                    );
                }
                let key = match r.clause {
                    Some(c) => format!("{}#{c}", r.kind),
                    None => r.kind.clone(),
                };
                *tally.refused.entry(key).or_default() += 1;
            }
            (Ok(()), Err(text)) => panic!(
                "{}\n  pflow fires; the contract refuses: {}",
                ctx(),
                text.lines().last().unwrap_or_default()
            ),
            (Err(v), Ok(_)) => panic!("{}\n  pflow refuses ({v}); the contract fires", ctx()),
        }
        let m = marking(&mut chain, &addrs);
        let r = rt.marking_json();
        if m != r {
            let diff: Vec<String> = r
                .keys()
                .chain(m.keys())
                .filter(|k| r.get(*k) != m.get(*k))
                .map(|k| format!("{k}: pflow {:?}, contract {:?}", r.get(k), m.get(k)))
                .collect();
            panic!("{}\n  markings differ: {}", ctx(), diff.join("; "));
        }
        report.steps += 1;
    }
}

/// Walks `schema` (JSON) on contracts `make` deploys: three seeded walks
/// over every transition, or, with `focus`, walks where half the steps fire
/// `focus`. The report counts only the focused transition then.
pub fn check_with<C: Chain>(
    schema_json: &str,
    make: &dyn Fn(&Deploy) -> C,
    focus: Option<&str>,
) -> Report {
    let schema: Schema = serde_json::from_str(schema_json).expect("schema JSON");
    let ir = ir::build(&schema).expect("the schema builds");
    let name = match focus {
        Some(f) => format!("{} ({f})", schema.name),
        None => schema.name.clone(),
    };
    let steps = match focus {
        None => (25 * ir.actions.len()).max(250),
        Some(_) => 120,
    };
    let mut report = Report {
        name: name.clone(),
        ..Default::default()
    };
    for seed in SEEDS {
        walk_once(&name, &schema, &ir, make, seed, steps, focus, &mut report);
    }
    if let Some(f) = focus {
        report.per_action.retain(|a, _| a == f);
        report.per_action.entry(f.to_string()).or_default();
    } else {
        for a in &ir.actions {
            report.per_action.entry(a.id.clone()).or_default();
        }
    }
    report
}

/// [`check_with`] in cw-multi-test.
pub fn check(
    schema_json: &str,
    code: fn() -> Box<dyn cw_multi_test::Contract<cosmwasm_std::Empty>>,
    focus: Option<&str>,
) -> Report {
    check_with(
        schema_json,
        &|d: &Deploy| crate::chain::MultiTest::new(code(), d),
        focus,
    )
}
