//! The contract a schema describes, resolved once: typed states, and per
//! transition its parameters, access rule, declared bindings, guard clauses
//! and arc effects.
//!
//! [`crate::codegen`] writes Rust from this; the harness fires the same
//! transitions through `pflow_tokenmodel::firing` (pflow-rs's one firing
//! rule) and requires the contract to agree.

use std::collections::BTreeMap;

use pflow_tokenmodel::acl::{self, Access as AclAccess};
use pflow_tokenmodel::schema::BindingSource;
use pflow_tokenmodel::{ArcType, Schema};

use crate::guard::{self, Node};
use crate::types::{parse_scalar, parse_state_type, Scalar, StateTy};
use crate::Error;

/// The largest value any pflow implementation holds: CEL's integer.
pub const INT64_MAX: u128 = i64::MAX as u128;

#[derive(Debug, Clone)]
pub struct StateIr {
    pub id: String,
    pub ty: StateTy,
    pub exported: bool,
    /// A token place's capacity; 0 is unbounded.
    pub capacity: u128,
    /// The schema's initial value, `$param`s not yet substituted.
    pub initial: Option<serde_json::Value>,
}

/// Where a key or a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    /// `caller`: the message sender.
    Caller,
    /// A message parameter.
    Param(String),
    /// An integer literal (`:value 1`).
    Lit(u128),
    /// `true` / `false`.
    BoolLit(bool),
    /// `address(0)`.
    Zero,
}

/// What one arc does when its transition fires.
#[derive(Debug, Clone)]
pub enum Effect {
    /// Token place: input arc. `Normal` consumes `weight`, `Read` needs
    /// `weight`, `Inhibitor` needs fewer than `weight`.
    TokenIn {
        place: String,
        weight: u128,
        kind: ArcType,
    },
    /// Token place: output arc, adds `weight`.
    TokenOut { place: String, weight: u128 },
    /// Numeric data: subtract (input arc; going below zero rejects).
    Sub {
        state: String,
        keys: Vec<Operand>,
        value: Operand,
        batch: bool,
    },
    /// Numeric data: add (output arc; leaving int64 rejects).
    Add {
        state: String,
        keys: Vec<Operand>,
        value: Operand,
        batch: bool,
    },
    /// Address/bytes32/bool/struct data, input arc: reset to the zero value.
    Clear {
        state: String,
        keys: Vec<Operand>,
        batch: bool,
    },
    /// Address/bytes32/bool/struct data, output arc: store the value.
    Set {
        state: String,
        keys: Vec<Operand>,
        value: Operand,
        batch: bool,
    },
}

impl Effect {
    pub fn state(&self) -> &str {
        match self {
            Effect::TokenIn { place, .. } | Effect::TokenOut { place, .. } => place,
            Effect::Sub { state, .. }
            | Effect::Add { state, .. }
            | Effect::Clear { state, .. }
            | Effect::Set { state, .. } => state,
        }
    }

    pub fn keys(&self) -> &[Operand] {
        match self {
            Effect::Sub { keys, .. }
            | Effect::Add { keys, .. }
            | Effect::Clear { keys, .. }
            | Effect::Set { keys, .. } => keys,
            _ => &[],
        }
    }

    pub fn value(&self) -> Option<&Operand> {
        match self {
            Effect::Sub { value, .. } | Effect::Add { value, .. } | Effect::Set { value, .. } => {
                Some(value)
            }
            _ => None,
        }
    }

    pub fn batch(&self) -> bool {
        matches!(
            self,
            Effect::Sub { batch: true, .. }
                | Effect::Add { batch: true, .. }
                | Effect::Clear { batch: true, .. }
                | Effect::Set { batch: true, .. }
        )
    }
}

/// What an event attribute carries: an operand, or an expression over the
/// input marking (`owner = owners[tokenId]`), read before the effect.
#[derive(Debug, Clone)]
pub enum EventSrc {
    Op(Operand),
    Expr(Node, Scalar),
}

#[derive(Debug, Clone)]
pub struct Param {
    /// The schema's name (`tokenId`).
    pub name: String,
    pub ty: Scalar,
}

/// A custom error the schema declares (`Schema.errors`): its id and its
/// parameters `(name, Solidity type)` in order.
#[derive(Debug, Clone)]
pub struct ErrorIr {
    pub id: String,
    pub params: Vec<(String, String)>,
}

/// The custom error a false guard clause (or a view's `require`) reverts
/// with (`Action.errors`): the error and its arguments, each an expression
/// over the input marking and the bindings, with its type.
#[derive(Debug, Clone)]
pub struct ClauseErr {
    pub error: String,
    /// `(the error parameter's name, the argument, its type)`.
    pub args: Vec<(String, Node, Scalar)>,
}

/// An event emission beyond a transition's own (`Action.emits`), or at
/// deployment (`Schema.genesis_events`): each attribute an expression over
/// the input marking and the bindings, emitted iff `when` holds.
#[derive(Debug, Clone)]
pub struct EmitIr {
    pub event: String,
    /// `(attribute, expression, type)` in the declared event's order.
    pub attrs: Vec<(String, Node, Scalar)>,
    pub when: Option<Node>,
}

/// A deployment parameter that is no state's value: metadata only the
/// declared views return (ERC-20 `name`, `decimals`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaParam {
    pub name: String,
    /// `string` or `uint8`.
    pub ty: String,
}

/// What a declared view (`Schema.views`) returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewValue {
    /// `$name`: a metadata parameter.
    Meta(String),
    /// `concat($base, id)`: OpenZeppelin's `tokenURI` rule, the base and
    /// the decimal id, or `""` when the base is empty.
    Uri { base: String, id: String },
}

/// A declared read-only function: a `QueryMsg` variant.
#[derive(Debug, Clone)]
pub struct ViewIr {
    pub name: String,
    pub params: Vec<Param>,
    /// The Solidity return type (`string`, `uint8`).
    pub returns: String,
    pub value: ViewValue,
    /// Must hold over the marking and the parameters, else `error`.
    pub require: Option<Node>,
    pub require_text: String,
    pub error: Option<ClauseErr>,
}

/// An action's access modifier (`Action.access`), checked before the guard.
#[derive(Debug, Clone)]
pub enum Access {
    Anyone,
    /// `onlyOwner`: `caller == owner`, else `OwnableUnauthorizedAccount`.
    Owner,
    /// `onlyRole(R)`: `roles[R][caller]`, else
    /// `AccessControlUnauthorizedAccount`. The node is `R` desugared (a
    /// bytes32 expression); the string is `R` as written.
    Role(Node, String),
}

impl Access {
    pub fn modifier(&self) -> Option<&'static str> {
        match self {
            Access::Anyone => None,
            Access::Owner => Some("onlyOwner"),
            Access::Role(..) => Some("onlyRole"),
        }
    }
}

/// A receiver hook a callback binding calls, with its arguments in order.
#[derive(Debug, Clone)]
pub struct Hook {
    /// The Solidity hook's name (`onERC721Received`): the receiver message
    /// is `{"on_erc721_received": {...}}`, and an accepting receiver answers
    /// with an `accepted` attribute holding this name.
    pub name: String,
    /// (field name, what the transition passes) in the hook's order.
    pub args: Vec<(String, HookArg)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookArg {
    Caller,
    Param(String),
    /// `address(0)`, or an address the transition does not bind.
    Zero,
    /// The opaque `data` argument: not in the net, always empty here.
    Data,
}

/// How the contract obtains a declared binding (`Action.bindings`): it is
/// never a message field, the contract computes or checks it itself.
#[derive(Debug, Clone)]
pub enum Source {
    /// `clock`: `env.block.time.seconds()`.
    Clock,
    /// `view` ERC-4626 `maxWithdraw(owner)`: `balances[owner] *
    /// (totalAssets + 1) / (totalSupply + 1)` (OZ `_convertToAssets`,
    /// floor, decimals offset 0).
    MaxWithdraw {
        owner: String,
        balances: String,
        total_assets: String,
        total_supply: String,
    },
    /// `view` ERC-4626 `maxRedeem(owner)`: `balances[owner]`.
    MaxRedeem { owner: String, balances: String },
    /// `view` ERC-5725 `vestedPayout(tokenId)` at block time over
    /// `schedules[tokenId]`.
    Vested { schedules: String, token: String },
    /// `signature` ERC-2612: the address whose secp256k1 key signed the
    /// EIP-712 digest of `Permit(owner, spender, value, nonces[owner],
    /// deadline)`, or `address(0)` (Solidity's `ecrecover`). The message
    /// carries `pubkey` and `signature`; the binding is an address.
    Permit {
        owner: String,
        spender: String,
        value: String,
        deadline: String,
        nonces: String,
    },
    /// `callback`: a `SubMsg` to `receiver`'s hook, accepted iff it answers
    /// with the hook's name. `eoa_accepts`: a receiver that is not a
    /// contract accepts (ERC-721/1155) rather than refuses (ERC-1363).
    Callback {
        receiver: String,
        eoa_accepts: bool,
        hook: Hook,
    },
    /// `verifier`: a stub verifier over the message's `proof` and these
    /// public inputs (see the generated `verify_proof`).
    Verifier { inputs: Vec<String> },
}

#[derive(Debug, Clone)]
pub struct BindingIr {
    pub name: String,
    pub ty: Scalar,
    pub source: Source,
    /// The schema's `call`, for documentation.
    pub call: String,
}

#[derive(Debug, Clone)]
pub struct ActionIr {
    pub id: String,
    /// Event name: the schema's `event_id`, else the id capitalised.
    pub event: String,
    /// The event's attributes from `event_bindings`, in the declared
    /// event's parameter order; `None` when the schema gives none (then the
    /// event carries `caller` and every parameter).
    pub event_attrs: Option<Vec<(String, EventSrc)>>,
    pub guard: String,
    /// The top-level `&&` conjuncts of the guard as written, desugared
    /// (`hasRole`, `getRoleAdmin`, role names); their text as written.
    pub clauses: Vec<Node>,
    pub clause_texts: Vec<String>,
    /// Per clause, the custom error a false clause reverts with
    /// (`Action.errors`), when the standard mandates one.
    pub clause_errors: Vec<Option<ClauseErr>>,
    /// Events after the transition's own (`Action.emits`).
    pub emits: Vec<EmitIr>,
    pub params: Vec<Param>,
    /// Inputs first, then outputs, each in schema order: the order the
    /// contract applies them.
    pub effects: Vec<Effect>,
    pub access: Access,
    pub bindings: Vec<BindingIr>,
    /// Parameters a client may leave out, `true` then: `isApproved` when
    /// only a value-less bool arc reads it (`firing::arc_value_name`: the
    /// binding when the transaction gives it, else the literal `true`).
    pub default_true: Vec<String>,
}

impl ActionIr {
    pub fn binding(&self, name: &str) -> Option<&BindingIr> {
        self.bindings.iter().find(|b| b.name == name)
    }

    /// The callback binding, and the index of the clause it is.
    pub fn callback(&self) -> Option<(&BindingIr, usize)> {
        let b = self
            .bindings
            .iter()
            .find(|b| matches!(b.source, Source::Callback { .. }))?;
        let i = self
            .clauses
            .iter()
            .position(|c| matches!(c, Node::Identifier(n) if *n == b.name))?;
        Some((b, i))
    }
}

#[derive(Debug, Clone)]
pub struct StructIr {
    pub name: String,
    pub fields: Vec<(String, Scalar)>,
}

#[derive(Debug, Clone)]
pub struct Ir {
    pub name: String,
    pub version: String,
    pub cid: String,
    pub states: Vec<StateIr>,
    pub actions: Vec<ActionIr>,
    pub types: Vec<StructIr>,
    /// Deployment parameters: `InstantiateMsg`'s fields.
    pub genesis: Vec<Param>,
    /// Deployment parameters only views read (`string`, `uint8`).
    pub meta: Vec<MetaParam>,
    /// The custom errors the schema declares (`Schema.errors`), in schema
    /// order.
    pub errors: Vec<ErrorIr>,
    /// Declared views (`Schema.views`).
    pub views: Vec<ViewIr>,
    /// ERC-165 interfaces `(name, id)` (`Schema.interfaces`).
    pub interfaces: Vec<(String, String)>,
    /// Events the deployment emits (`Schema.genesis_events`).
    pub genesis_events: Vec<EmitIr>,
}

impl Ir {
    pub fn error(&self, id: &str) -> Option<&ErrorIr> {
        self.errors.iter().find(|e| e.id == id)
    }

    /// Whether the schema declares the custom error `id`.
    pub fn declares(&self, id: &str) -> bool {
        self.error(id).is_some()
    }
}

impl Ir {
    pub fn state(&self, id: &str) -> Option<&StateIr> {
        self.states.iter().find(|s| s.id == id)
    }

    pub fn action(&self, id: &str) -> Option<&ActionIr> {
        self.actions.iter().find(|a| a.id == id)
    }
}

/// The parameter order go-pflow's Solidity backend uses (`formatParams`);
/// anything else follows alphabetically.
const PARAM_ORDER: &[&str] = &[
    "from",
    "to",
    "owner",
    "spender",
    "operator",
    "receiver",
    "beneficiary",
    "id",
    "tokenId",
    "amount",
    "assets",
    "shares",
    "approved",
    "isApproved",
];

/// Name-based fallback for a guard-only parameter with no typing context,
/// as go-pflow's `inferParamType` and pflow-tokenmodel's walk client.
fn infer_by_name(name: &str) -> Scalar {
    match name {
        "from" | "to" | "owner" | "spender" | "operator" | "receiver" | "beneficiary"
        | "caller" | "account" | "user" | "newOwner" | "shareOwner" | "moved"
        | "callerConfirmation" => Scalar::Addr,
        "role" => Scalar::Bytes32,
        "approved" | "isApproved" | "revocable" => Scalar::Bool,
        _ => Scalar::Uint,
    }
}

struct Typer<'a> {
    states: &'a BTreeMap<String, StateIr>,
    types: &'a [StructIr],
    params: BTreeMap<String, Scalar>,
    /// Declared bindings: typed, computed by the contract.
    computed: BTreeMap<String, Scalar>,
    action: String,
}

impl Typer<'_> {
    fn err(&self, m: impl Into<String>) -> Error {
        Error::Type(format!("action {}: {}", self.action, m.into()))
    }

    fn show(&self, t: Scalar) -> String {
        match t {
            Scalar::Struct(i) => self.types[i].name.clone(),
            t => t.to_string(),
        }
    }

    fn bind(&mut self, name: &str, ty: Scalar) -> Result<(), Error> {
        if name == "caller" {
            return if ty == Scalar::Addr {
                Ok(())
            } else {
                Err(self.err(format!("caller used as {}", self.show(ty))))
            };
        }
        if self.states.contains_key(name) {
            return Err(self.err(format!("{name} is a state, used where a parameter is")));
        }
        if let Some(t) = self.computed.get(name) {
            return if *t == ty {
                Ok(())
            } else {
                Err(self.err(format!(
                    "binding {name} is {}, used as {}",
                    self.show(*t),
                    self.show(ty)
                )))
            };
        }
        match self.params.get(name) {
            Some(t) if *t != ty => Err(self.err(format!(
                "parameter {name} used as both {} and {}",
                self.show(*t),
                self.show(ty)
            ))),
            _ => {
                self.params.insert(name.to_string(), ty);
                Ok(())
            }
        }
    }

    fn operand(&mut self, raw: &str, ty: Scalar) -> Result<Operand, Error> {
        if raw == "caller" {
            self.bind(raw, ty)?;
            return Ok(Operand::Caller);
        }
        if raw == "address(0)" {
            if ty != Scalar::Addr {
                return Err(self.err(format!("address(0) where {} is wanted", self.show(ty))));
            }
            return Ok(Operand::Zero);
        }
        if raw == "true" || raw == "false" {
            if ty != Scalar::Bool {
                return Err(self.err(format!("{raw} where {} is wanted", self.show(ty))));
            }
            return Ok(Operand::BoolLit(raw == "true"));
        }
        if let Ok(n) = raw.parse::<u128>() {
            if ty != Scalar::Uint {
                return Err(self.err(format!("literal {raw} where {} is wanted", self.show(ty))));
            }
            if n > INT64_MAX {
                return Err(self.err(format!("literal {raw} leaves int64")));
            }
            return Ok(Operand::Lit(n));
        }
        if self.computed.contains_key(raw) {
            return Err(self.err(format!(
                "binding {raw} is computed by the contract, used as an arc key or value"
            )));
        }
        self.bind(raw, ty)?;
        Ok(Operand::Param(raw.to_string()))
    }

    /// The type of an expression, binding untyped parameters from context
    /// (`want`) where it is known.
    fn ty(&mut self, e: &Node, want: Option<Scalar>) -> Result<Scalar, Error> {
        let te = guard::text(e);
        match e {
            Node::Number(_) => Ok(Scalar::Uint),
            Node::Bool(_) => Ok(Scalar::Bool),
            Node::Str(s) => {
                if is_bytes32(s) {
                    Ok(Scalar::Bytes32)
                } else {
                    Err(self.err(format!("string literal {s:?} is not a bytes32")))
                }
            }
            Node::Call { .. } if guard::is_zero_address(e) => Ok(Scalar::Addr),
            Node::Call { func, args } if func == "len" && args.len() == 1 => {
                let t = self.ty(&args[0], Some(Scalar::Uints))?;
                if t != Scalar::Uints {
                    return Err(self.err(format!("{te}: len() of a {}", self.show(t))));
                }
                Ok(Scalar::Uint)
            }
            Node::Call { func, .. } => {
                Err(self.err(format!("function {func}() is not translated")))
            }
            Node::Identifier(n) if n == "caller" => Ok(Scalar::Addr),
            Node::Identifier(n) => {
                if let Some(st) = self.states.get(n) {
                    return match &st.ty {
                        StateTy::Map { .. } => {
                            Err(self.err(format!("map {n} used without its keys")))
                        }
                        t => Ok(t.value()),
                    };
                }
                if let Some(t) = self.computed.get(n) {
                    return Ok(*t);
                }
                if let Some(t) = self.params.get(n) {
                    return Ok(*t);
                }
                let t = want.unwrap_or_else(|| infer_by_name(n));
                self.bind(n, t)?;
                Ok(t)
            }
            Node::Index { .. } => {
                let (root, keys) =
                    guard::index_chain(e).ok_or_else(|| self.err(format!("cannot index {te}")))?;
                let st = self
                    .states
                    .get(root)
                    .ok_or_else(|| self.err(format!("{root} is not a map state")))?
                    .clone();
                let (kt, vt) = match &st.ty {
                    StateTy::Map { keys, value } => (keys.clone(), *value),
                    _ => return Err(self.err(format!("{root} is not a map"))),
                };
                if keys.len() != kt.len() {
                    return Err(self.err(format!(
                        "{root} takes {} keys, {te} gives {}",
                        kt.len(),
                        keys.len()
                    )));
                }
                for (k, t) in keys.iter().zip(kt) {
                    let got = self.ty(k, Some(t))?;
                    if got != t {
                        return Err(self.err(format!(
                            "key {} of {root} is {}, wants {}",
                            guard::text(k),
                            self.show(got),
                            self.show(t)
                        )));
                    }
                }
                Ok(vt)
            }
            Node::Field { object, field } => {
                let t = self.ty(object, None)?;
                let Scalar::Struct(i) = t else {
                    return Err(self.err(format!("{te}: .{field} of a {}", self.show(t))));
                };
                self.types[i]
                    .fields
                    .iter()
                    .find(|(n, _)| n == field)
                    .map(|(_, t)| *t)
                    .ok_or_else(|| {
                        self.err(format!("{te}: {} has no field {field}", self.types[i].name))
                    })
            }
            Node::Unary { op, operand } if op == "!" => {
                let t = self.ty(operand, Some(Scalar::Bool))?;
                if t != Scalar::Bool {
                    let tx = guard::text(operand);
                    return Err(self.err(format!("!{tx}: {tx} is {}", self.show(t))));
                }
                Ok(Scalar::Bool)
            }
            Node::Unary { op, operand } if op == "-" => {
                let t = self.ty(operand, Some(Scalar::Uint))?;
                if t != Scalar::Uint {
                    return Err(self.err(format!("{te}: negating a {}", self.show(t))));
                }
                Ok(Scalar::Uint)
            }
            Node::Binary { op, left, right } => match op.as_str() {
                "&&" | "||" => {
                    for x in [left, right] {
                        let t = self.ty(x, Some(Scalar::Bool))?;
                        if t != Scalar::Bool {
                            let tx = guard::text(x);
                            return Err(self.err(format!("{tx} is {} in {te}", self.show(t))));
                        }
                    }
                    Ok(Scalar::Bool)
                }
                "+" | "-" | "*" | "/" | "%" => {
                    for x in [left, right] {
                        let t = self.ty(x, Some(Scalar::Uint))?;
                        if t != Scalar::Uint {
                            let tx = guard::text(x);
                            return Err(self.err(format!("{tx} is {} in {te}", self.show(t))));
                        }
                    }
                    Ok(Scalar::Uint)
                }
                o if guard::is_comparison(o) => {
                    // Type the side that carries a type first, so a bare
                    // parameter on the other side takes it.
                    let (l, r) = (left.as_ref(), right.as_ref());
                    let (lt, rt) = if self.is_untyped(l) && !self.is_untyped(r) {
                        let rt = self.ty(r, None)?;
                        (self.ty(l, Some(rt))?, rt)
                    } else {
                        let lt = self.ty(l, None)?;
                        (lt, self.ty(r, Some(lt))?)
                    };
                    if lt != rt {
                        return Err(self.err(format!(
                            "{te} compares {} with {}",
                            self.show(lt),
                            self.show(rt)
                        )));
                    }
                    if matches!(lt, Scalar::Struct(_) | Scalar::Uints) {
                        return Err(self.err(format!("{te} compares {} values", self.show(lt))));
                    }
                    if !matches!(o, "==" | "!=") && lt != Scalar::Uint {
                        return Err(self.err(format!("{te} orders {} values", self.show(lt))));
                    }
                    Ok(Scalar::Bool)
                }
                o => Err(self.err(format!("operator {o} is not translated"))),
            },
            _ => Err(self.err(format!("{te} is not translated"))),
        }
    }

    fn is_untyped(&self, e: &Node) -> bool {
        match e {
            Node::Identifier(n) => {
                n != "caller"
                    && !self.states.contains_key(n)
                    && !self.params.contains_key(n)
                    && !self.computed.contains_key(n)
            }
            _ => false,
        }
    }
}

/// `0x` and 64 hex digits.
pub fn is_bytes32(s: &str) -> bool {
    s.strip_prefix("0x")
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The Solidity receiver hooks a callback binding may call, with their
/// parameter names (EIP-721, EIP-1155, EIP-1363).
const HOOKS: &[(&str, &[&str])] = &[
    ("onERC721Received", &["operator", "from", "tokenId", "data"]),
    (
        "onERC1155Received",
        &["operator", "from", "id", "value", "data"],
    ),
    (
        "onERC1155BatchReceived",
        &["operator", "from", "ids", "values", "data"],
    ),
    ("onTransferReceived", &["operator", "from", "value", "data"]),
    ("onApprovalReceived", &["owner", "value", "data"]),
];

/// Reads a callback binding's `call`: `to.code.length == 0 ||
/// IERC721Receiver(to).onERC721Received(caller, from, tokenId, data) == ...`
/// (an EOA accepts) or `to.code.length > 0 && ...` (it must be a contract).
fn callback_source(call: &str, params: &BTreeMap<String, Scalar>) -> Result<Source, String> {
    let (receiver, rest) = call
        .split_once(".code.length")
        .ok_or("no `<receiver>.code.length` test")?;
    let receiver = receiver.trim().to_string();
    let eoa_accepts = rest.trim_start().starts_with("== 0 ||");
    if !eoa_accepts && !rest.trim_start().starts_with("> 0 &&") {
        return Err("want `.code.length == 0 ||` or `.code.length > 0 &&`".into());
    }
    let at = rest
        .find(").on")
        .ok_or("no `(<receiver>).on<Hook>(` call")?;
    let after = &rest[at + 2..];
    let open = after.find('(').ok_or("hook call has no arguments")?;
    let name = after[..open].to_string();
    let mut depth = 0usize;
    let mut close = None;
    for (i, c) in after.char_indices().skip(open) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close.ok_or("hook call is not closed")?;
    let args: Vec<&str> = after[open + 1..close].split(',').map(str::trim).collect();
    let (_, fields) = HOOKS
        .iter()
        .find(|(h, _)| *h == name)
        .ok_or_else(|| format!("unknown receiver hook {name}"))?;
    if fields.len() != args.len() {
        return Err(format!(
            "{name} takes {} arguments, the call gives {}",
            fields.len(),
            args.len()
        ));
    }
    let args = fields
        .iter()
        .zip(&args)
        .map(|(f, a)| {
            let arg = match *a {
                "caller" => HookArg::Caller,
                "data" | "\"\"" => HookArg::Data,
                "address(0)" => HookArg::Zero,
                p if params.contains_key(p) => HookArg::Param(p.to_string()),
                // ERC-1155 mint's call names `from`, which mint does not
                // bind: the tokens come from address(0).
                _ => HookArg::Zero,
            };
            (f.to_string(), arg)
        })
        .collect();
    if !params.contains_key(&receiver) {
        return Err(format!("receiver {receiver} is not a parameter"));
    }
    Ok(Source::Callback {
        receiver,
        eoa_accepts,
        hook: Hook { name, args },
    })
}

fn binding_source(
    schema: &Schema,
    a: &pflow_tokenmodel::Action,
    b: &pflow_tokenmodel::schema::Binding,
    states: &BTreeMap<String, StateIr>,
    clauses: &[Node],
    params: &BTreeMap<String, Scalar>,
) -> Result<Source, String> {
    let arg_of = |call: &str, f: &str| -> Option<String> {
        let rest = call.strip_prefix(f)?.strip_prefix('(')?;
        Some(rest.split(')').next()?.trim().to_string())
    };
    match b.source {
        BindingSource::Clock => Ok(Source::Clock),
        BindingSource::View
            if b.call.starts_with("maxWithdraw(") || b.call.starts_with("maxRedeem(") =>
        {
            let withdraw = b.call.starts_with("maxWithdraw(");
            let owner = arg_of(&b.call, if withdraw { "maxWithdraw" } else { "maxRedeem" })
                .ok_or("cannot read the owner argument")?;
            // The shares balance: the address-keyed numeric map the
            // transition debits at [owner].
            let balances = schema
                .arcs
                .iter()
                .find(|arc| {
                    arc.target == a.id
                        && arc.keys == [owner.clone()]
                        && states.get(&arc.source).is_some_and(|s| {
                            s.ty == (StateTy::Map {
                                keys: vec![Scalar::Addr],
                                value: Scalar::Uint,
                            })
                        })
                })
                .map(|arc| arc.source.clone())
                .ok_or_else(|| format!("no shares balance debited at [{owner}]"))?;
            if !withdraw {
                return Ok(Source::MaxRedeem { owner, balances });
            }
            let prefix = balances
                .strip_suffix("Balances")
                .or_else(|| balances.strip_suffix("balances"))
                .ok_or_else(|| format!("{balances}: cannot find its totals"))?;
            let total = |t: &str| -> Result<String, String> {
                let id = if prefix.is_empty() {
                    t.to_string()
                } else {
                    let mut c = t.chars();
                    let f = c.next().unwrap().to_ascii_uppercase();
                    format!("{prefix}{f}{}", c.as_str())
                };
                match states.get(&id) {
                    Some(s) if s.ty == StateTy::Scalar(Scalar::Uint) => Ok(id),
                    _ => Err(format!("no uint256 state {id}")),
                }
            };
            Ok(Source::MaxWithdraw {
                owner,
                balances: balances.clone(),
                total_assets: total("totalAssets")?,
                total_supply: total("totalSupply")?,
            })
        }
        BindingSource::View if b.call.starts_with("vestedPayout(") => {
            let token = arg_of(&b.call, "vestedPayout").ok_or("cannot read the token argument")?;
            // The schedules: the struct map the guard reads at [token].
            let mut found = None;
            for c in clauses {
                c.walk(&mut |n| {
                    if let Node::Field { object, .. } = n {
                        if let Node::Index { object: m, index } = object.as_ref() {
                            if let (Node::Identifier(m), Node::Identifier(k)) =
                                (m.as_ref(), index.as_ref())
                            {
                                if *k == token
                                    && states
                                        .get(m)
                                        .is_some_and(|s| matches!(s.ty.value(), Scalar::Struct(_)))
                                {
                                    found.get_or_insert_with(|| m.clone());
                                }
                            }
                        }
                    }
                });
            }
            let schedules = found.ok_or_else(|| format!("no schedule read at [{token}]"))?;
            Ok(Source::Vested { schedules, token })
        }
        BindingSource::View => Err(format!("view {:?} has no computation here", b.call)),
        BindingSource::Signature
            if b.call
                .contains("Permit(owner, spender, value, nonces[owner], deadline)") =>
        {
            for p in ["owner", "spender", "value", "deadline"] {
                if !params.contains_key(p) {
                    return Err(format!("permit needs parameter {p}"));
                }
            }
            if !states.contains_key("nonces") {
                return Err("permit needs a nonces state".into());
            }
            if b.typ != "address" {
                return Err(format!(
                    "the permit binding is the recovered signer, an address, not a {}",
                    b.typ
                ));
            }
            Ok(Source::Permit {
                owner: "owner".into(),
                spender: "spender".into(),
                value: "value".into(),
                deadline: "deadline".into(),
                nonces: "nonces".into(),
            })
        }
        BindingSource::Signature => Err(format!("signature {:?} is not EIP-2612's Permit", b.call)),
        BindingSource::Callback => callback_source(&b.call, params),
        BindingSource::Verifier => {
            // `public inputs [a, b, c]`: those the transition binds.
            let inputs = b
                .call
                .split_once("public inputs [")
                .and_then(|(_, r)| r.split_once(']'))
                .map(|(l, _)| {
                    l.split(',')
                        .map(str::trim)
                        .filter(|p| params.contains_key(*p))
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .ok_or("no `public inputs [...]` list")?;
            Ok(Source::Verifier { inputs })
        }
    }
}

/// Resolves a schema into the contract it describes.
pub fn build(schema: &Schema) -> Result<Ir, Error> {
    let mut types = Vec::new();
    for t in &schema.types {
        let mut fields = Vec::new();
        for f in &t.fields {
            let ft = parse_scalar(&f.typ, schema)
                .map_err(|e| Error::Type(format!("struct {}: field {}: {e}", t.name, f.name)))?;
            if !matches!(
                ft,
                Scalar::Uint | Scalar::Bool | Scalar::Addr | Scalar::Bytes32
            ) {
                return Err(Error::Unsupported(format!(
                    "struct {}: field {} of type {}",
                    t.name, f.name, f.typ
                )));
            }
            fields.push((f.name.clone(), ft));
        }
        types.push(StructIr {
            name: t.name.clone(),
            fields,
        });
    }

    let mut states = Vec::new();
    for s in &schema.states {
        let ty = if s.is_token() {
            StateTy::Token
        } else {
            parse_state_type(&s.typ, schema)
                .map_err(|e| Error::Type(format!("state {}: {e}", s.id)))?
        };
        if s.is_token() && s.initial_tokens() < 0 {
            return Err(Error::Type(format!("state {}: negative initial", s.id)));
        }
        states.push(StateIr {
            id: s.id.clone(),
            ty,
            exported: s.exported,
            capacity: u128::try_from(s.capacity.max(0)).unwrap_or(0),
            initial: s.initial.clone(),
        });
    }
    let by_id: BTreeMap<String, StateIr> =
        states.iter().map(|s| (s.id.clone(), s.clone())).collect();

    let mut genesis = Vec::new();
    let mut meta = Vec::new();
    for g in &schema.genesis {
        if matches!(g.typ.as_str(), "string" | "uint8") {
            meta.push(MetaParam {
                name: g.name.clone(),
                ty: g.typ.clone(),
            });
            continue;
        }
        let ty = parse_scalar(&g.typ, schema)
            .map_err(|e| Error::Type(format!("genesis {}: {e}", g.name)))?;
        genesis.push(Param {
            name: g.name.clone(),
            ty,
        });
    }
    // A metadata parameter is only a view's: a state's initial value names
    // the typed ones.
    for s in &schema.states {
        if let Some(init) = &s.initial {
            let text = init.to_string();
            for m in &meta {
                if text.contains(&format!("\"${}\"", m.name)) {
                    return Err(Error::Unsupported(format!(
                        "state {}: initial value names the {} genesis parameter {}",
                        s.id, m.ty, m.name
                    )));
                }
            }
        }
    }

    let mut actions = Vec::new();
    for a in &schema.actions {
        let mut t = Typer {
            states: &by_id,
            types: &types,
            params: BTreeMap::new(),
            computed: BTreeMap::new(),
            action: a.id.clone(),
        };
        for b in &a.bindings {
            let ty = parse_scalar(&b.typ, schema)
                .map_err(|e| t.err(format!("binding {}: {e}", b.name)))?;
            if by_id.contains_key(&b.name) || b.name == "caller" {
                return Err(t.err(format!("binding {} shadows a state", b.name)));
            }
            t.computed.insert(b.name.clone(), ty);
        }

        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut implicit_approval = false;
        for arc in &schema.arcs {
            let (state_id, is_input) = if arc.target == a.id {
                (&arc.source, true)
            } else if arc.source == a.id {
                (&arc.target, false)
            } else {
                continue;
            };
            let st = by_id.get(state_id).ok_or_else(|| {
                Error::Type(format!(
                    "arc {} -> {}: no such state",
                    arc.source, arc.target
                ))
            })?;
            let weight = u128::try_from(arc.effective_weight()).map_err(|_| {
                Error::Type(format!(
                    "arc {} -> {}: negative weight",
                    arc.source, arc.target
                ))
            })?;
            if !matches!(st.ty, StateTy::Token) && arc.typ != ArcType::Normal {
                return Err(Error::Unsupported(format!(
                    "arc {} -> {}: read/inhibitor arcs on data states",
                    arc.source, arc.target
                )));
            }
            if matches!(st.ty, StateTy::Token) && arc.batch {
                return Err(Error::Unsupported(format!(
                    "arc {} -> {}: a batch arc on a token place",
                    arc.source, arc.target
                )));
            }
            let keys_want = st.ty.keys().to_vec();
            if arc.keys.len() != keys_want.len() {
                return Err(Error::Type(format!(
                    "arc {} -> {}: {} takes {} keys, arc gives {}",
                    arc.source,
                    arc.target,
                    st.id,
                    keys_want.len(),
                    arc.keys.len()
                )));
            }
            // In a batch arc a plural key (`ids`) and the value are lists,
            // applied once per element; the other names repeat.
            let listed = |name: &str, is_value: bool| {
                arc.batch
                    && name != "caller"
                    && name.parse::<u128>().is_err()
                    && name != "true"
                    && name != "false"
                    && (is_value || name.ends_with('s'))
            };
            let mut keys = Vec::new();
            for (k, kt) in arc.keys.iter().zip(&keys_want) {
                if listed(k, false) {
                    if *kt != Scalar::Uint {
                        return Err(t.err(format!("batch key {k} of {}: a {kt} list", st.id)));
                    }
                    keys.push(t.operand(k, Scalar::Uints)?);
                } else {
                    keys.push(t.operand(k, *kt)?);
                }
            }
            let vt = st.ty.value();
            let eff = match (&st.ty, is_input) {
                (StateTy::Token, true) => Effect::TokenIn {
                    place: st.id.clone(),
                    weight,
                    kind: arc.typ,
                },
                (StateTy::Token, false) => Effect::TokenOut {
                    place: st.id.clone(),
                    weight,
                },
                _ if vt.is_numeric() => {
                    let raw = if arc.value.is_empty() {
                        "amount"
                    } else {
                        &arc.value
                    };
                    let value = if listed(raw, true) {
                        t.operand(raw, Scalar::Uints)?
                    } else {
                        t.operand(raw, Scalar::Uint)?
                    };
                    if is_input {
                        Effect::Sub {
                            state: st.id.clone(),
                            keys,
                            value,
                            batch: arc.batch,
                        }
                    } else {
                        Effect::Add {
                            state: st.id.clone(),
                            keys,
                            value,
                            batch: arc.batch,
                        }
                    }
                }
                _ if is_input => Effect::Clear {
                    state: st.id.clone(),
                    keys,
                    batch: arc.batch,
                },
                _ => {
                    // A value-less arc into an address map stores `to`, into
                    // a bool map `isApproved`: the default every backend
                    // agreed (the captain's spec decision).
                    let raw = match (arc.value.as_str(), vt) {
                        ("", Scalar::Addr) => "to",
                        ("", Scalar::Bool) => {
                            implicit_approval = true;
                            "isApproved"
                        }
                        ("", _) => {
                            return Err(t.err(format!(
                                "arc into {}: a {} value needs a name",
                                st.id,
                                t.show(vt)
                            )))
                        }
                        (v, _) => v,
                    };
                    if arc.batch {
                        return Err(t.err(format!("batch arc into non-numeric {}", st.id)));
                    }
                    let value = t.operand(raw, vt)?;
                    Effect::Set {
                        state: st.id.clone(),
                        keys,
                        value,
                        batch: false,
                    }
                }
            };
            if is_input {
                inputs.push(eff);
            } else {
                outputs.push(eff);
            }
        }

        let desugar = |n: &Node| {
            acl::desugar(n, schema).map_err(|e| Error::Guard(format!("action {}: {e}", a.id)))
        };
        let (clauses, clause_texts) = if a.guard.trim().is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let e = guard::parse(&a.guard)?;
            let written = guard::split_and(&e);
            let mut clauses = Vec::new();
            for c in &written {
                let d = desugar(c)?;
                let ty = t.ty(&d, Some(Scalar::Bool))?;
                if ty != Scalar::Bool {
                    return Err(Error::Type(format!(
                        "action {}: guard clause {} is {}",
                        a.id,
                        guard::text(c),
                        t.show(ty)
                    )));
                }
                clauses.push(d);
            }
            (
                clauses,
                written.iter().map(|c| guard::text(c).to_string()).collect(),
            )
        };

        let access = match acl::parse_access(&a.access)
            .map_err(|e| Error::Guard(format!("action {}: {e}", a.id)))?
        {
            AclAccess::Anyone => Access::Anyone,
            AclAccess::OnlyOwner => {
                match by_id.get(acl::OWNER).map(|s| &s.ty) {
                    Some(StateTy::Scalar(Scalar::Addr)) => {}
                    _ => return Err(t.err("onlyOwner needs a state owner: address")),
                }
                Access::Owner
            }
            AclAccess::OnlyRole(r) => {
                let written = guard::text(&r).to_string();
                // `acl::access_guard` refuses an undeclared `*_ROLE`.
                acl::access_guard(schema, a)
                    .map_err(|e| Error::Guard(format!("action {}: {e}", a.id)))?;
                let d = desugar(&r)?;
                let rt = t.ty(&d, Some(Scalar::Bytes32))?;
                if rt != Scalar::Bytes32 {
                    return Err(t.err(format!("onlyRole({written}): a {}", t.show(rt))));
                }
                match by_id.get(acl::ROLES).map(|s| &s.ty) {
                    Some(StateTy::Map {
                        keys,
                        value: Scalar::Bool,
                    }) if *keys == [Scalar::Bytes32, Scalar::Addr] => {}
                    _ => return Err(t.err("onlyRole needs roles: map[bytes32]map[address]bool")),
                }
                Access::Role(d, written)
            }
        };

        // The clauses' custom errors and the extra emissions: expressions
        // over the input marking and the bindings, typed now so that they
        // bind no parameter the guard and the arcs do not.
        let mut clause_errors: Vec<Option<ClauseErr>> = vec![None; clauses.len()];
        for ce in &a.errors {
            let i = ce
                .clause
                .checked_sub(1)
                .filter(|i| *i < clauses.len())
                .ok_or_else(|| t.err(format!("error {}: no clause {}", ce.error, ce.clause)))?;
            clause_errors[i] = Some(clause_err(&mut t, schema, ce)?);
        }
        let mut emits = Vec::new();
        for e in &a.emits {
            emits.push(emit_ir(&mut t, schema, e)?);
        }

        let params = t.params.clone();
        let mut bindings = Vec::new();
        for b in &a.bindings {
            let source = binding_source(schema, a, b, &by_id, &clauses, &params)
                .map_err(|e| t.err(format!("binding {} ({:?}): {e}", b.name, b.source)))?;
            if matches!(source, Source::Callback { .. })
                && !clauses
                    .iter()
                    .any(|c| matches!(c, Node::Identifier(n) if *n == b.name))
            {
                return Err(t.err(format!(
                    "callback binding {} must be a top-level guard clause of its own",
                    b.name
                )));
            }
            bindings.push(BindingIr {
                name: b.name.clone(),
                ty: t.computed[&b.name],
                source,
                call: b.call.clone(),
            });
        }
        // Inputs the permit and the verifier read from the message.
        for b in &bindings {
            for reserved in ["pubkey", "signature", "proof"] {
                if params.contains_key(reserved) {
                    return Err(t.err(format!(
                        "parameter {reserved} collides with the message field binding {} adds",
                        b.name
                    )));
                }
            }
        }

        let mut params: Vec<Param> = params
            .into_iter()
            .map(|(name, ty)| Param { name, ty })
            .collect();
        params.sort_by_key(|p| {
            (
                PARAM_ORDER
                    .iter()
                    .position(|o| *o == p.name)
                    .unwrap_or(usize::MAX),
                p.name.clone(),
            )
        });

        let event = if a.event_id.is_empty() {
            let mut c = a.id.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        } else {
            a.event_id.clone()
        };
        let event_attrs = match &a.event_bindings {
            None => None,
            Some(eb) => {
                let order: Vec<String> = match schema.event_by_id(&event) {
                    Some(ev) => ev.parameters.iter().map(|p| p.name.clone()).collect(),
                    None => {
                        let mut k: Vec<String> = eb.keys().cloned().collect();
                        k.sort();
                        k
                    }
                };
                let mut out = Vec::new();
                for name in order {
                    let Some(src) = eb.get(&name) else { continue };
                    let op = match src.as_str() {
                        "caller" => EventSrc::Op(Operand::Caller),
                        "address(0)" => EventSrc::Op(Operand::Zero),
                        p if t.params.contains_key(p) => {
                            EventSrc::Op(Operand::Param(p.to_string()))
                        }
                        p => {
                            let bad = || {
                                t.err(format!(
                                    "event {event}: {name} = {p}, which the transition does not bind"
                                ))
                            };
                            let e = guard::parse(p).map_err(|_| bad())?;
                            let mut free = false;
                            e.walk(&mut |n| {
                                if let Node::Identifier(i) = n {
                                    if i != "caller"
                                        && !by_id.contains_key(i)
                                        && !t.params.contains_key(i)
                                    {
                                        free = true;
                                    }
                                }
                            });
                            if free {
                                return Err(bad());
                            }
                            let ty = t.ty(&e, None)?;
                            EventSrc::Expr(e, ty)
                        }
                    };
                    out.push((name, op));
                }
                Some(out)
            }
        };
        inputs.extend(outputs);
        // `isApproved` is optional when nothing but a value-less arc names
        // it: not the guard, not an arc's value, not an event binding.
        let named = |n: &str| {
            let mut hit = false;
            for c in &clauses {
                c.walk(&mut |x| {
                    if matches!(x, Node::Identifier(i) if i == n) {
                        hit = true;
                    }
                });
            }
            hit || schema.arcs.iter().any(|arc| {
                (arc.target == a.id || arc.source == a.id)
                    && (arc.value == n || arc.keys.iter().any(|k| k == n))
            }) || a
                .event_bindings
                .as_ref()
                .is_some_and(|eb| eb.values().any(|v| v == n))
        };
        let default_true = if implicit_approval && !named("isApproved") {
            vec!["isApproved".to_string()]
        } else {
            Vec::new()
        };
        actions.push(ActionIr {
            id: a.id.clone(),
            event,
            event_attrs,
            guard: a.guard.clone(),
            clauses,
            clause_texts,
            clause_errors,
            emits,
            params,
            effects: inputs,
            access,
            bindings,
            default_true,
        });
    }

    let errors = schema
        .errors
        .iter()
        .map(|e| ErrorIr {
            id: e.id.clone(),
            params: e
                .parameters
                .iter()
                .map(|p| (p.name.clone(), p.typ.clone()))
                .collect(),
        })
        .collect();

    // Deployment events: no transition, so no parameters.
    let mut genesis_events = Vec::new();
    {
        let mut t = Typer {
            states: &by_id,
            types: &types,
            params: BTreeMap::new(),
            computed: BTreeMap::new(),
            action: "genesis".into(),
        };
        for e in &schema.genesis_events {
            genesis_events.push(emit_ir(&mut t, schema, e)?);
        }
        // OpenZeppelin's `RoleAdminChanged`, which standards v2.1 emits at
        // genesis (`Schema.genesis_events`) for each role the deployment
        // gives an admin. A net that declares the event, holds the
        // `roleAdmin` place and emits it nowhere (`pflow/AccessControl`,
        // `pflow/AccessControlEnumerable`: their only role is
        // `DEFAULT_ADMIN_ROLE`) states its one admin relation at
        // instantiate instead, `DEFAULT_ADMIN_ROLE` administering itself,
        // so the event the standard declares is one the contract emits.
        let emitted = schema.genesis_events.iter().any(|e| e.event == RAC)
            || schema
                .actions
                .iter()
                .any(|a| a.event_id == RAC || a.emits.iter().any(|e| e.event == RAC));
        if !emitted
            && schema.event_by_id(RAC).is_some()
            && by_id.contains_key("roleAdmin")
            && schema.roles.iter().any(|r| r.name == "DEFAULT_ADMIN_ROLE")
        {
            let e = pflow_tokenmodel::schema::Emit {
                event: RAC.into(),
                bindings: ["role", "previousAdminRole", "newAdminRole"]
                    .iter()
                    .map(|p| (p.to_string(), "DEFAULT_ADMIN_ROLE".to_string()))
                    .collect(),
                when: String::new(),
            };
            genesis_events.push(emit_ir(&mut t, schema, &e)?);
        }
        if !t.params.is_empty() {
            return Err(Error::Type(format!(
                "genesis events read {:?}, which no deployment binds",
                t.params.keys().collect::<Vec<_>>()
            )));
        }
    }

    let mut views = Vec::new();
    for v in &schema.views {
        let mut t = Typer {
            states: &by_id,
            types: &types,
            params: BTreeMap::new(),
            computed: BTreeMap::new(),
            action: format!("view {}", v.name),
        };
        let mut params = Vec::new();
        for p in &v.params {
            let ty = parse_scalar(&p.typ, schema).map_err(|e| t.err(format!("{}: {e}", p.name)))?;
            t.bind(&p.name, ty)?;
            params.push(Param {
                name: p.name.clone(),
                ty,
            });
        }
        let meta_of = |x: &str| -> Result<String, Error> {
            let n = x.trim().strip_prefix('$').unwrap_or("");
            if meta.iter().any(|m| m.name == n) {
                Ok(n.to_string())
            } else {
                Err(Error::Unsupported(format!(
                    "view {}: {x:?} is not a string or uint8 genesis parameter",
                    v.name
                )))
            }
        };
        let value = match v
            .value
            .trim()
            .strip_prefix("concat(")
            .and_then(|r| r.strip_suffix(')'))
        {
            Some(args) => {
                let (base, id) = args.split_once(',').ok_or_else(|| {
                    Error::Unsupported(format!("view {}: concat takes two arguments", v.name))
                })?;
                let id = id.trim().to_string();
                if !params.iter().any(|p| p.name == id && p.ty == Scalar::Uint) {
                    return Err(Error::Unsupported(format!(
                        "view {}: concat's second argument {id} is not a uint256 parameter",
                        v.name
                    )));
                }
                ViewValue::Uri {
                    base: meta_of(base)?,
                    id,
                }
            }
            None => ViewValue::Meta(meta_of(&v.value)?),
        };
        let require = if v.require.trim().is_empty() {
            None
        } else {
            let d = acl::desugar(&guard::parse(&v.require)?, schema)
                .map_err(|e| t.err(e.to_string()))?;
            if t.ty(&d, Some(Scalar::Bool))? != Scalar::Bool {
                return Err(t.err("require is not a bool"));
            }
            Some(d)
        };
        let error = match &v.error {
            Some(ce) => Some(clause_err(&mut t, schema, ce)?),
            None => None,
        };
        if t.params.len() != params.len() {
            return Err(t.err("reads a name that is not a parameter"));
        }
        views.push(ViewIr {
            name: v.name.clone(),
            params,
            returns: v.returns.clone(),
            value,
            require,
            require_text: v.require.clone(),
            error,
        });
    }

    Ok(Ir {
        name: schema.name.clone(),
        version: schema.version.clone(),
        cid: schema.cid(),
        states,
        actions,
        types,
        genesis,
        meta,
        errors,
        views,
        interfaces: schema
            .interfaces
            .iter()
            .map(|i| (i.name.clone(), i.id.to_ascii_lowercase()))
            .collect(),
        genesis_events,
    })
}

/// A clause's custom error (`Action.errors`), its arguments typed.
fn clause_err(
    t: &mut Typer,
    schema: &Schema,
    ce: &pflow_tokenmodel::schema::ClauseError,
) -> Result<ClauseErr, Error> {
    let decl = schema
        .errors
        .iter()
        .find(|e| e.id == ce.error)
        .ok_or_else(|| t.err(format!("error {} is not declared", ce.error)))?;
    if decl.parameters.len() != ce.args.len() {
        return Err(t.err(format!(
            "error {} takes {} arguments, given {}",
            ce.error,
            decl.parameters.len(),
            ce.args.len()
        )));
    }
    let mut args = Vec::new();
    for (p, x) in decl.parameters.iter().zip(&ce.args) {
        let d = acl::desugar(&guard::parse(x)?, schema)
            .map_err(|e| t.err(format!("error {}: {e}", ce.error)))?;
        let want = parse_scalar(&p.typ, schema).ok();
        let ty = t.ty(&d, want)?;
        args.push((p.name.clone(), d, ty));
    }
    Ok(ClauseErr {
        error: ce.error.clone(),
        args,
    })
}

/// OpenZeppelin AccessControl's role-admin event.
const RAC: &str = "RoleAdminChanged";

/// An emission (`Action.emits`, `Schema.genesis_events`), its attributes
/// in the declared event's parameter order.
fn emit_ir(
    t: &mut Typer,
    schema: &Schema,
    e: &pflow_tokenmodel::schema::Emit,
) -> Result<EmitIr, Error> {
    let ev = schema
        .event_by_id(&e.event)
        .ok_or_else(|| t.err(format!("emits undeclared event {}", e.event)))?;
    let mut attrs = Vec::new();
    for p in &ev.parameters {
        let Some(x) = e.bindings.get(&p.name) else {
            return Err(t.err(format!("event {}: no binding for {}", e.event, p.name)));
        };
        let d = acl::desugar(&guard::parse(x)?, schema)
            .map_err(|er| t.err(format!("event {}: {er}", e.event)))?;
        let want = parse_scalar(&p.typ, schema).ok();
        let ty = t.ty(&d, want)?;
        attrs.push((p.name.clone(), d, ty));
    }
    for k in e.bindings.keys() {
        if !ev.parameters.iter().any(|p| &p.name == k) {
            return Err(t.err(format!("event {}: no parameter {k}", e.event)));
        }
    }
    let when = if e.when.trim().is_empty() {
        None
    } else {
        let d = acl::desugar(&guard::parse(&e.when)?, schema)
            .map_err(|er| t.err(format!("event {}: {er}", e.event)))?;
        if t.ty(&d, Some(Scalar::Bool))? != Scalar::Bool {
            return Err(t.err(format!("event {}: when is not a bool", e.event)));
        }
        Some(d)
    };
    Ok(EmitIr {
        event: e.event.clone(),
        attrs,
        when,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard(id: &str) -> Ir {
        let s = pflow_tokenmodel::standards::all()
            .into_iter()
            .find(|s| s.id == id)
            .expect("a standard");
        build(&s.schema).expect("builds")
    }

    #[test]
    fn every_standard_builds() {
        for s in pflow_tokenmodel::standards::all() {
            build(&s.schema).unwrap_or_else(|e| panic!("{}: {e}", s.id));
        }
    }

    #[test]
    fn clause_errors_come_from_the_net() {
        let ir = standard("pflow/ERC20");
        let t = ir.action("transferFrom").unwrap();
        let e = |i: usize| t.clause_errors[i].as_ref().map(|e| e.error.as_str());
        assert_eq!(e(0), Some("ERC20InsufficientAllowance"));
        assert_eq!(e(3), Some("ERC20InsufficientBalance"));
        let args: Vec<String> = t.clause_errors[0]
            .as_ref()
            .unwrap()
            .args
            .iter()
            .map(|(n, x, _)| format!("{n}={}", guard::text(x)))
            .collect();
        assert_eq!(
            args,
            [
                "spender=caller",
                "allowance=allowances[from][caller]",
                "needed=value"
            ]
        );
        assert!(ir.declares("AccessControlUnauthorizedAccount"));
    }

    #[test]
    fn views_interfaces_and_genesis_events() {
        let ir = standard("pflow/ERC721");
        let names: Vec<&str> = ir.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["name", "symbol", "tokenURI"]);
        let uri = ir.views.iter().find(|v| v.name == "tokenURI").unwrap();
        assert_eq!(
            uri.value,
            ViewValue::Uri {
                base: "baseURI".into(),
                id: "tokenId".into()
            }
        );
        assert_eq!(uri.error.as_ref().unwrap().error, "ERC721NonexistentToken");
        assert!(ir
            .interfaces
            .iter()
            .any(|(n, id)| n == "IERC165" && id == "0x01ffc9a7"));
        assert_eq!(ir.genesis_events[0].event, "RoleAdminChanged");
        assert_eq!(
            ir.meta.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["name", "symbol", "baseURI"]
        );
    }

    #[test]
    fn the_permit_binding_is_the_signer() {
        let ir = standard("pflow/ERC2612");
        let b = ir.action("permit").unwrap().binding("signer").unwrap();
        assert_eq!(b.ty, Scalar::Addr);
        assert!(matches!(b.source, Source::Permit { .. }));
    }

    #[test]
    fn a_locking_mint_emits_locked() {
        let ir = standard("pflow/ERC5192");
        let m = ir.action("safeMint").unwrap();
        assert_eq!(m.emits.len(), 1);
        assert_eq!(m.emits[0].event, "Locked");
        assert!(m.emits[0].when.is_some());
    }
}
