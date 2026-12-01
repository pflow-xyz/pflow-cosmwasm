//! Seeded walks: each step proposes a transaction with
//! `pflow_tokenmodel::standards::walk`'s client (the one pflow-cel's
//! conformance generator uses), fires it on `pflow_tokenmodel::Runtime`
//! (pflow's one firing rule) and executes it on the contract, and requires:
//!
//! - both fire, or both refuse with the same violation kind at the same
//!   place, binding or transition;
//! - the same marking after every step (the `Marking {}` query against the
//!   Runtime's);
//! - on a firing, the transition's event and its attributes, exactly
//!   (an attribute the standard does not name, such as a sequence number,
//!   is an error).
//!
//! Declared bindings are fired on the reference at the value the contract
//! computes ([`crate::bridge::prepare`] in [`Mode::Parity`]): the walk's
//! client draws them, the harness turns the draw into the block time, a
//! valid or forged signature or proof, and a receiver that accepts or
//! refuses. [`Report::assert_covered`] requires every transition to fire.

use std::collections::BTreeMap;

use pflow_cosmwasm::ir::{self, EmitIr, EventSrc, Ir, Operand, ViewValue};
use pflow_cosmwasm::types::Scalar;
use pflow_cosmwasm::Schema;
use pflow_tokenmodel::firing::eval::{eval_guard, eval_value};
use pflow_tokenmodel::firing::{Bindings, Marking};
use pflow_tokenmodel::standards::walk::{self, Rng};
use pflow_tokenmodel::Runtime;
use serde_json::{json, Value};

use crate::addr::Addrs;
use crate::bridge::{self, marking_of, prepare, Mode, Tx};
use crate::chain::{Chain, Deploy, Event};
use crate::verdict::{agrees, refusal, unsendable};

/// Seeds every check runs; each a fresh contract and Runtime.
pub const SEEDS: [u64; 3] = [1, 2, 3];
/// The most seeds a focused walk takes to fire its transition.
pub const MAX_SEEDS: u64 = 12;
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
            s.push_str(&format!(
                "  {a:<28} fired {:>4}  refused {:?}\n",
                t.fired, t.refused
            ));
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

/// A struct value as pflow writes it: every field, by its schema name, at
/// its type (`uint256` a number, an address `0x`), a missing one zero.
fn struct_value(ir: &Ir, i: usize, v: &Value, addrs: &Addrs) -> Value {
    let mut out = serde_json::Map::new();
    for (f, ft) in &ir.types[i].fields {
        let x = v.get(f).or_else(|| v.get(pflow_cosmwasm::snake(f)));
        let x = match (ft, x) {
            (Scalar::Uint, Some(Value::String(s))) => json!(s.parse::<i64>().unwrap_or(-1)),
            (Scalar::Uint, Some(x)) => x.clone(),
            (Scalar::Uint, None) => json!(0),
            (Scalar::Bool, Some(x)) => x.clone(),
            (Scalar::Bool, None) => json!(false),
            (Scalar::Addr, Some(Value::String(s))) => json!(if crate::addr::is_hex_addr(s) {
                s.to_ascii_lowercase()
            } else {
                addrs.to_hex(s)
            }),
            (Scalar::Addr, _) => json!(crate::addr::ZERO),
            (_, Some(x)) => x.clone(),
            (_, None) => Value::Null,
        };
        out.insert(f.clone(), x);
    }
    Value::Object(out)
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
#[allow(clippy::too_many_arguments)]
fn check_event(
    ir: &Ir,
    schema: &Schema,
    before: &Marking,
    action: &str,
    tx: &Tx,
    events: &[Event],
    addrs: &mut Addrs,
) -> Result<(), String> {
    let a = ir.action(action).expect("action");
    let ty = format!("wasm-{}", a.event);
    let Some((_, attrs)) = events.iter().find(|(t, _)| *t == ty) else {
        return Err(format!("no {ty} event in {events:?}"));
    };
    let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    // The attributes the event may carry: the standard's, and the one
    // wasmd adds to every contract event.
    let named: Vec<String> = match &a.event_attrs {
        Some(list) => list.iter().map(|(n, _)| n.clone()).collect(),
        None => std::iter::once("caller".to_string())
            .chain(a.params.iter().map(|p| p.name.clone()))
            .collect(),
    };
    if let Some((k, _)) = attrs
        .iter()
        .find(|(k, _)| k != "_contract_address" && !named.contains(k))
    {
        return Err(format!(
            "{ty}: attribute {k:?}, which the standard does not name"
        ));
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
        let got = get(&k);
        // A struct attribute is the contract's JSON: compared as values.
        let st = a
            .params
            .iter()
            .find(|p| p.name == k)
            .and_then(|p| match p.ty {
                Scalar::Struct(i) => Some(i),
                _ => None,
            });
        if let (Some(i), Some(g)) = (st, &got) {
            let gv: Value = serde_json::from_str(g).unwrap_or(Value::Null);
            let wv: Value = serde_json::from_str(&v).unwrap_or(Value::Null);
            if struct_value(ir, i, &gv, addrs) == struct_value(ir, i, &wv, addrs) {
                continue;
            }
        }
        if got.as_deref() != Some(v.as_str()) {
            return Err(format!("{ty}: {k} = {got:?}, want {v:?}"));
        }
    }
    let mut bindings = tx.bindings.clone();
    bindings
        .entry("caller".to_string())
        .or_insert_with(|| Value::String(addrs.to_hex(&tx.sender)));
    for e in &a.emits {
        check_emit(schema, before, &bindings, e, events, addrs)?;
    }
    Ok(())
}

/// An emission's attribute as the contract renders it.
fn rendered(v: &Value, addrs: &mut Addrs) -> String {
    match v {
        Value::String(s) if crate::addr::is_hex_addr(s) => addrs.to_chain(s),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// `e` was emitted, with its attributes, iff its condition holds over the
/// input marking and the bindings (pflow's evaluator decides both).
pub fn check_emit(
    schema: &Schema,
    m: &Marking,
    b: &Bindings,
    e: &EmitIr,
    events: &[Event],
    addrs: &mut Addrs,
) -> Result<(), String> {
    let ty = format!("wasm-{}", e.event);
    let found = events.iter().find(|(t, _)| *t == ty);
    let due = match &e.when {
        Some(w) => eval_guard(w, schema, m, b)?,
        None => true,
    };
    let Some((_, attrs)) = found else {
        return if due {
            Err(format!("no {ty} event in {events:?}"))
        } else {
            Ok(())
        };
    };
    if !due {
        return Err(format!("{ty} emitted, but its condition does not hold"));
    }
    let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    if let Some((k, _)) = attrs
        .iter()
        .find(|(k, _)| k != "_contract_address" && !e.attrs.iter().any(|(n, _, _)| n == k))
    {
        return Err(format!(
            "{ty}: attribute {k:?}, which the standard does not name"
        ));
    }
    for (name, x, _) in &e.attrs {
        let want = rendered(&eval_value(x, schema, m, b)?, addrs);
        if get(name).as_deref() != Some(want.as_str()) {
            return Err(format!("{ty}: {name} = {:?}, want {want:?}", get(name)));
        }
    }
    Ok(())
}

/// The deployment's events, the declared views over the marking `m`,
/// `supportsInterface`, and the OpenZeppelin-named queries (`oz`).
pub fn check_deployment<C: Chain>(
    ir: &Ir,
    schema: &Schema,
    chain: &mut C,
    m: &Marking,
    addrs: &mut Addrs,
    genesis: bool,
) -> Result<(), String> {
    if genesis {
        let ev = chain.genesis_events();
        for e in &ir.genesis_events {
            check_emit(schema, m, &Bindings::new(), e, &ev, addrs)?;
        }
    }
    let args = walk::genesis_args();
    for v in &ir.views {
        // A view with a uint parameter is asked at a few ids and every
        // integer key the marking holds.
        let mut ids: Vec<i64> = vec![0, 1, 7];
        for st in m.values() {
            if let Some(o) = st.as_object() {
                ids.extend(o.keys().filter_map(|k| k.parse::<i64>().ok()));
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let calls: Vec<Option<i64>> = if v.params.is_empty() {
            vec![None]
        } else {
            ids.into_iter().map(Some).collect()
        };
        for id in calls {
            let mut b = Bindings::new();
            let mut q = serde_json::Map::new();
            if let (Some(id), Some(p)) = (id, v.params.first()) {
                b.insert(p.name.clone(), json!(id));
                q.insert(pflow_cosmwasm::snake(&p.name), json!(id.to_string()));
            }
            let msg = json!({ pflow_cosmwasm::snake(&v.name).trim_end_matches('_'): q });
            let got = chain.try_query(&msg);
            let ok = match &v.require {
                Some(r) => eval_guard(r, schema, m, &b).unwrap_or(false),
                None => true,
            };
            match (ok, got) {
                (false, Err(text)) => {
                    let want = v.error.as_ref().map(|e| e.error.as_str()).unwrap_or("");
                    if !text.contains(want) {
                        return Err(format!("view {msg}: refused with {text}, want {want}"));
                    }
                }
                (false, Ok(x)) => return Err(format!("view {msg}: {x}, want a refusal")),
                (true, Err(e)) => return Err(format!("view {msg}: {e}")),
                (true, Ok(x)) => {
                    let meta = |n: &str| args.get(n).cloned().unwrap_or(Value::Null);
                    let want = match &v.value {
                        ViewValue::Meta(n) => meta(n),
                        ViewValue::Uri { base, .. } => match meta(base) {
                            Value::String(s) if s.is_empty() => json!(""),
                            Value::String(s) => json!(format!("{s}{}", id.unwrap_or(0))),
                            other => return Err(format!("view {msg}: base {other}")),
                        },
                    };
                    if x != want {
                        return Err(format!("view {msg}: {x}, want {want}"));
                    }
                }
            }
        }
    }
    if !ir.interfaces.is_empty() {
        for (name, id) in &ir.interfaces {
            for i in [id.clone(), id.to_ascii_uppercase().replacen("0X", "0x", 1)] {
                let x = chain.query(&json!({"supports_interface": {"interface_id": i}}));
                if x != json!(true) {
                    return Err(format!("supportsInterface({i}) ({name}) = {x}"));
                }
            }
        }
        for other in ["0xffffffff", "0x00000000", "0x12345678"] {
            let x = chain.query(&json!({"supports_interface": {"interface_id": other}}));
            if x != json!(false) {
                return Err(format!("supportsInterface({other}) = {x}"));
            }
        }
    }
    crate::oz::check(ir, chain, m, addrs)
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
    script: Option<&[(String, Bindings)]>,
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
    let genesis_marking = rt.marking_json();
    if let Err(e) = check_deployment(
        ir,
        &rt.schema,
        &mut chain,
        &genesis_marking,
        &mut addrs,
        true,
    ) {
        panic!("{name}: deployment: {e}");
    }
    let actions: Vec<String> = ir.actions.iter().map(|a| a.id.clone()).collect();
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let steps = script.map_or(steps, <[_]>::len);
    for step in 0..steps {
        let (t, b, time) = match script {
            // A replayed script: its transitions and bindings, as written.
            Some(sc) => (sc[step].0.clone(), sc[step].1.clone(), bridge::DEFAULT_TIME),
            None => {
                let mut t = rng.pick(&actions).clone();
                if t.starts_with("renounce") && !rng.chance(10) {
                    t = rng.pick(&actions).clone();
                }
                // A focused walk first builds up state (tokens minted,
                // accounts funded) with unfocused steps, then fires `focus`
                // half the time.
                if let Some(f) = focus {
                    if step >= steps / 2 && rng.chance(50) {
                        t = f.to_string();
                    }
                }
                let b = walk::propose_bindings(&mut rng, &rt, &t);
                (t, b, *rng.pick(&TIMES))
            }
        };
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
                tally.fired += 1;
                if let Err(e) = check_event(ir, &rt.schema, &before, &t, &tx, events, &mut addrs) {
                    panic!("{}\n  event: {e}", ctx());
                }
            }
            (Err(_), Err(text)) if unsendable(&tx.msg, text) => {
                *tally.refused.entry("not_a_call".into()).or_default() += 1;
            }
            (Err(v), Err(text)) => {
                let r = refusal(text);
                if r.oz.clone().unwrap_or_default() != v.error {
                    panic!(
                        "{}\n  pflow refuses: {v} with error {:?}\n  contract refuses with {:?}: {}",
                        ctx(),
                        v.error,
                        r.oz,
                        text.lines().last().unwrap_or_default()
                    );
                }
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
    let end = rt.marking_json();
    if let Err(e) = check_deployment(ir, &rt.schema, &mut chain, &end, &mut addrs, false) {
        panic!("{name} seed {seed}: after the walk: {e}");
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
        Some(_) => 2 * (12 * ir.actions.len()).max(120),
    };
    let mut report = Report {
        name: name.clone(),
        ..Default::default()
    };
    let n: u64 = std::env::var("PFLOW_WALK_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(SEEDS.len() as u64);
    for seed in 1..=n {
        walk_once(
            &name,
            &schema,
            &ir,
            make,
            seed,
            steps,
            focus,
            None,
            &mut report,
        );
    }
    // A focused transition that needs a long build-up (a vesting token in
    // a large composite) gets more seeds, until it fires.
    if let Some(f) = focus {
        for seed in SEEDS.len() as u64 + 1..=MAX_SEEDS {
            if report.per_action.get(f).is_some_and(|t| t.fired > 0) {
                break;
            }
            walk_once(
                &name,
                &schema,
                &ir,
                make,
                seed,
                steps,
                focus,
                None,
                &mut report,
            );
        }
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

/// Replays `script` (transitions and their bindings, the caller among
/// them) on pflow's firing rule and on a contract `make` deploys, with the
/// walks' checks after every step: a scenario no random walk reaches. The
/// report counts what fired and what was refused.
pub fn replay<C: Chain>(
    schema_json: &str,
    make: &dyn Fn(&Deploy) -> C,
    script: &[(String, Bindings)],
) -> Report {
    let schema: Schema = serde_json::from_str(schema_json).expect("schema JSON");
    let ir = ir::build(&schema).expect("the schema builds");
    let name = format!("{} (script)", schema.name);
    let mut report = Report {
        name: name.clone(),
        ..Default::default()
    };
    walk_once(
        &name,
        &schema,
        &ir,
        make,
        0,
        0,
        None,
        Some(script),
        &mut report,
    );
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
