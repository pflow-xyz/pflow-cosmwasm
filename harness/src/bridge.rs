//! Between pflow's firing (a transition, JSON bindings, a JSON marking with
//! `0x` addresses) and a contract (an `ExecuteMsg`, a sender, a block time,
//! the `Marking {}` query).
//!
//! A declared binding (`Action.bindings`) is never a message field: the
//! contract computes it (`now` from the block time, the ERC-4626 and
//! ERC-5725 views from its state, `receiverAccepted` from the receiver's
//! answer) or checks the evidence the message carries (an ERC-2612
//! signature, a proof). [`prepare`] builds what makes the contract compute
//! the binding the firing names: the block time, a signature that does or
//! does not verify, a valid or invalid proof, a receiver that accepts or
//! refuses. What no transaction can make it compute (a withheld clock, a
//! view unlike the one the marking implies) is reported in [`Tx::notes`].

use std::collections::BTreeMap;

use cosmwasm_std::Binary;
use pflow_cosmwasm::ir::{ActionIr, Ir, Source};
use pflow_cosmwasm::types::{Scalar, StateTy};
use pflow_cosmwasm::{camel, snake};
use pflow_tokenmodel::firing::{self, Bindings, Marking};
use pflow_tokenmodel::Schema;
use serde_json::{json, Map, Value};

use crate::addr::{is_hex_addr, Addrs, ZERO};
use crate::evidence;

/// The block time when a firing names none.
pub const DEFAULT_TIME: u64 = 1_000;

/// What a chain is: enough to address a permit to it.
#[derive(Debug, Clone)]
pub struct ChainInfo {
    pub chain_id: String,
    pub contract: String,
    /// The account a receiver contract answers at, if there is one.
    pub receiver: Option<String>,
}

/// How a declared binding of the firing relates to the transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The firing leaves the binding out, and the contract computes it
    /// anyway: a CosmWasm transaction cannot withhold the block time, a
    /// view or a receiver's answer.
    Withheld { binding: String },
    /// The firing's value is not the one the contract computes from the
    /// marking and the transaction (`value` is the firing's, `chain` the
    /// contract's).
    Differs {
        binding: String,
        value: Value,
        chain: Value,
    },
}

/// A transaction for the contract.
#[derive(Debug, Clone)]
pub struct Tx {
    pub sender: String,
    pub msg: Value,
    pub time: u64,
    /// The answer the receiver contract must give (when the transition
    /// calls one at [`ChainInfo::receiver`]).
    pub receiver_accepts: Option<bool>,
    /// For a conformance vector: the account a receiver contract must be
    /// deployed at for the firing's callback answer to be possible.
    pub wants_receiver_at: Option<String>,
    /// The firing's bindings with every declared binding at the value the
    /// contract computes: what the reference must fire with to agree.
    pub bindings: Bindings,
    pub notes: Vec<Note>,
}

fn as_u128(v: &Value) -> Option<u128> {
    v.as_u64().map(u128::from)
}

fn int_at(m: &Marking, state: &str, keys: &[&str]) -> i64 {
    let mut v = m.get(state);
    for k in keys {
        v = v.and_then(|x| x.get(*k));
    }
    v.and_then(Value::as_i64).unwrap_or(0)
}

/// A binding value as the message field of a parameter of type `t`.
pub fn field(ir: &Ir, t: Option<Scalar>, v: &Value, addrs: &mut Addrs) -> Value {
    match (t, v) {
        (Some(Scalar::Uint), Value::Number(n)) => Value::String(n.to_string()),
        (Some(Scalar::Uints), Value::Array(a)) => Value::Array(
            a.iter()
                .map(|x| field(ir, Some(Scalar::Uint), x, addrs))
                .collect(),
        ),
        (Some(Scalar::Addr), Value::String(s)) if is_hex_addr(s) => {
            Value::String(addrs.to_chain(s))
        }
        (Some(Scalar::Struct(i)), Value::Object(o)) => {
            let mut out = Map::new();
            for (k, x) in o {
                let ft = ir.types[i]
                    .fields
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, t)| *t);
                out.insert(snake(k), field(ir, ft, x, addrs));
            }
            Value::Object(out)
        }
        _ => v.clone(),
    }
}

/// The contract's rendering of a value for the stub verifier's inputs.
fn rendered(t: Scalar, v: &Value, addrs: &mut Addrs) -> String {
    match (t, v) {
        (Scalar::Addr, Value::String(s)) if is_hex_addr(s) => addrs.to_chain(s),
        (_, Value::String(s)) => s.clone(),
        (_, v) => v.to_string(),
    }
}

/// ERC-4626 `maxWithdraw`: `balances[owner] * (totalAssets + 1) /
/// (totalSupply + 1)`, or `None` when it leaves int64 (the contract's view
/// is then a guard error).
fn max_withdraw(m: &Marking, owner: &str, balances: &str, ta: &str, ts: &str) -> Option<i64> {
    let b = i128::from(int_at(m, balances, &[owner]));
    let ta = i128::from(int_at(m, ta, &[])) + 1;
    let ts = i128::from(int_at(m, ts, &[])) + 1;
    i64::try_from(b.checked_mul(ta)? / ts).ok()
}

/// ERC-5725 `vestedPayout` over `schedules[token]` at `now`.
pub fn vested(m: &Marking, schedules: &str, token: &str, now: i64) -> Option<i64> {
    let s = m.get(schedules).and_then(|x| x.get(token));
    let f = |k: &str| {
        s.and_then(|x| x.get(k))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let (total, start, end, revoked) = (f("total"), f("start"), f("end"), f("revokedAt"));
    if revoked != 0 {
        return Some(total);
    }
    if now < start {
        return Some(0);
    }
    if now >= end {
        return Some(total);
    }
    total.checked_mul(now - start)?.checked_div(end - start)
}

/// How a transaction is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A walk: the reference fires with what the contract computes.
    Parity,
    /// A conformance vector: the firing's values stand, and where the
    /// contract cannot be made to compute them a [`Note`] says so.
    Vector,
}

/// Builds the transaction for firing `action` with `b` over the input
/// marking `m` (in canonical JSON form). `time` is the block time when the
/// firing names no `now`.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    ir: &Ir,
    schema: &Schema,
    m: &Marking,
    action: &str,
    b: &Bindings,
    time: u64,
    chain: &ChainInfo,
    addrs: &mut Addrs,
    mode: Mode,
) -> Tx {
    let a: Option<&ActionIr> = ir.action(action);
    let mut bindings = b.clone();
    let mut notes = Vec::new();
    let mut fields = Map::new();
    let sender = match b.get("caller").and_then(Value::as_str) {
        Some(c) if is_hex_addr(c) => addrs.to_chain(c),
        Some(c) => c.to_string(),
        None => addrs.to_chain("0x00000000000000000000000000000000000000ee"),
    };
    let declared: Vec<&str> = a
        .map(|a| a.bindings.iter().map(|x| x.name.as_str()).collect())
        .unwrap_or_default();
    for (name, v) in b {
        if name == "caller" || declared.contains(&name.as_str()) {
            continue;
        }
        let t = a.and_then(|a| a.params.iter().find(|p| &p.name == name).map(|p| p.ty));
        fields.insert(snake(name), field(ir, t, v, addrs));
    }

    let mut time_now = time;
    if let Some(now) = b.get("now") {
        if declared.contains(&"now") {
            match now.as_u64() {
                Some(n) => time_now = n,
                None => notes.push(Note::Differs {
                    binding: "now".into(),
                    value: now.clone(),
                    chain: json!(time),
                }),
            }
        }
    }
    let mut receiver_accepts = None;
    let mut wants_receiver_at = None;

    let set = |name: &str, chain_v: Value, bindings: &mut Bindings, notes: &mut Vec<Note>| match (
        mode,
        b.get(name),
    ) {
        (Mode::Parity, _) => {
            bindings.insert(name.to_string(), chain_v);
        }
        (Mode::Vector, None) => notes.push(Note::Withheld {
            binding: name.to_string(),
        }),
        (Mode::Vector, Some(v)) if *v != chain_v => notes.push(Note::Differs {
            binding: name.to_string(),
            value: v.clone(),
            chain: chain_v,
        }),
        (Mode::Vector, Some(_)) => {}
    };

    for bd in a.map(|a| a.bindings.as_slice()).unwrap_or_default() {
        let name = bd.name.as_str();
        let hex = |p: &str| -> String {
            b.get(p)
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| ZERO.to_string())
        };
        match &bd.source {
            Source::Clock => {
                if mode == Mode::Parity || b.contains_key(name) {
                    let n = b.get(name).and_then(Value::as_u64).unwrap_or(time_now);
                    time_now = n;
                    bindings.insert(name.into(), json!(n));
                } else {
                    notes.push(Note::Withheld {
                        binding: name.into(),
                    });
                }
            }
            Source::MaxRedeem { owner, balances } => {
                let v = int_at(m, balances, &[&hex(owner)]);
                set(name, json!(v), &mut bindings, &mut notes);
            }
            Source::MaxWithdraw {
                owner,
                balances,
                total_assets,
                total_supply,
            } => {
                let v = max_withdraw(m, &hex(owner), balances, total_assets, total_supply);
                set(name, json!(v), &mut bindings, &mut notes);
            }
            Source::Vested { schedules, token } => {
                let k = b
                    .get(token)
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        v => v.to_string(),
                    })
                    .unwrap_or_default();
                let v = vested(m, schedules, &k, time_now as i64);
                set(name, json!(v), &mut bindings, &mut notes);
            }
            Source::Callback {
                receiver,
                eoa_accepts,
                ..
            } => {
                let r = hex(receiver);
                let account = if is_hex_addr(&r) {
                    addrs.to_chain(&r)
                } else {
                    r.clone()
                };
                let want = b.get(name).and_then(Value::as_bool);
                match mode {
                    Mode::Parity => {
                        let v = if chain.receiver.as_deref() == Some(account.as_str())
                            && !account.is_empty()
                        {
                            let v = want.unwrap_or(true);
                            receiver_accepts = Some(v);
                            v
                        } else {
                            *eoa_accepts
                        };
                        bindings.insert(name.into(), json!(v));
                    }
                    Mode::Vector => match want {
                        None => notes.push(Note::Withheld {
                            binding: name.into(),
                        }),
                        Some(v) if account.is_empty() => {
                            if v != *eoa_accepts {
                                notes.push(Note::Differs {
                                    binding: name.into(),
                                    value: json!(v),
                                    chain: json!(eoa_accepts),
                                });
                            }
                        }
                        Some(v) => {
                            // A receiver contract at the account answers.
                            wants_receiver_at = Some(account.clone());
                            receiver_accepts = Some(v);
                        }
                    },
                }
            }
            Source::Permit {
                owner,
                spender,
                value,
                deadline,
                nonces,
            } => {
                // The signer binding is an address: the account whose key
                // signs. A firing that names none, or address(0), sends a
                // signature that recovers to no one.
                let want = b
                    .get(name)
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase);
                if mode == Mode::Vector && want.is_none() {
                    // No signature in the message: missing_binding.
                    continue;
                }
                let owner_hex = hex(owner);
                let owner_acct = addrs.to_chain(&owner_hex);
                let spender_acct = addrs.to_chain(&hex(spender));
                let num = |p: &str| b.get(p).and_then(as_u128).unwrap_or(0);
                let nonce = u128::try_from(int_at(m, nonces, &[&owner_hex]).max(0)).unwrap_or(0);
                let digest = evidence::permit_digest(
                    &chain.chain_id,
                    &chain.contract,
                    &schema.name,
                    &owner_acct,
                    &spender_acct,
                    num(value),
                    nonce,
                    num(deadline),
                );
                let signer = want
                    .filter(|s| is_hex_addr(s))
                    .unwrap_or_else(|| ZERO.to_string());
                let (pubkey, sig) = if signer == ZERO {
                    (vec![0u8; 33], vec![0u8; 64])
                } else {
                    (
                        crate::addr::pubkey_of(&signer),
                        evidence::sign(&signer, &digest),
                    )
                };
                fields.insert("pubkey".into(), json!(Binary::from(pubkey).to_base64()));
                fields.insert("signature".into(), json!(Binary::from(sig).to_base64()));
                set(name, json!(signer), &mut bindings, &mut notes);
            }
            Source::Verifier { inputs } => {
                let want = b.get(name).and_then(Value::as_bool);
                if mode == Mode::Vector && want.is_none() {
                    continue;
                }
                let a = a.expect("bindings come from the action");
                let mut list: Vec<(String, String)> = inputs
                    .iter()
                    .map(|i| {
                        let t = a
                            .params
                            .iter()
                            .find(|p| &p.name == i)
                            .map(|p| p.ty)
                            .unwrap_or(Scalar::Uint);
                        (
                            i.clone(),
                            rendered(t, b.get(i).unwrap_or(&Value::Null), addrs),
                        )
                    })
                    .collect();
                let valid = want.unwrap_or(true);
                if !valid {
                    list.push(("forged".into(), "1".into()));
                }
                fields.insert(
                    "proof".into(),
                    json!(Binary::from(evidence::stub_proof(&list)).to_base64()),
                );
                set(name, json!(valid), &mut bindings, &mut notes);
            }
        }
    }
    let _ = camel;
    Tx {
        sender,
        msg: json!({ snake(action).trim_end_matches('_'): Value::Object(fields) }),
        time: time_now,
        receiver_accepts,
        wants_receiver_at,
        bindings,
        notes,
    }
}

/// The contract's `Marking {}` answer as a pflow marking: `0x` addresses,
/// integers as JSON numbers, structs with the schema's field names, in
/// `firing::canonical` form.
pub fn marking_of(ir: &Ir, schema: &Schema, q: &Value, addrs: &Addrs) -> Result<Marking, String> {
    fn typed(ir: &Ir, t: Scalar, v: &str, addrs: &Addrs) -> Result<Value, String> {
        Ok(match t {
            Scalar::Uint => {
                let n: i64 = v.parse().map_err(|_| format!("{v} is not an int64"))?;
                json!(n)
            }
            Scalar::Addr => json!(addrs.to_hex(v)),
            Scalar::Bytes32 => json!(v),
            Scalar::Bool => json!(v == "true"),
            Scalar::Struct(i) => {
                let o: Map<String, Value> =
                    serde_json::from_str(v).map_err(|e| format!("struct {v}: {e}"))?;
                let mut out = Map::new();
                for (f, ft) in &ir.types[i].fields {
                    if let Some(x) = o.get(&snake(f)) {
                        let s = match x {
                            Value::String(s) => s.clone(),
                            x => x.to_string(),
                        };
                        out.insert(f.clone(), typed(ir, *ft, &s, addrs)?);
                    }
                }
                Value::Object(out)
            }
            Scalar::Uints => return Err("a list is never stored".into()),
        })
    }
    let key = |t: Scalar, k: &str| -> String {
        match t {
            Scalar::Addr => addrs.to_hex(k),
            _ => k.to_string(),
        }
    };
    let mut out = Marking::new();
    for s in q["states"].as_array().ok_or("no states")? {
        let id = s["state"].as_str().ok_or("state")?;
        let st = ir.state(id).ok_or_else(|| format!("unknown state {id}"))?;
        let entries = s["entries"].as_array().ok_or("entries")?;
        let v = match &st.ty {
            StateTy::Token | StateTy::Scalar(_) => match entries.first() {
                Some(e) => typed(
                    ir,
                    st.ty.value(),
                    e["value"].as_str().ok_or("value")?,
                    addrs,
                )?,
                None => Value::Null,
            },
            StateTy::Map { keys, value } => {
                let mut root = Map::new();
                for e in entries {
                    let ks: Vec<&str> = e["keys"]
                        .as_array()
                        .ok_or("keys")?
                        .iter()
                        .map(|k| k.as_str().unwrap_or_default())
                        .collect();
                    let leaf = typed(ir, *value, e["value"].as_str().ok_or("value")?, addrs)?;
                    let mut cur = &mut root;
                    for (i, (k, kt)) in ks.iter().zip(keys).enumerate() {
                        let k = key(*kt, k);
                        if i + 1 == keys.len() {
                            cur.insert(k, leaf.clone());
                        } else {
                            cur = cur
                                .entry(k)
                                .or_insert_with(|| Value::Object(Map::new()))
                                .as_object_mut()
                                .expect("an object");
                        }
                    }
                }
                Value::Object(root)
            }
        };
        out.insert(id.to_string(), v);
    }
    Ok(firing::canonical(schema, &out))
}

/// A pflow marking as `(storage key, value)` pairs in the contract's
/// layout: an `Item` per scalar state at its id, a `Map` per map state
/// keyed by the account string / bytes32 string or a uint256's 32
/// big-endian bytes, values as `cw_serde` JSON. What seeds a contract with
/// a vector's `marking_in`.
pub fn storage_of(ir: &Ir, m: &Marking, addrs: &mut Addrs) -> Result<Kv, String> {
    fn enc(ir: &Ir, t: Scalar, v: &Value, addrs: &mut Addrs) -> Result<Value, String> {
        Ok(match (t, v) {
            (Scalar::Uint, Value::Number(n)) => {
                let u = n.as_u64().ok_or_else(|| format!("{n} is not a uint"))?;
                json!(u.to_string())
            }
            (Scalar::Addr, Value::String(s)) if is_hex_addr(s) => json!(addrs.to_chain(s)),
            (Scalar::Bytes32, Value::String(s)) => json!(s),
            (Scalar::Bool, Value::Bool(b)) => json!(b),
            (Scalar::Struct(i), Value::Object(o)) => {
                let mut out = Map::new();
                for (f, ft) in &ir.types[i].fields {
                    let x = match o.get(f) {
                        Some(x) => enc(ir, *ft, x, addrs)?,
                        None => match ft {
                            Scalar::Uint => json!("0"),
                            Scalar::Bool => json!(false),
                            Scalar::Bytes32 => json!(
                                "0x0000000000000000000000000000000000000000000000000000000000000000"
                            ),
                            _ => json!(""),
                        },
                    };
                    out.insert(snake(f), x);
                }
                for k in o.keys() {
                    if !ir.types[i].fields.iter().any(|(f, _)| f == k) {
                        return Err(format!("struct has no field {k}"));
                    }
                }
                Value::Object(out)
            }
            (t, v) => return Err(format!("{v} is not a {t}")),
        })
    }
    fn key(t: Scalar, k: &str, addrs: &mut Addrs) -> Result<Vec<u8>, String> {
        match t {
            Scalar::Uint => {
                let ok = !k.is_empty()
                    && k.bytes().all(|b| b.is_ascii_digit())
                    && (k == "0" || !k.starts_with('0'));
                let u: u128 = if ok { k.parse().map_err(|_| "key")? } else { 0 };
                if !ok {
                    return Err(format!("key {k:?} is not a canonical uint"));
                }
                Ok(cosmwasm_std::Uint256::from(u).to_be_bytes().to_vec())
            }
            Scalar::Addr if is_hex_addr(k) => Ok(addrs.to_chain(k).into_bytes()),
            Scalar::Addr => Err(format!("key {k:?} is not an address")),
            _ => Ok(k.as_bytes().to_vec()),
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn walk(
        ir: &Ir,
        ns: &str,
        keys: &[Scalar],
        vt: Scalar,
        v: &Value,
        prefix: &mut Vec<Vec<u8>>,
        out: &mut Vec<(Vec<u8>, Vec<u8>)>,
        addrs: &mut Addrs,
    ) -> Result<(), String> {
        let Some((kt, rest)) = keys.split_first() else {
            if pflow_tokenmodel::firing::value::is_zero(v) {
                return Ok(());
            }
            let e = enc(ir, vt, v, addrs)?;
            out.push((map_key(ns, prefix), serde_json::to_vec(&e).expect("json")));
            return Ok(());
        };
        let o = v
            .as_object()
            .ok_or_else(|| format!("{ns}: {v} is not a map"))?;
        for (k, inner) in o {
            prefix.push(key(*kt, k, addrs)?);
            walk(ir, ns, rest, vt, inner, prefix, out, addrs)?;
            prefix.pop();
        }
        Ok(())
    }
    let mut out = Vec::new();
    for (id, v) in m {
        let st = ir.state(id).ok_or_else(|| format!("unknown place {id}"))?;
        match &st.ty {
            StateTy::Token | StateTy::Scalar(_) => {
                if pflow_tokenmodel::firing::value::is_zero(v) {
                    continue;
                }
                let e = enc(ir, st.ty.value(), v, addrs)?;
                out.push((
                    id.as_bytes().to_vec(),
                    serde_json::to_vec(&e).expect("json"),
                ));
            }
            StateTy::Map { keys, value } => {
                walk(ir, id, keys, *value, v, &mut Vec::new(), &mut out, addrs)?;
            }
        }
    }
    Ok(out)
}

/// cw-storage-plus's key for a `Map` entry: the namespace and every key
/// but the last length-prefixed, the last raw.
fn map_key(ns: &str, keys: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    let push_len = |out: &mut Vec<u8>, b: &[u8]| {
        out.extend_from_slice(&(b.len() as u16).to_be_bytes());
        out.extend_from_slice(b);
    };
    push_len(&mut out, ns.as_bytes());
    for (i, k) in keys.iter().enumerate() {
        if i + 1 == keys.len() {
            out.extend_from_slice(k);
        } else {
            push_len(&mut out, k);
        }
    }
    out
}

/// Raw storage entries.
pub type Kv = Vec<(Vec<u8>, Vec<u8>)>;

/// The `0x`-keyed object paths a marking holds, for diagnostics.
pub fn describe(m: &Marking) -> String {
    serde_json::to_string(m).unwrap_or_default()
}

/// The genesis arguments as the contract's `InstantiateMsg`.
pub fn instantiate_msg(ir: &Ir, args: &BTreeMap<String, Value>, addrs: &mut Addrs) -> Value {
    let mut o = Map::new();
    for g in &ir.genesis {
        if let Some(v) = args.get(&g.name) {
            o.insert(snake(&g.name), field(ir, Some(g.ty), v, addrs));
        }
    }
    for m in &ir.meta {
        if let Some(v) = args.get(&m.name) {
            o.insert(snake(&m.name), v.clone());
        }
    }
    Value::Object(o)
}
