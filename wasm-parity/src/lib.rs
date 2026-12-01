//! A built `.wasm` contract in cosmwasm-vm as a harness [`Chain`]: what a
//! chain runs, not the native build cw-multi-test links.
//!
//! cosmwasm-vm runs one contract; this crate plays the rest of the chain:
//!
//! - a failed call's writes are reverted (the test instance keeps them):
//!   each execute snapshots storage and restores it on an error, including
//!   one `reply` returns;
//! - a receiver callback's `SubMsg` is answered by the harness's receiver
//!   ([`receiver_answer`], accepting or refusing as the step says), and
//!   the answer is handed to the contract's `reply`, as `wasm` events with
//!   `_contract_address` and `accepted`, or an error;
//! - the querier knows one contract besides this one: the receiver;
//! - the env: the block time the step names, the harness's contract
//!   address, `mock_env`'s chain id.

use std::path::PathBuf;

use cosmwasm_std::testing::{message_info, mock_env};
use cosmwasm_std::{
    Addr, Binary, ContractResult, CosmosMsg, Empty, Env, Event as StdEvent, Order, Reply, Response,
    SubMsgResponse, SubMsgResult, SystemError, SystemResult, Timestamp, WasmMsg, WasmQuery,
};
use cosmwasm_vm::testing::{
    execute, instantiate, mock_instance_with_options, query, reply, MockApi, MockInstanceOptions,
    MockQuerier, MockStorage,
};
use cosmwasm_vm::{Instance, Storage};
use pflow_cosmwasm_harness::bridge::ChainInfo;
use pflow_cosmwasm_harness::chain::{contract_addr, receiver_answer, Chain, Deploy, Event};
use serde_json::{json, Value};

type Vm = Instance<MockApi, MockStorage, MockQuerier>;

/// The repository root.
pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// `target/contracts/<lib>.wasm`, as `make wasm` writes it.
pub fn wasm_of(dir: &str) -> Vec<u8> {
    let toml = std::fs::read_to_string(root().join("generated").join(dir).join("Cargo.toml"))
        .expect("Cargo.toml");
    let pkg = toml
        .lines()
        .find_map(|l| l.strip_prefix("name = \""))
        .and_then(|l| l.strip_suffix('"'))
        .expect("a package name");
    let p = root()
        .join("target/contracts")
        .join(format!("{}.wasm", pkg.replace('-', "_")));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e} (run `make wasm` first)", p.display()))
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

fn events(es: &[StdEvent]) -> Vec<Event> {
    es.iter()
        .map(|e| {
            (
                format!("wasm-{}", e.ty),
                e.attributes
                    .iter()
                    .map(|a| (a.key.clone(), a.value.clone()))
                    .collect(),
            )
        })
        .collect()
}

/// The contract in cosmwasm-vm.
pub struct VmChain {
    vm: Vm,
    receiver: Option<String>,
    genesis: Vec<Event>,
}

impl VmChain {
    fn env(time: u64) -> Env {
        let mut env = mock_env();
        env.block.time = Timestamp::from_seconds(time);
        env.contract.address = Addr::unchecked(contract_addr());
        env
    }

    pub fn new(wasm: &[u8], d: &Deploy) -> Self {
        let mut vm = mock_instance_with_options(
            wasm,
            MockInstanceOptions {
                gas_limit: 1_000_000_000_000_000,
                ..Default::default()
            },
        );
        let receiver = d.receiver.clone();
        let known = receiver.clone();
        vm.with_querier(|q| {
            q.update_wasm(move |w| match w {
                WasmQuery::ContractInfo { contract_addr } if Some(contract_addr) == known.as_ref() => {
                    let info = json!({"code_id": 2, "creator": contract_addr, "admin": null, "pinned": false, "ibc_port": null, "ibc2_port": null});
                    SystemResult::Ok(ContractResult::Ok(Binary::from(
                        serde_json::to_vec(&info).expect("json"),
                    )))
                }
                WasmQuery::ContractInfo { contract_addr } => SystemResult::Err(SystemError::NoSuchContract {
                    addr: contract_addr.clone(),
                }),
                _ => SystemResult::Err(SystemError::UnsupportedRequest {
                    kind: "wasm".into(),
                }),
            });
            Ok(())
        })
        .expect("querier");
        let deployer = cosmwasm_std::testing::MockApi::default().addr_make("deployer");
        let r: ContractResult<Response<Empty>> = instantiate(
            &mut vm,
            Self::env(0),
            message_info(&deployer, &[]),
            d.init.clone(),
        );
        let r = r
            .into_result()
            .unwrap_or_else(|e| panic!("instantiate {}: {e}", d.init));
        VmChain {
            vm,
            receiver,
            genesis: events(&r.events),
        }
    }
}

impl Chain for VmChain {
    fn info(&self) -> ChainInfo {
        ChainInfo {
            chain_id: mock_env().block.chain_id,
            contract: contract_addr(),
            receiver: self.receiver.clone(),
        }
    }

    fn execute(
        &mut self,
        sender: &str,
        msg: &Value,
        time: u64,
        receiver_accepts: Option<bool>,
    ) -> Result<Vec<Event>, String> {
        let snap = dump(&mut self.vm);
        let r: ContractResult<Response<Empty>> = execute(
            &mut self.vm,
            Self::env(time),
            message_info(&Addr::unchecked(sender), &[]),
            msg.clone(),
        );
        let r = match r.into_result() {
            Ok(r) => r,
            Err(e) => {
                restore(&mut self.vm, &snap);
                return Err(e);
            }
        };
        let mut out = events(&r.events);
        for sub in &r.messages {
            let CosmosMsg::Wasm(WasmMsg::Execute {
                contract_addr,
                msg: hook,
                ..
            }) = &sub.msg
            else {
                restore(&mut self.vm, &snap);
                return Err(format!("unexpected submessage {:?}", sub.msg));
            };
            if Some(contract_addr) != self.receiver.as_ref() {
                restore(&mut self.vm, &snap);
                return Err(format!(
                    "a submessage to {contract_addr}, which is no contract"
                ));
            }
            let hook: Value = serde_json::from_slice(hook.as_slice()).expect("hook JSON");
            #[allow(deprecated)]
            let result = match receiver_answer(&hook, receiver_accepts == Some(true)) {
                Ok(name) => SubMsgResult::Ok(SubMsgResponse {
                    events: vec![StdEvent::new("wasm")
                        .add_attribute("_contract_address", contract_addr)
                        .add_attribute("accepted", name)],
                    data: None,
                    msg_responses: vec![],
                }),
                Err(e) => SubMsgResult::Err(e),
            };
            let rr: ContractResult<Response<Empty>> = reply(
                &mut self.vm,
                Self::env(time),
                Reply {
                    id: sub.id,
                    payload: sub.payload.clone(),
                    gas_used: 0,
                    result,
                },
            );
            match rr.into_result() {
                Ok(r) => out.extend(events(&r.events)),
                Err(e) => {
                    restore(&mut self.vm, &snap);
                    return Err(e);
                }
            }
        }
        Ok(out)
    }

    fn try_query(&mut self, msg: &Value) -> Result<Value, String> {
        let bin = query(&mut self.vm, Self::env(0), msg.clone()).into_result()?;
        serde_json::from_slice(bin.as_slice()).map_err(|e| e.to_string())
    }

    fn genesis_events(&self) -> Vec<Event> {
        self.genesis.clone()
    }

    fn write_storage(&mut self, kv: &[(Vec<u8>, Vec<u8>)]) {
        self.vm
            .with_storage(|s| {
                for (k, v) in kv {
                    s.set(k, v).0?;
                }
                Ok(())
            })
            .expect("storage write");
    }

    fn remove_storage(&mut self, keys: &[Vec<u8>]) {
        self.vm
            .with_storage(|s| {
                for k in keys {
                    s.remove(k).0?;
                }
                Ok(())
            })
            .expect("storage remove");
    }
}
