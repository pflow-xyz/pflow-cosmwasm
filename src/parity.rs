//! The parity harness the generated `tests/parity.rs` drives.
//!
//! A seeded random walk picks a transition, a caller and an argument per
//! parameter from small pools (so balances run out, keys collide and
//! `address(0)` comes up), fires it on the pflow [`Reference`] and executes
//! the same message on the contract through [`Chain`], and after every step
//! requires:
//!
//! - both accept, or both reject with the same [`Reject`] (same variant,
//!   same guard clause);
//! - the same marking (the contract's `Marking {}` query against
//!   [`Reference::marking`]);
//! - on accept, the contract's `wasm-<Event>` event with `caller`, `seq` and
//!   every parameter.
//!
//! [`Report::assert_covered`] then requires every transition to have fired,
//! and, in a walk focused on one transition, every one of its guard clauses
//! to have rejected at least once: a clause that never rejects was never
//! compared.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::ir::{self, Ir};
use crate::reference::{Marking, Reference, Reject, Val};
use crate::types::Scalar;
use crate::{snake, Schema};

/// What the contract did with a message.
#[derive(Debug)]
pub struct Executed {
    /// Event type and attributes, as cw-multi-test reports them.
    pub events: Vec<(String, Vec<(String, String)>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    /// A `ContractError` the reference can make too.
    Pflow(Reject),
    /// Anything else (a `StdError`, a deserialisation failure): always a
    /// mismatch.
    Other(String),
}

/// The contract under test.
pub trait Chain {
    fn execute(&mut self, caller: &str, msg: Value) -> Result<Executed, Rejected>;
    fn marking(&self) -> Marking;
    fn admin(&self) -> String;
}

/// Seeds every check runs; each seed is a fresh contract and reference.
pub const SEEDS: [u64; 3] = [1, 2, 3];
/// Steps per seed.
pub const STEPS: usize = 300;
/// The `uint256` pool: small, so balances run out and token ids collide.
pub const UINTS: [u128; 6] = [0, 1, 2, 3, 5, 100];

/// SplitMix64: a fixed, dependency-free stream, so a failing seed replays.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[derive(Debug, Default, Clone)]
pub struct ActionCoverage {
    pub fired: usize,
    /// Rejects per guard clause.
    pub clause_rejects: Vec<usize>,
    /// Other rejects, by kind.
    pub other_rejects: BTreeMap<String, usize>,
}

#[derive(Debug)]
pub struct Report {
    pub focus: Option<String>,
    pub steps: usize,
    pub actions: BTreeMap<String, ActionCoverage>,
    /// Per schema constraint: markings it was checked on, and how many broke
    /// it. A finding about the net, not a parity failure: the contract's
    /// marking equals the reference's at every step, so it breaks it too.
    pub constraints: BTreeMap<String, ConstraintTally>,
}

#[derive(Debug, Default, Clone)]
pub struct ConstraintTally {
    pub expr: String,
    pub checked: usize,
    pub broken: usize,
    /// The first step that broke it, as `seed/step: message`.
    pub first: Option<String>,
    /// The evaluator does not read this form.
    pub unread: bool,
}

impl Report {
    /// One line per transition: fired, rejects per guard clause, other
    /// rejects.
    pub fn summary(&self) -> String {
        let mut out = format!(
            "parity {} ({} steps, all matched):",
            self.focus.as_deref().unwrap_or("random walk"),
            self.steps
        );
        for (id, c) in &self.actions {
            out.push_str(&format!(
                "\n  {id:<20} fired {:>4}  guard rejects {:?}  other {:?}",
                c.fired, c.clause_rejects, c.other_rejects
            ));
        }
        for (id, t) in &self.constraints {
            if t.unread {
                out.push_str(&format!("\n  constraint {id}: not evaluated ({})", t.expr));
            } else {
                out.push_str(&format!(
                    "\n  constraint {id}: broken in {}/{} markings{}",
                    t.broken,
                    t.checked,
                    t.first
                        .as_ref()
                        .map(|f| format!(", first at {f}"))
                        .unwrap_or_default()
                ));
            }
        }
        out
    }

    /// Every transition fired at least once; in a focused walk, every guard
    /// clause of the focus also rejected at least once.
    pub fn assert_covered(&self) {
        let mut missing = Vec::new();
        for (id, c) in &self.actions {
            if self.focus.is_some() && self.focus.as_deref() != Some(id.as_str()) {
                continue;
            }
            if c.fired == 0 {
                missing.push(format!("{id} never fired"));
            }
            if self.focus.is_some() {
                for (i, n) in c.clause_rejects.iter().enumerate() {
                    if *n == 0 {
                        missing.push(format!("{id}: guard clause {i} never rejected"));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "coverage: {missing:?}\n{self:#?}");
    }
}

/// One step of a walk: who fires what with which arguments.
#[derive(Debug, Clone)]
pub struct Step {
    pub action: String,
    pub caller: String,
    pub args: BTreeMap<String, Val>,
}

/// A seeded stream of [`Step`]s.
pub struct Walk(Rng);

impl Walk {
    pub fn new(seed: u64, focus: Option<&str>) -> Self {
        Walk(Rng(
            seed ^ focus.map(|f| f.len() as u64 * 0x1000_0001).unwrap_or(0)
        ))
    }

    /// The next step: in a focused walk the focus half the time, else any
    /// transition; the caller one of `users`; each argument from its pool.
    pub fn step(&mut self, ir: &Ir, focus: Option<&str>, users: &[String]) -> Step {
        let rng = &mut self.0;
        let a = match focus {
            Some(f) if rng.below(2) == 0 => ir.action(f).expect("focus"),
            _ => &ir.actions[rng.below(ir.actions.len())],
        };
        let caller = users[rng.below(users.len())].clone();
        let mut args = BTreeMap::new();
        for p in &a.params {
            let v = match p.ty {
                Scalar::Uint => Val::Uint(UINTS[rng.below(UINTS.len())]),
                Scalar::Bool => Val::Bool(rng.below(2) == 0),
                Scalar::Addr => {
                    // A user, the caller (weighted, so caller-only paths
                    // are reached), or address(0).
                    let i = rng.below(users.len() * 2 + 1);
                    if i == users.len() * 2 {
                        Val::Addr(String::new())
                    } else if i >= users.len() {
                        Val::Addr(caller.clone())
                    } else {
                        Val::Addr(users[i].clone())
                    }
                }
            };
            args.insert(p.name.clone(), v);
        }
        Step {
            action: a.id.clone(),
            caller,
            args,
        }
    }
}

/// Reads the `[pflow:<kind> k=v ...]` tag a generated `ContractError`'s
/// message starts with, anywhere in `text` (cw-multi-test wraps it in
/// context). `None` when there is no tag: not a pflow reject.
pub fn parse_reject(text: &str) -> Option<Reject> {
    let start = text.rfind("[pflow:")? + "[pflow:".len();
    let end = start + text[start..].find(']')?;
    let mut parts = text[start..end].split(' ');
    let kind = parts.next()?;
    let fields: BTreeMap<&str, &str> = parts.filter_map(|p| p.split_once('=')).collect();
    let get = |k: &str| fields.get(k).map(|v| v.to_string());
    Some(match kind {
        "unauthorized" => Reject::Unauthorized {
            action: get("action")?,
        },
        "guard_failed" => Reject::GuardFailed {
            action: get("action")?,
            clause: fields.get("clause")?.parse().ok()?,
        },
        "not_enabled" => Reject::NotEnabled {
            action: get("action")?,
        },
        "underflow" => Reject::Underflow {
            state: get("state")?,
        },
        "overflow" => Reject::Overflow {
            state: get("state")?,
        },
        _ => return None,
    })
}

/// The message JSON for `action` with `args`: `{"transfer_from": {...}}`.
pub fn message(ir: &Ir, action: &str, args: &BTreeMap<String, Val>) -> Value {
    let a = ir.action(action).expect("action");
    let mut fields = Map::new();
    for p in &a.params {
        let v = match &args[&p.name] {
            Val::Uint(n) => Value::String(n.to_string()),
            Val::Addr(s) => Value::String(s.clone()),
            Val::Bool(b) => Value::Bool(*b),
        };
        fields.insert(snake(&p.name), v);
    }
    json!({ snake(action): Value::Object(fields) })
}

fn diff(a: &Marking, b: &Marking) -> String {
    let mut out = String::new();
    for k in a.keys().chain(b.keys()) {
        if a.get(k) != b.get(k) && !out.contains(&format!("{k}:")) {
            out.push_str(&format!(
                "\n  {k}:\n    pflow:    {:?}\n    contract: {:?}",
                a.get(k),
                b.get(k)
            ));
        }
    }
    out
}

/// Runs the parity walks. `make(admin)` deploys a fresh contract with
/// `admin` as instantiating sender. Panics on the first difference.
pub fn check<C: Chain>(
    schema_json: &str,
    privileged: &[&str],
    focus: Option<&str>,
    make: impl Fn(&str) -> C,
) -> Report {
    let schema: Schema = serde_json::from_str(schema_json).expect("schema JSON");
    let privileged: Vec<String> = privileged.iter().map(|s| s.to_string()).collect();
    let ir = ir::build(&schema, &privileged).expect("schema builds");
    if let Some(f) = focus {
        assert!(ir.action(f).is_some(), "no transition {f}");
    }
    let api = cosmwasm_addrs();
    let admin = api[0].clone();

    let mut actions: BTreeMap<String, ActionCoverage> = ir
        .actions
        .iter()
        .map(|a| {
            (
                a.id.clone(),
                ActionCoverage {
                    clause_rejects: vec![0; a.clauses.len()],
                    ..Default::default()
                },
            )
        })
        .collect();

    let mut constraints: BTreeMap<String, ConstraintTally> = schema
        .constraints
        .iter()
        .map(|c| {
            (
                c.id.clone(),
                ConstraintTally {
                    expr: c.expr.clone(),
                    ..Default::default()
                },
            )
        })
        .collect();
    let mut steps = 0;
    for seed in SEEDS {
        let mut walk = Walk::new(seed, focus);
        let mut chain = make(&admin);
        assert_eq!(chain.admin(), admin, "instantiate sets the admin");
        let mut pflow = Reference::new(schema.clone(), ir.clone(), &admin);
        assert_eq!(
            pflow.marking(),
            chain.marking(),
            "initial marking (seed {seed})"
        );

        for step in 0..STEPS {
            let Step {
                action,
                caller,
                args,
            } = walk.step(&ir, focus, &api);
            let a = ir.action(&action).expect("walk picks a transition");
            let msg = message(&ir, &a.id, &args);
            let want = pflow.fire(&a.id, &caller, &args);
            let got = chain.execute(&caller, msg.clone());
            let ctx = || format!("seed {seed} step {step}: {caller} sends {msg}");
            let cov = actions.get_mut(&a.id).expect("action");
            match (&want, &got) {
                (Ok(()), Ok(ex)) => {
                    cov.fired += 1;
                    let ty = format!("wasm-{}", a.event);
                    let ev =
                        ex.events.iter().find(|(t, _)| *t == ty).unwrap_or_else(|| {
                            panic!("{}: no {ty} event in {:?}", ctx(), ex.events)
                        });
                    let attrs: BTreeMap<&str, &str> =
                        ev.1.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                    assert_eq!(
                        attrs.get("caller"),
                        Some(&caller.as_str()),
                        "{}: event caller",
                        ctx()
                    );
                    assert!(attrs.contains_key("seq"), "{}: event seq", ctx());
                    for p in &a.params {
                        let v = args[&p.name].render();
                        assert_eq!(
                            attrs.get(p.name.as_str()),
                            Some(&v.as_str()),
                            "{}: event {}",
                            ctx(),
                            p.name
                        );
                    }
                }
                (Err(r), Err(Rejected::Pflow(c))) if r == c => match r {
                    Reject::GuardFailed { clause, .. } => cov.clause_rejects[*clause] += 1,
                    other => {
                        let k = format!("{other:?}");
                        let k = k.split_whitespace().next().unwrap_or("").to_string();
                        *cov.other_rejects.entry(k).or_default() += 1;
                    }
                },
                _ => panic!("{}:\n  pflow:    {want:?}\n  contract: {got:?}", ctx()),
            }
            let (pm, cm) = (pflow.marking(), chain.marking());
            assert!(pm == cm, "{}: markings differ:{}", ctx(), diff(&pm, &cm));
            for c in &schema.constraints {
                let t = constraints.get_mut(&c.id).expect("constraint");
                match pflow.check_constraint(&c.expr) {
                    None => t.unread = true,
                    Some(ok) => {
                        t.checked += 1;
                        if !ok {
                            t.broken += 1;
                            if t.first.is_none() {
                                t.first = Some(format!("{seed}/{step}: {caller} sends {msg}"));
                            }
                        }
                    }
                }
            }
            steps += 1;
        }
    }
    let report = Report {
        focus: focus.map(str::to_string),
        steps,
        actions,
        constraints,
    };
    eprintln!("{}", report.summary());
    report
}

/// The walk's users: cw-multi-test's default `MockApi` addresses for
/// `admin`, `alice` and `bob` (bech32, prefix `cosmwasm`), computed here so
/// this crate needs no cosmwasm dependency. Checked against
/// `MockApi::addr_make` by the generated tests, which would fail at
/// `valid_addr` if these were not valid.
pub fn cosmwasm_addrs() -> Vec<String> {
    ["admin", "alice", "bob"]
        .iter()
        .map(|n| bech32_addr_make("cosmwasm", n))
        .collect()
}

/// `MockApi::addr_make`: bech32 of sha256(name).
pub fn bech32_addr_make(hrp: &str, name: &str) -> String {
    use sha2::{Digest, Sha256};
    let data = Sha256::digest(name.as_bytes());
    bech32_encode(hrp, &data)
}

fn bech32_encode(hrp: &str, data: &[u8]) -> String {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    // 8-bit -> 5-bit groups.
    let mut five = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in data {
        acc = (acc << 8) | *b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            five.push(((acc >> bits) & 31) as u8);
        }
    }
    if bits > 0 {
        five.push(((acc << (5 - bits)) & 31) as u8);
    }
    fn polymod(values: &[u8]) -> u32 {
        const GEN: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
        let mut chk = 1u32;
        for v in values {
            let top = chk >> 25;
            chk = ((chk & 0x1ffffff) << 5) ^ *v as u32;
            for (i, g) in GEN.iter().enumerate() {
                if (top >> i) & 1 == 1 {
                    chk ^= g;
                }
            }
        }
        chk
    }
    let mut values: Vec<u8> = hrp.bytes().map(|c| c >> 5).collect();
    values.push(0);
    values.extend(hrp.bytes().map(|c| c & 31));
    values.extend(&five);
    values.extend([0u8; 6]);
    let pm = polymod(&values) ^ 1;
    let mut out = String::from(hrp);
    out.push('1');
    for v in &five {
        out.push(CHARSET[*v as usize] as char);
    }
    for i in 0..6 {
        out.push(CHARSET[((pm >> (5 * (5 - i))) & 31) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_api_addresses() {
        // cosmwasm_std::testing::MockApi::default().addr_make("alice").
        assert_eq!(
            bech32_addr_make("cosmwasm", "alice"),
            "cosmwasm190vqdjtlpcq27xslcveglfmr4ynfwg7gmw86cnun4acakxrdd6gqvdcx9h"
        );
    }

    #[test]
    fn reads_reject_tags() {
        let t = "Error executing WasmMsg:\n  sender: x\nkind: Other, error: [pflow:guard_failed action=transferFrom clause=1] allowances[from][caller] >= amount";
        assert_eq!(
            parse_reject(t),
            Some(Reject::GuardFailed {
                action: "transferFrom".into(),
                clause: 1
            })
        );
        assert_eq!(
            parse_reject("[pflow:underflow state=balances] would go below zero"),
            Some(Reject::Underflow {
                state: "balances".into()
            })
        );
        assert_eq!(parse_reject("Generic error: invalid address"), None);
    }
}
