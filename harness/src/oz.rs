//! The OpenZeppelin-named queries (`pflow_cosmwasm::oz`) against pflow's
//! marking: each answer is computed here from the marking alone, with OZ's
//! semantics (a missing key is zero, the zero address and a token no one
//! owns are OZ's errors), and must be the contract's.
//!
//! Each getter is asked at every key the marking holds for the places it
//! reads, at the zero address, at a stranger, at a token id no one holds
//! and at a role no one has, so both an entry and a missing key are seen.

use std::collections::BTreeSet;

use pflow_cosmwasm::ir::Ir;
use pflow_cosmwasm::oz;
use pflow_tokenmodel::firing::Marking;
use serde_json::{json, Value};

use crate::addr::{Addrs, ZERO};
use crate::chain::Chain;

const ZERO32: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";
const STRANGER: &str = "0x00000000000000000000000000000000000057a7";
const NO_ROLE: &str = "0x00000000000000000000000000000000000000000000000000000000000000ff";

/// `m[place][k0][k1]...`, `None` when absent.
fn at<'a>(m: &'a Marking, place: &str, keys: &[&str]) -> Option<&'a Value> {
    let mut v = m.get(place)?;
    for k in keys {
        v = v.get(*k)?;
    }
    Some(v)
}

fn int(m: &Marking, place: &str, keys: &[&str]) -> u128 {
    match at(m, place, keys) {
        Some(Value::Number(n)) => n.as_u64().map(u128::from).unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn text(m: &Marking, place: &str, keys: &[&str]) -> Option<String> {
    at(m, place, keys)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn flag(m: &Marking, place: &str, keys: &[&str]) -> bool {
    at(m, place, keys).and_then(Value::as_bool).unwrap_or(false)
}

/// The keys at depth `depth` (0: the place's own keys) of `place`.
fn keys_at(m: &Marking, place: &str, depth: usize) -> BTreeSet<String> {
    fn walk(v: &Value, d: usize, out: &mut BTreeSet<String>) {
        let Some(o) = v.as_object() else { return };
        for (k, x) in o {
            if d == 0 {
                out.insert(k.clone());
            } else {
                walk(x, d - 1, out);
            }
        }
    }
    let mut out = BTreeSet::new();
    if let Some(v) = m.get(place) {
        walk(v, depth, &mut out);
    }
    out
}

/// Every address the marking names (as a key or a value), the zero address
/// and a stranger, hex.
fn accounts(m: &Marking) -> BTreeSet<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::String(s) if crate::addr::is_hex_addr(s) => {
                out.insert(s.clone());
            }
            Value::Object(o) => {
                for (k, x) in o {
                    if crate::addr::is_hex_addr(k) {
                        out.insert(k.clone());
                    }
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::from([ZERO.to_string(), STRANGER.to_string()]);
    for v in m.values() {
        walk(v, &mut out);
    }
    out
}

fn ids(m: &Marking, places: &[(&str, usize)]) -> BTreeSet<u64> {
    let mut out = BTreeSet::from([0, 1, 7, 999]);
    for (p, d) in places {
        out.extend(
            keys_at(m, p, *d)
                .iter()
                .filter_map(|k| k.parse::<u64>().ok()),
        );
    }
    out
}

fn roles(m: &Marking) -> BTreeSet<String> {
    let mut out = BTreeSet::from([ZERO32.to_string(), NO_ROLE.to_string()]);
    for p in ["roles", "roleAdmin", "roleMembers", "roleMemberCount"] {
        out.extend(keys_at(m, p, 0));
    }
    out
}

/// What the contract must answer: a value, or an error naming this text.
enum Want {
    Is(Value),
    Fails(String),
}

/// Asks every OZ query of `ir`'s contract over the marking `m`.
pub fn check<C: Chain>(
    ir: &Ir,
    chain: &mut C,
    m: &Marking,
    addrs: &mut Addrs,
) -> Result<(), String> {
    let n = |v: u128| json!(v.to_string());
    let erc721 = ir.state("owners").is_some();
    let accts: Vec<String> = accounts(m).into_iter().collect();
    for z in oz::queries(ir) {
        let mut cases: Vec<(Value, Want)> = Vec::new();
        let addr = |a: &mut Addrs, h: &str| a.to_chain(h);
        match (z.variant.as_str(), z.fields.len()) {
            ("Owner", 0) => cases.push((
                json!({"owner": {}}),
                Want::Is(json!(text(m, "owner", &[])
                    .map(|h| addrs.to_chain(&h))
                    .unwrap_or_default())),
            )),
            ("TotalSupply", 0) => cases.push((
                json!({"total_supply": {}}),
                Want::Is(n(int(m, "totalSupply", &[]))),
            )),
            ("TotalAssets", 0) => cases.push((
                json!({"total_assets": {}}),
                Want::Is(n(int(m, "totalAssets", &[]))),
            )),
            ("BalanceOf", 1) => {
                for h in &accts {
                    let a = addr(addrs, h);
                    let w = if erc721 && h == ZERO && ir.declares("ERC721InvalidOwner") {
                        Want::Fails("ERC721InvalidOwner".into())
                    } else {
                        Want::Is(n(int(m, "balances", &[h])))
                    };
                    let f = if erc721 { "owner" } else { "account" };
                    cases.push((json!({"balance_of": {f: a}}), w));
                }
            }
            ("BalanceOf", 2) => {
                for id in ids(m, &[("balances", 0)]) {
                    for h in &accts {
                        let a = addr(addrs, h);
                        cases.push((
                            json!({"balance_of": {"account": a, "id": id.to_string()}}),
                            Want::Is(n(int(m, "balances", &[&id.to_string(), h]))),
                        ));
                    }
                }
            }
            ("BalanceOfBatch", _) => {
                let ids: Vec<u64> = ids(m, &[("balances", 0)]).into_iter().collect();
                let pairs: Vec<(String, u64)> = accts
                    .iter()
                    .flat_map(|h| ids.iter().map(move |i| (h.clone(), *i)))
                    .collect();
                let accounts: Vec<String> = pairs.iter().map(|(h, _)| addrs.to_chain(h)).collect();
                let want: Vec<Value> = pairs
                    .iter()
                    .map(|(h, i)| n(int(m, "balances", &[&i.to_string(), h])))
                    .collect();
                let idv: Vec<String> = pairs.iter().map(|(_, i)| i.to_string()).collect();
                cases.push((
                    json!({"balance_of_batch": {"accounts": accounts, "ids": idv}}),
                    Want::Is(json!(want)),
                ));
                cases.push((
                    json!({"balance_of_batch": {"accounts": [addrs.to_chain(STRANGER)], "ids": ["1", "2"]}}),
                    Want::Fails(if ir.declares("ERC1155InvalidArrayLength") {
                        "ERC1155InvalidArrayLength".into()
                    } else {
                        "differ in length".into()
                    }),
                ));
            }
            ("TotalSupply", 1) => {
                for id in ids(m, &[("tokenSupply", 0)]) {
                    cases.push((
                        json!({"total_supply": {"id": id.to_string()}}),
                        Want::Is(n(int(m, "tokenSupply", &[&id.to_string()]))),
                    ));
                }
            }
            ("Allowance", _) => {
                for o in &accts {
                    for s in &accts {
                        let (a, b) = (addr(addrs, o), addr(addrs, s));
                        cases.push((
                            json!({"allowance": {"owner": a, "spender": b}}),
                            Want::Is(n(int(m, "allowances", &[o, s]))),
                        ));
                    }
                }
            }
            ("OwnerOf", _) | ("GetApproved", _) => {
                let (q, place) = if z.variant == "OwnerOf" {
                    ("owner_of", "owners")
                } else {
                    ("get_approved", "tokenApprovals")
                };
                for id in ids(m, &[("owners", 0)]) {
                    let k = id.to_string();
                    let w = if text(m, "owners", &[&k]).is_none()
                        && ir.declares("ERC721NonexistentToken")
                    {
                        Want::Fails("ERC721NonexistentToken".into())
                    } else {
                        Want::Is(json!(text(m, place, &[&k])
                            .map(|h| addrs.to_chain(&h))
                            .unwrap_or_default()))
                    };
                    cases.push((json!({q: {"token_id": k}}), w));
                }
            }
            ("IsApprovedForAll", _) => {
                let who = &z.fields[0].0;
                for o in &accts {
                    for p in &accts {
                        let (a, b) = (addr(addrs, o), addr(addrs, p));
                        cases.push((
                            json!({"is_approved_for_all": {who.as_str(): a, "operator": b}}),
                            Want::Is(json!(flag(m, "operatorApprovals", &[o, p]))),
                        ));
                    }
                }
            }
            ("HasRole", _) => {
                for r in roles(m) {
                    for h in &accts {
                        let a = addr(addrs, h);
                        cases.push((
                            json!({"has_role": {"role": r, "account": a}}),
                            Want::Is(json!(flag(m, "roles", &[&r, h]))),
                        ));
                    }
                }
            }
            ("GetRoleAdmin", _) => {
                for r in roles(m) {
                    let w = text(m, "roleAdmin", &[&r]).unwrap_or_else(|| ZERO32.to_string());
                    cases.push((json!({"get_role_admin": {"role": r}}), Want::Is(json!(w))));
                }
            }
            ("GetRoleMemberCount", _) => {
                for r in roles(m) {
                    cases.push((
                        json!({"get_role_member_count": {"role": r}}),
                        Want::Is(n(int(m, "roleMemberCount", &[&r]))),
                    ));
                }
            }
            ("GetRoleMember", _) => {
                for r in roles(m) {
                    let count = int(m, "roleMemberCount", &[&r]);
                    for i in 0..=count {
                        let w = if i < count {
                            let h = text(m, "roleMembers", &[&r, &(i + 1).to_string()])
                                .unwrap_or_else(|| ZERO.to_string());
                            Want::Is(json!(addrs.to_chain(&h)))
                        } else {
                            Want::Fails("Panic(0x32)".into())
                        };
                        cases.push((
                            json!({"get_role_member": {"role": r, "index": i.to_string()}}),
                            w,
                        ));
                    }
                }
            }
            ("ConvertToShares", _) => {
                let (ts, ta) = (int(m, "totalSupply", &[]), int(m, "totalAssets", &[]));
                for a in [0u128, 1, 7, 100, 12345] {
                    cases.push((
                        json!({"convert_to_shares": {"assets": a.to_string()}}),
                        Want::Is(n(a * (ts + 1) / (ta + 1))),
                    ));
                }
            }
            ("MaxWithdraw", _) | ("MaxRedeem", _) => {
                let (ts, ta) = (int(m, "totalSupply", &[]), int(m, "totalAssets", &[]));
                for h in &accts {
                    let b = int(m, "balances", &[h]);
                    let (q, v) = if z.variant == "MaxWithdraw" {
                        ("max_withdraw", b * (ta + 1) / (ts + 1))
                    } else {
                        ("max_redeem", b)
                    };
                    let a = addr(addrs, h);
                    cases.push((json!({q: {"owner": a}}), Want::Is(n(v))));
                }
            }
            (v, k) => return Err(format!("OZ query {v} with {k} fields: no oracle here")),
        }
        for (msg, want) in cases {
            match (chain.try_query(&msg), want) {
                (Ok(x), Want::Is(w)) if x == w => {}
                (Err(e), Want::Fails(t)) if e.contains(&t) => {}
                (got, Want::Is(w)) => {
                    return Err(format!("{} {msg}: {got:?}, want {w}", z.signature))
                }
                (got, Want::Fails(t)) => {
                    return Err(format!(
                        "{} {msg}: {got:?}, want the error {t}",
                        z.signature
                    ))
                }
            }
        }
    }
    Ok(())
}
