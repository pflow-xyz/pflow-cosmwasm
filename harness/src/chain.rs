//! A deployed contract the harness drives: in cw-multi-test
//! ([`MultiTest`]) here, in cosmwasm-vm in `wasm-parity/`.

use cosmwasm_std::testing::MockApi;
use cosmwasm_std::{
    Addr, Api, Binary, Deps, DepsMut, Empty, Env, MessageInfo, Response, StdError, StdResult,
    Storage, Timestamp,
};
use cw_multi_test::{
    AddressGenerator, App, AppBuilder, Contract, ContractWrapper, Executor, WasmKeeper,
};
use serde_json::Value;

use crate::bridge::ChainInfo;

/// An event as the chain reports it: `wasm-<type>` and its attributes.
pub type Event = (String, Vec<(String, String)>);

/// How to deploy a contract.
#[derive(Debug, Clone)]
pub struct Deploy {
    /// The `InstantiateMsg`.
    pub init: Value,
    /// Where a receiver contract (the callback bindings' counterpart)
    /// answers, if anywhere.
    pub receiver: Option<String>,
    /// More receiver contracts, at these accounts (a conformance trace
    /// whose steps call receivers at several accounts).
    pub more_receivers: Vec<String>,
}

impl Deploy {
    pub fn new(init: Value, receiver: Option<String>) -> Deploy {
        Deploy {
            init,
            receiver,
            more_receivers: Vec::new(),
        }
    }

    /// Every receiver account, the first one first.
    pub fn receivers(&self) -> Vec<String> {
        self.receiver
            .iter()
            .chain(&self.more_receivers)
            .cloned()
            .collect()
    }
}

pub trait Chain {
    fn info(&self) -> ChainInfo;
    /// Executes `msg` from `sender` at block time `time`. A receiver
    /// contract the transition calls answers `receiver_accepts` (refuses
    /// when `None`). `Err` is the error text, the transaction reverted.
    fn execute(
        &mut self,
        sender: &str,
        msg: &Value,
        time: u64,
        receiver_accepts: Option<bool>,
    ) -> Result<Vec<Event>, String>;
    fn query(&mut self, msg: &Value) -> Value {
        self.try_query(msg)
            .unwrap_or_else(|e| panic!("query {msg}: {e}"))
    }
    /// A query that may fail (a view's `require`): `Err` is the error text.
    fn try_query(&mut self, msg: &Value) -> Result<Value, String>;
    /// The events the deployment emitted.
    fn genesis_events(&self) -> Vec<Event>;
    /// Writes raw entries into the contract's storage.
    fn write_storage(&mut self, kv: &[(Vec<u8>, Vec<u8>)]);
    /// Removes raw entries from the contract's storage.
    fn remove_storage(&mut self, keys: &[Vec<u8>]);
}

/// The contract's address in every harness chain.
pub fn contract_addr() -> String {
    MockApi::default().addr_make("pflow-contract").into_string()
}

/// The receiver hooks: the `ReceiverMsg` variant, the hook's name.
pub const HOOKS: &[(&str, &str)] = &[
    ("on_erc721_received", "onERC721Received"),
    ("on_erc1155_received", "onERC1155Received"),
    ("on_erc1155_batch_received", "onERC1155BatchReceived"),
    ("on_transfer_received", "onTransferReceived"),
    ("on_approval_received", "onApprovalReceived"),
];

/// The storage key of the receiver's answer.
pub const ACCEPT_KEY: &[u8] = b"accept";

/// The receiver contract's answer to a hook message: accepted (the
/// `accepted` attribute naming the hook) or refused.
pub fn receiver_answer(msg: &Value, accept: bool) -> Result<String, String> {
    let variant = msg
        .as_object()
        .and_then(|o| o.keys().next())
        .ok_or("not a ReceiverMsg")?;
    let hook = HOOKS
        .iter()
        .find(|(v, _)| v == variant)
        .map(|(_, h)| h.to_string())
        .ok_or_else(|| format!("unknown hook {variant}"))?;
    if accept {
        Ok(hook)
    } else {
        Err(format!("receiver refuses {hook}"))
    }
}

fn receiver_execute(
    deps: DepsMut,
    _env: Env,
    _info: MessageInfo,
    msg: Value,
) -> StdResult<Response> {
    let accept = deps.storage.get(ACCEPT_KEY).as_deref() == Some(b"true");
    match receiver_answer(&msg, accept) {
        Ok(hook) => Ok(Response::new().add_attribute("accepted", hook)),
        Err(e) => Err(StdError::msg(e)),
    }
}

fn receiver_instantiate(_d: DepsMut, _e: Env, _i: MessageInfo, _m: Value) -> StdResult<Response> {
    Ok(Response::new())
}

fn receiver_query(_d: Deps, _e: Env, _m: Value) -> StdResult<Binary> {
    Ok(Binary::default())
}

/// A receiver: accepts every hook iff its storage says so.
pub fn receiver_code() -> Box<dyn Contract<Empty>> {
    Box::new(ContractWrapper::new(
        receiver_execute,
        receiver_instantiate,
        receiver_query,
    ))
}

/// Instance 0 is the contract, instance 1 the receiver (then the others).
struct Addresses {
    receivers: Vec<String>,
}

impl AddressGenerator for Addresses {
    fn contract_address(
        &self,
        _api: &dyn Api,
        _storage: &mut dyn Storage,
        _code_id: u64,
        instance_id: u64,
    ) -> StdResult<Addr> {
        Ok(
            match (
                instance_id,
                self.receivers.get((instance_id as usize).wrapping_sub(1)),
            ) {
                (0, _) => Addr::unchecked(contract_addr()),
                (_, Some(r)) => Addr::unchecked(r),
                _ => Addr::unchecked(
                    MockApi::default().addr_make(&format!("instance-{instance_id}")),
                ),
            },
        )
    }
}

/// The contract in cw-multi-test.
pub struct MultiTest {
    pub app: App,
    pub addr: Addr,
    pub receiver: Option<Addr>,
    /// Every receiver contract, the first one first.
    pub receivers: Vec<Addr>,
    pub genesis: Vec<Event>,
}

/// cw-multi-test's events as `(type, attributes)`.
pub fn events_of(events: &[cosmwasm_std::Event]) -> Vec<Event> {
    events
        .iter()
        .map(|e| {
            (
                e.ty.clone(),
                e.attributes
                    .iter()
                    .map(|a| (a.key.clone(), a.value.clone()))
                    .collect(),
            )
        })
        .collect()
}

impl MultiTest {
    pub fn new(code: Box<dyn Contract<Empty>>, d: &Deploy) -> Self {
        let wasm = WasmKeeper::new().with_address_generator(Addresses {
            receivers: d.receivers(),
        });
        let mut app = AppBuilder::default().with_wasm(wasm).build(|_, _, _| {});
        let code_id = app.store_code(code);
        let deployer = Addr::unchecked(MockApi::default().addr_make("deployer"));
        let r = app
            .execute(
                deployer.clone(),
                cosmwasm_std::WasmMsg::Instantiate {
                    admin: None,
                    code_id,
                    msg: cosmwasm_std::to_json_binary(&d.init).expect("json"),
                    funds: vec![],
                    label: "pflow".into(),
                }
                .into(),
            )
            .unwrap_or_else(|e| panic!("instantiate {}: {e:#}", d.init));
        let genesis = events_of(&r.events);
        let addr = Addr::unchecked(contract_addr());
        let mut receivers = Vec::new();
        for r in d.receivers() {
            let rc = app.store_code(receiver_code());
            let a = app
                .instantiate_contract(rc, deployer.clone(), &Value::Null, &[], "receiver", None)
                .expect("receiver");
            assert_eq!(a.as_str(), r);
            receivers.push(a);
        }
        MultiTest {
            app,
            addr,
            receiver: receivers.first().cloned(),
            receivers,
            genesis,
        }
    }
}

impl Chain for MultiTest {
    fn info(&self) -> ChainInfo {
        ChainInfo {
            chain_id: self.app.block_info().chain_id,
            contract: self.addr.to_string(),
            receiver: self.receiver.as_ref().map(Addr::to_string),
        }
    }

    fn execute(
        &mut self,
        sender: &str,
        msg: &Value,
        time: u64,
        receiver_accepts: Option<bool>,
    ) -> Result<Vec<Event>, String> {
        self.app
            .update_block(|b| b.time = Timestamp::from_seconds(time));
        for r in self.receivers.clone() {
            let v: &[u8] = if receiver_accepts == Some(true) {
                b"true"
            } else {
                b"false"
            };
            self.app.contract_storage_mut(&r).set(ACCEPT_KEY, v);
        }
        match self
            .app
            .execute_contract(Addr::unchecked(sender), self.addr.clone(), msg, &[])
        {
            Ok(r) => Ok(events_of(&r.events)),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    fn try_query(&mut self, msg: &Value) -> Result<Value, String> {
        self.app
            .wrap()
            .query_wasm_smart(&self.addr, msg)
            .map_err(|e| format!("{e:#}"))
    }

    fn genesis_events(&self) -> Vec<Event> {
        self.genesis.clone()
    }

    fn write_storage(&mut self, kv: &[(Vec<u8>, Vec<u8>)]) {
        let addr = self.addr.clone();
        let mut st = self.app.contract_storage_mut(&addr);
        for (k, v) in kv {
            st.set(k, v);
        }
    }

    fn remove_storage(&mut self, keys: &[Vec<u8>]) {
        let addr = self.addr.clone();
        let mut st = self.app.contract_storage_mut(&addr);
        for k in keys {
            st.remove(k);
        }
    }
}
