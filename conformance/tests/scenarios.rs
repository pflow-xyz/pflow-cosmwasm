//! Scripted scenarios no random walk reaches, replayed on pflow's firing
//! rule and on the contract with the walks' checks after every step
//! (`pflow_cosmwasm_harness::parity::replay`).
//!
//! AccessControlEnumerable's swap-and-pop: revoking (or renouncing) a member
//! that is not the last moves the last one into its slot, as OpenZeppelin's
//! `EnumerableSet.remove` does. The walks only ever revoke the last member;
//! this is pflow-rs's own scenario (`tests/standards.rs`,
//! `enumerable_roles_swap_and_pop`), with address(0) as a member too.

use cosmwasm_std::Empty;
use cw_multi_test::{Contract, ContractWrapper};
use pflow_cosmwasm_harness::chain::{Deploy, MultiTest};
use pflow_cosmwasm_harness::parity::replay;
use pflow_tokenmodel::firing::Bindings;
use pflow_tokenmodel::standards::walk::{ADMIN, B, C, ZERO};
use serde_json::{json, Value};

const ADMIN_ROLE: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";
const SCHEMA: &str =
    include_str!("../../generated/pflow-accesscontrolenumerable/pflow/schema.json");

fn code() -> Box<dyn Contract<Empty>> {
    Box::new(ContractWrapper::new(
        pflow_accesscontrolenumerable::contract::execute,
        pflow_accesscontrolenumerable::contract::instantiate,
        pflow_accesscontrolenumerable::contract::query,
    ))
}

fn bind(pairs: &[(&str, Value)]) -> Bindings {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn grant(account: &str, index: i64) -> (String, Bindings) {
    (
        "grantRole".into(),
        bind(&[
            ("caller", json!(ADMIN)),
            ("role", json!(ADMIN_ROLE)),
            ("account", json!(account)),
            ("index", json!(index)),
        ]),
    )
}

fn revoke(account: &str, index: i64, count: i64, moved: &str) -> (String, Bindings) {
    (
        "revokeRole".into(),
        bind(&[
            ("caller", json!(ADMIN)),
            ("role", json!(ADMIN_ROLE)),
            ("account", json!(account)),
            ("index", json!(index)),
            ("count", json!(count)),
            ("moved", json!(moved)),
            ("shift", json!(count - index)),
        ]),
    )
}

fn renounce(account: &str, index: i64, count: i64, moved: &str) -> (String, Bindings) {
    (
        "renounceRole".into(),
        bind(&[
            ("caller", json!(account)),
            ("role", json!(ADMIN_ROLE)),
            ("callerConfirmation", json!(account)),
            ("index", json!(index)),
            ("count", json!(count)),
            ("moved", json!(moved)),
            ("shift", json!(count - index)),
        ]),
    )
}

#[test]
fn enumerable_roles_swap_and_pop() {
    let script = vec![
        grant(B, 3), // refused: the next slot is 2
        grant(B, 2),
        grant(C, 3),
        revoke(B, 2, 3, B), // refused: the last member, C, is what moves
        revoke(B, 2, 3, C), // C moves into slot 2
        revoke(C, 2, 2, ZERO),
        grant(B, 2),
        grant(ZERO, 3), // address(0) is a member like any other
        revoke(B, 2, 3, ZERO),
        revoke(ZERO, 2, 2, ZERO),
        grant(B, 2),
        grant(C, 3),
        renounce(B, 2, 3, C), // renouncing swaps too
        renounce(C, 2, 2, ZERO),
    ];
    let r = replay(SCHEMA, &|d: &Deploy| MultiTest::new(code(), d), &script);
    eprintln!("{}", r.summary());
    let fired = |a: &str| r.per_action.get(a).map_or(0, |t| t.fired);
    assert_eq!(
        (
            fired("grantRole"),
            fired("revokeRole"),
            fired("renounceRole")
        ),
        (6, 4, 2)
    );
}
