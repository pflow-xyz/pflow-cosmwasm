//! The contract a schema describes, resolved once: typed states, and per
//! transition its parameters, guard clauses and arc effects.
//!
//! [`crate::codegen`] writes Rust from this and [`crate::reference`] executes
//! it, so the contract and the reference agree on what every arc and every
//! parameter means by construction; what the parity tests then check is that
//! the generated Rust does what the reference does.

use std::collections::BTreeMap;

use pflow_tokenmodel::{ArcType, Schema};

use crate::guard::{self, Node};
use crate::types::{parse_state_type, Scalar, StateTy};
use crate::Error;

/// Transitions go-pflow's Solidity backend makes owner-only
/// (`isPrivilegedAction` in `codegen/solidity/codegen.go`); the default for
/// [`crate::Options::privileged`].
pub const DEFAULT_PRIVILEGED: &[&str] = &["mint", "tokenMint", "vaultHarvest"];

#[derive(Debug, Clone)]
pub struct StateIr {
    pub id: String,
    pub ty: StateTy,
    pub exported: bool,
    /// Initial value of a token count or a scalar `uint256`.
    pub initial: u128,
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
    },
    /// Numeric data: add (output arc; overflow rejects).
    Add {
        state: String,
        keys: Vec<Operand>,
        value: Operand,
    },
    /// Address/bool data, input arc: take the value out (reset to default).
    Clear { state: String, keys: Vec<Operand> },
    /// Address/bool data, output arc: store the value.
    Set {
        state: String,
        keys: Vec<Operand>,
        value: Operand,
    },
}

#[derive(Debug, Clone)]
pub struct Param {
    /// The schema's name (`tokenId`).
    pub name: String,
    pub ty: Scalar,
}

#[derive(Debug, Clone)]
pub struct ActionIr {
    pub id: String,
    /// Event name: the schema's `event_id`, else the id capitalised.
    pub event: String,
    pub guard: String,
    pub clauses: Vec<Node>,
    pub params: Vec<Param>,
    /// Inputs first, then outputs, each in schema order: the order the
    /// contract applies them.
    pub effects: Vec<Effect>,
    pub privileged: bool,
}

#[derive(Debug, Clone)]
pub struct Ir {
    pub name: String,
    pub version: String,
    pub cid: String,
    pub states: Vec<StateIr>,
    pub actions: Vec<ActionIr>,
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
/// as go-pflow's `inferParamType`.
fn infer_by_name(name: &str) -> Scalar {
    match name {
        "from" | "to" | "owner" | "spender" | "operator" | "receiver" | "beneficiary"
        | "caller" => Scalar::Addr,
        "approved" | "isApproved" | "revocable" => Scalar::Bool,
        _ => Scalar::Uint,
    }
}

struct Typer<'a> {
    states: &'a BTreeMap<String, StateIr>,
    params: BTreeMap<String, Scalar>,
    action: String,
}

impl Typer<'_> {
    fn err(&self, m: impl Into<String>) -> Error {
        Error::Type(format!("action {}: {}", self.action, m.into()))
    }

    fn bind(&mut self, name: &str, ty: Scalar) -> Result<(), Error> {
        if name == "caller" {
            return if ty == Scalar::Addr {
                Ok(())
            } else {
                Err(self.err(format!("caller used as {ty}")))
            };
        }
        if self.states.contains_key(name) {
            return Err(self.err(format!("{name} is a state, used where a parameter is")));
        }
        match self.params.get(name) {
            Some(t) if *t != ty => {
                Err(self.err(format!("parameter {name} used as both {t} and {ty}")))
            }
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
        if raw == "true" || raw == "false" {
            if ty != Scalar::Bool {
                return Err(self.err(format!("{raw} where {ty} is wanted")));
            }
            return Ok(Operand::BoolLit(raw == "true"));
        }
        if let Ok(n) = raw.parse::<u128>() {
            if ty != Scalar::Uint {
                return Err(self.err(format!("literal {raw} where {ty} is wanted")));
            }
            return Ok(Operand::Lit(n));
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
            Node::Call { .. } if guard::is_zero_address(e) => Ok(Scalar::Addr),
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
                            "key {} of {root} is {got}, wants {t}",
                            guard::text(k)
                        )));
                    }
                }
                Ok(vt)
            }
            Node::Unary { op, operand } if op == "!" => {
                let t = self.ty(operand, Some(Scalar::Bool))?;
                if t != Scalar::Bool {
                    let tx = guard::text(operand);
                    return Err(self.err(format!("!{tx}: {tx} is {t}")));
                }
                Ok(Scalar::Bool)
            }
            Node::Binary { op, left, right } => match op.as_str() {
                "&&" | "||" => {
                    for x in [left, right] {
                        let t = self.ty(x, Some(Scalar::Bool))?;
                        if t != Scalar::Bool {
                            let tx = guard::text(x);
                            return Err(self.err(format!("{tx} is {t} in {te}")));
                        }
                    }
                    Ok(Scalar::Bool)
                }
                "+" | "-" | "*" => {
                    for x in [left, right] {
                        let t = self.ty(x, Some(Scalar::Uint))?;
                        if t != Scalar::Uint {
                            let tx = guard::text(x);
                            return Err(self.err(format!("{tx} is {t} in {te}")));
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
                        return Err(self.err(format!("{te} compares {lt} with {rt}")));
                    }
                    if !matches!(o, "==" | "!=") && lt != Scalar::Uint {
                        return Err(self.err(format!("{te} orders {lt} values")));
                    }
                    Ok(Scalar::Bool)
                }
                o => Err(self.err(format!("operator {o} is not translated"))),
            },
            // guard::parse refuses the rest (unary minus, fractions,
            // strings, fields) before typing.
            _ => Err(self.err(format!("{te} is not translated"))),
        }
    }

    fn is_untyped(&self, e: &Node) -> bool {
        match e {
            Node::Identifier(n) => {
                n != "caller" && !self.states.contains_key(n) && !self.params.contains_key(n)
            }
            _ => false,
        }
    }
}

/// Resolves a schema into the contract it describes.
pub fn build(schema: &Schema, privileged: &[String]) -> Result<Ir, Error> {
    let mut states = Vec::new();
    for s in &schema.states {
        let ty = if s.is_token() {
            StateTy::Token
        } else {
            parse_state_type(&s.typ).map_err(|e| Error::Type(format!("state {}: {e}", s.id)))?
        };
        let initial = match (&ty, &s.initial) {
            (StateTy::Token, _) => {
                let n = s.initial_tokens();
                u128::try_from(n)
                    .map_err(|_| Error::Type(format!("state {}: negative initial", s.id)))?
            }
            (StateTy::Scalar(Scalar::Uint), Some(v)) => v.as_u64().unwrap_or(0) as u128,
            _ => 0,
        };
        states.push(StateIr {
            id: s.id.clone(),
            ty,
            exported: s.exported,
            initial,
        });
    }
    let by_id: BTreeMap<String, StateIr> =
        states.iter().map(|s| (s.id.clone(), s.clone())).collect();

    let mut actions = Vec::new();
    for a in &schema.actions {
        let mut t = Typer {
            states: &by_id,
            params: BTreeMap::new(),
            action: a.id.clone(),
        };
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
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
            let mut keys = Vec::new();
            for (k, kt) in arc.keys.iter().zip(&keys_want) {
                keys.push(t.operand(k, *kt)?);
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
                _ if vt == Scalar::Uint => {
                    let raw = if arc.value.is_empty() {
                        "amount"
                    } else {
                        &arc.value
                    };
                    let value = t.operand(raw, Scalar::Uint)?;
                    if is_input {
                        Effect::Sub {
                            state: st.id.clone(),
                            keys,
                            value,
                        }
                    } else {
                        Effect::Add {
                            state: st.id.clone(),
                            keys,
                            value,
                        }
                    }
                }
                _ if is_input => Effect::Clear {
                    state: st.id.clone(),
                    keys,
                },
                _ => {
                    // A value-less arc into an address map stores `to`, into
                    // a bool map `isApproved`: the default pflow-solidity and
                    // pflow-solana agreed, so go-pflow's ERC-721/1155 (which
                    // never name the value) compile alike on all three.
                    let raw = match (arc.value.as_str(), vt) {
                        ("", Scalar::Addr) => "to",
                        ("", Scalar::Bool) => "isApproved",
                        (v, _) => v,
                    };
                    let value = t.operand(raw, vt)?;
                    Effect::Set {
                        state: st.id.clone(),
                        keys,
                        value,
                    }
                }
            };
            if is_input {
                inputs.push(eff);
            } else {
                outputs.push(eff);
            }
        }

        let clauses = if a.guard.trim().is_empty() {
            Vec::new()
        } else {
            let e = guard::parse(&a.guard)?;
            let clauses = guard::split_and(&e);
            for c in &clauses {
                let ty = t.ty(c, Some(Scalar::Bool))?;
                if ty != Scalar::Bool {
                    return Err(Error::Type(format!(
                        "action {}: guard clause {} is {ty}",
                        a.id,
                        guard::text(c)
                    )));
                }
            }
            clauses
        };

        let mut params: Vec<Param> = t
            .params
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
        inputs.extend(outputs);
        actions.push(ActionIr {
            id: a.id.clone(),
            event,
            guard: a.guard.clone(),
            clauses,
            params,
            effects: inputs,
            privileged: privileged.iter().any(|p| p == &a.id),
        });
    }

    Ok(Ir {
        name: schema.name.clone(),
        version: schema.version.clone(),
        cid: schema.cid(),
        states,
        actions,
    })
}
