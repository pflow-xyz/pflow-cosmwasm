//! The parity walks again, against the `.wasm` files `make wasm` builds
//! (after the wasm-opt lowering, the bytes cosmwasm-check passed), executed
//! in cosmwasm-vm: what a chain would run, not the native build the
//! cw-multi-test tests link.
//!
//! cosmwasm-vm's test instance keeps a failed call's writes; a chain reverts
//! the transaction. So each execute snapshots the instance's storage and
//! restores it when the contract returns an error.
//!
//! `#[ignore]`d because it needs the wasm built first: `make wasm-parity`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use cosmwasm_std::testing::{message_info, mock_env};
use cosmwasm_std::{Addr, ContractResult, Empty, Order, Response};
use cosmwasm_vm::testing::{
    execute, instantiate, mock_instance_with_options, query, MockApi, MockInstanceOptions,
    MockQuerier, MockStorage,
};
use cosmwasm_vm::{Instance, Storage};
use pflow_cosmwasm::parity::{self, parse_reject, Executed, Rejected};
use pflow_cosmwasm::reference::Marking;
use serde_json::{json, Value};

type Vm = Instance<MockApi, MockStorage, MockQuerier>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

struct WasmChain {
    // Queries need &mut on the instance; the harness's marking() and
    // admin() take &self.
    vm: RefCell<Vm>,
}

fn dump(vm: &mut Vm) -> Vec<(Vec<u8>, Vec<u8>)> {
    vm.with_storage(|s| {
        let id = s.scan(None, None, Order::Ascending).0?;
        let mut out = Vec::new();
        while let Some(kv) = s.next(id).0? {
            out.push(kv);
        }
        Ok(out)
    })
    .expect("storage scan")
}

fn restore(vm: &mut Vm, snap: &[(Vec<u8>, Vec<u8>)]) {
    let now = dump(vm);
    vm.with_storage(|s| {
        for (k, _) in &now {
            s.remove(k).0?;
        }
        for (k, v) in snap {
            s.set(k, v).0?;
        }
        Ok(())
    })
    .expect("storage restore");
}

impl WasmChain {
    fn new(wasm: &[u8], admin: &str) -> Self {
        let mut vm = mock_instance_with_options(
            wasm,
            MockInstanceOptions {
                gas_limit: 1_000_000_000_000_000,
                ..Default::default()
            },
        );
        let res: ContractResult<Response<Empty>> = instantiate(
            &mut vm,
            mock_env(),
            message_info(&Addr::unchecked(admin), &[]),
            json!({ "admin": null }),
        );
        res.into_result().expect("instantiate");
        WasmChain {
            vm: RefCell::new(vm),
        }
    }

    fn query(&self, msg: Value) -> Value {
        let bin = query(&mut *self.vm.borrow_mut(), mock_env(), msg)
            .into_result()
            .expect("query");
        serde_json::from_slice(bin.as_slice()).expect("query JSON")
    }
}

impl parity::Chain for WasmChain {
    fn execute(&mut self, caller: &str, msg: Value) -> Result<Executed, Rejected> {
        let vm = self.vm.get_mut();
        let snap = dump(vm);
        let res: ContractResult<Response<Empty>> = execute(
            vm,
            mock_env(),
            message_info(&Addr::unchecked(caller), &[]),
            msg,
        );
        match res.into_result() {
            // The VM reports a contract's own event type; the chain (and
            // cw-multi-test) prefix it with "wasm-".
            Ok(r) => Ok(Executed {
                events: r
                    .events
                    .iter()
                    .map(|e| {
                        let attrs = e
                            .attributes
                            .iter()
                            .map(|a| (a.key.clone(), a.value.clone()));
                        (format!("wasm-{}", e.ty), attrs.collect())
                    })
                    .collect(),
            }),
            Err(e) => {
                restore(vm, &snap);
                Err(match parse_reject(&e) {
                    Some(r) => Rejected::Pflow(r),
                    None => Rejected::Other(e),
                })
            }
        }
    }

    fn marking(&self) -> Marking {
        let v = self.query(json!({ "marking": {} }));
        let mut m = Marking::new();
        for s in v["states"].as_array().expect("states") {
            let mut entries = std::collections::BTreeMap::new();
            for e in s["entries"].as_array().expect("entries") {
                let keys = e["keys"]
                    .as_array()
                    .expect("keys")
                    .iter()
                    .map(|k| k.as_str().expect("key").to_string())
                    .collect();
                entries.insert(keys, e["value"].as_str().expect("value").to_string());
            }
            m.insert(s["state"].as_str().expect("state").to_string(), entries);
        }
        m
    }

    fn admin(&self) -> String {
        let v = self.query(json!({ "model": {} }));
        v["admin"].as_str().expect("admin").to_string()
    }
}

#[test]
#[ignore = "needs the contracts built: make wasm-parity"]
fn every_generated_contract_wasm_matches_pflow() {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root().join("generated"))
        .expect("generated/")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.join("pflow/contract.json").exists())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "no generated contracts");
    for dir in dirs {
        let meta: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("pflow/contract.json")).unwrap(),
        )
        .unwrap();
        let schema = std::fs::read_to_string(dir.join("pflow/schema.json")).unwrap();
        let privileged: Vec<&str> = meta["privileged"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let wasm_path = root()
            .join("target/contracts")
            .join(meta["wasm"].as_str().unwrap());
        let wasm = std::fs::read(&wasm_path)
            .unwrap_or_else(|e| panic!("{}: {e} (run make wasm first)", wasm_path.display()));

        let schema_v: Value = serde_json::from_str(&schema).unwrap();
        let mut focuses: Vec<Option<String>> = vec![None];
        for a in schema_v["actions"].as_array().unwrap() {
            focuses.push(Some(a["id"].as_str().unwrap().to_string()));
        }
        for f in &focuses {
            parity::check(&schema, &privileged, f.as_deref(), |admin| {
                WasmChain::new(&wasm, admin)
            })
            .assert_covered();
        }
        eprintln!(
            "{}: wasm parity OK ({} walks)",
            wasm_path.display(),
            focuses.len()
        );
    }
}
