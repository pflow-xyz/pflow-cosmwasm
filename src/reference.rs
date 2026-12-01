//! The pflow side of the parity check: fire a transition on a marking.
//!
//! Token places fire through pflow-tokenmodel's [`Runtime`], which routes to
//! pflow-metamodel's one shared firing rule (weights, read and inhibitor
//! arcs), and access control is pflow-metamodel's [`AccessControl`]. Data
//! states (balances, owners, allowances) follow the arc rules in
//! [`crate::ir::Effect`]; the guard is evaluated from the same AST the
//! contract's checks are generated from.
//!
//! The marking is kept canonical: a map entry or scalar at its default
//! (0, `address(0)`, `false`) is absent, as an unset Solidity mapping slot
//! reads as zero and the generated contract removes a key it would set to
//! its default. Two markings are equal when their [`Marking`]s are.
//!
//! Numbers are `u128` here and `Uint256` in the contract: the two disagree
//! only past 2^128, which the parity walks never reach.

use std::collections::BTreeMap;

use pflow_metamodel::{AccessControl, AccessRule};
use pflow_tokenmodel::{Runtime, Schema};

use crate::guard::{self, Node};
use crate::ir::{ActionIr, Effect, Ir, Operand};
use crate::types::{Scalar, StateTy};

/// A stored or passed value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Val {
    Uint(u128),
    Addr(String),
    Bool(bool),
}

impl Val {
    pub fn default_of(t: Scalar) -> Val {
        match t {
            Scalar::Uint => Val::Uint(0),
            Scalar::Addr => Val::Addr(String::new()),
            Scalar::Bool => Val::Bool(false),
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Val::Uint(0) | Val::Bool(false))
            || matches!(self, Val::Addr(a) if a.is_empty())
    }

    /// The text the contract's marking query renders this value as.
    pub fn render(&self) -> String {
        match self {
            Val::Uint(n) => n.to_string(),
            Val::Addr(a) => a.clone(),
            Val::Bool(b) => b.to_string(),
        }
    }

    fn uint(&self) -> Option<u128> {
        match self {
            Val::Uint(n) => Some(*n),
            _ => None,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// State id -> rendered keys -> value; defaults omitted. A scalar's key is
/// the empty list.
pub type Marking = BTreeMap<String, BTreeMap<Vec<String>, String>>;

/// Why a transition did not fire. The generated contract returns the
/// `ContractError` of the same name and fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reject {
    Unauthorized { action: String },
    GuardFailed { action: String, clause: usize },
    NotEnabled { action: String },
    Underflow { state: String },
    Overflow { state: String },
}

/// A pflow marking and the rules to fire transitions on it.
pub struct Reference {
    pub ir: Ir,
    schema: Schema,
    pub admin: String,
    access: AccessControl,
    data: BTreeMap<String, BTreeMap<Vec<Val>, Val>>,
    tokens: BTreeMap<String, u128>,
}

impl Reference {
    pub fn new(schema: Schema, ir: Ir, admin: &str) -> Self {
        let rules = ir
            .actions
            .iter()
            .filter(|a| a.privileged)
            .map(|a| AccessRule {
                transition: a.id.clone(),
                roles: vec!["admin".into()],
                guard: String::new(),
            })
            .collect();
        let mut tokens = BTreeMap::new();
        let mut data = BTreeMap::new();
        for s in &ir.states {
            match s.ty {
                StateTy::Token => {
                    tokens.insert(s.id.clone(), s.initial);
                }
                _ => {
                    let mut m = BTreeMap::new();
                    if s.initial > 0 {
                        m.insert(vec![], Val::Uint(s.initial));
                    }
                    data.insert(s.id.clone(), m);
                }
            }
        }
        Reference {
            ir,
            schema,
            admin: admin.to_string(),
            access: AccessControl::new(vec![], rules),
            data,
            tokens,
        }
    }

    /// The marking, rendered as the contract's `Marking {}` query renders it.
    pub fn marking(&self) -> Marking {
        let mut out = Marking::new();
        for s in &self.ir.states {
            let mut m = BTreeMap::new();
            match s.ty {
                StateTy::Token => {
                    let n = self.tokens[&s.id];
                    if n > 0 {
                        m.insert(vec![], n.to_string());
                    }
                }
                _ => {
                    for (k, v) in &self.data[&s.id] {
                        m.insert(k.iter().map(Val::render).collect(), v.render());
                    }
                }
            }
            out.insert(s.id.clone(), m);
        }
        out
    }

    fn load(&self, state: &str, keys: &[Val]) -> Val {
        let st = self.ir.state(state).expect("typed IR names its states");
        if let StateTy::Token = st.ty {
            return Val::Uint(self.tokens[state]);
        }
        self.data[state]
            .get(keys)
            .cloned()
            .unwrap_or_else(|| Val::default_of(st.ty.value()))
    }

    fn store(
        data: &mut BTreeMap<String, BTreeMap<Vec<Val>, Val>>,
        state: &str,
        keys: Vec<Val>,
        v: Val,
    ) {
        let m = data.get_mut(state).expect("typed IR names its states");
        if v.is_default() {
            m.remove(&keys);
        } else {
            m.insert(keys, v);
        }
    }

    /// Evaluates a typed guard expression.
    pub fn eval(&self, e: &Node, caller: &str, args: &BTreeMap<String, Val>) -> Option<Val> {
        Some(match e {
            Node::Number(n) => Val::Uint(guard::int(*n)),
            Node::Bool(b) => Val::Bool(*b),
            // sum(m) / sum(m[k]): every entry of the map under that prefix
            // (constraints only; typing refuses it in a guard).
            Node::Call { func, args: xs } if func == "sum" && xs.len() == 1 => {
                let (root, keys) = match &xs[0] {
                    Node::Identifier(n) => (n.as_str(), Vec::new()),
                    other => guard::index_chain(other)?,
                };
                let mut prefix = Vec::new();
                for k in keys {
                    prefix.push(self.eval(k, caller, args)?);
                }
                let mut total: u128 = 0;
                for (k, v) in self.data.get(root)? {
                    if k.starts_with(&prefix) {
                        total = total.checked_add(v.uint()?)?;
                    }
                }
                Val::Uint(total)
            }
            Node::Call { .. } => Val::Addr(String::new()), // address(0): the only call typing admits
            Node::Identifier(n) if n == "caller" => Val::Addr(caller.to_string()),
            Node::Identifier(n) => match args.get(n) {
                Some(v) => v.clone(),
                None => self.load(n, &[]),
            },
            Node::Index { .. } => {
                let (root, keys) = guard::index_chain(e).expect("typed IR indexes a map");
                let mut kv = Vec::new();
                for k in keys {
                    kv.push(self.eval(k, caller, args)?);
                }
                self.load(root, &kv)
            }
            Node::Unary { op, operand } if op == "!" => {
                Val::Bool(!self.eval(operand, caller, args)?.boolean()?)
            }
            Node::Binary { op, left, right } => {
                let (l, r) = (left.as_ref(), right.as_ref());
                // && and || short-circuit, as the generated Rust does.
                if op == "&&" {
                    return Some(Val::Bool(
                        self.eval(l, caller, args)?.boolean()?
                            && self.eval(r, caller, args)?.boolean()?,
                    ));
                }
                if op == "||" {
                    return Some(Val::Bool(
                        self.eval(l, caller, args)?.boolean()?
                            || self.eval(r, caller, args)?.boolean()?,
                    ));
                }
                let a = self.eval(l, caller, args)?;
                let b = self.eval(r, caller, args)?;
                match op.as_str() {
                    "==" => Val::Bool(a == b),
                    "!=" => Val::Bool(a != b),
                    "<" => Val::Bool(a.uint()? < b.uint()?),
                    "<=" => Val::Bool(a.uint()? <= b.uint()?),
                    ">" => Val::Bool(a.uint()? > b.uint()?),
                    ">=" => Val::Bool(a.uint()? >= b.uint()?),
                    // Arithmetic overflow inside a guard: the contract's
                    // checked op fails the clause, so this gives None.
                    "+" => Val::Uint(a.uint()?.checked_add(b.uint()?)?),
                    "-" => Val::Uint(a.uint()?.checked_sub(b.uint()?)?),
                    "*" => Val::Uint(a.uint()?.checked_mul(b.uint()?)?),
                    // guard::parse refuses / and %.
                    _ => return None,
                }
            }
            // guard::parse refuses the rest.
            _ => return None,
        })
    }

    /// Evaluates a schema constraint on the current marking: `Some(true)`
    /// holds, `Some(false)` is broken, `None` is a form this evaluator does
    /// not read. Forms: a guard expression, `sum(m)` / `sum(m[k])`,
    /// `forall v: body` (v ranging over every key in the marking) and
    /// `a => b` (as `!a || b`).
    pub fn check_constraint(&self, expr: &str) -> Option<bool> {
        let (var, body) = match expr.trim().strip_prefix("forall ") {
            Some(rest) => {
                let (v, b) = rest.split_once(':')?;
                (Some(v.trim().to_string()), b.trim().to_string())
            }
            None => (None, expr.trim().to_string()),
        };
        let body = match body.split_once("=>") {
            Some((a, b)) => format!("!({a}) || ({b})"),
            None => body,
        };
        let e = crate::guard::parse(&body).ok()?;
        let holds = |args: &BTreeMap<String, Val>| -> Option<bool> {
            match self.eval(&e, "", args)? {
                Val::Bool(b) => Some(b),
                _ => None,
            }
        };
        match var {
            None => holds(&BTreeMap::new()),
            Some(v) => {
                let mut domain: Vec<Val> = self
                    .data
                    .values()
                    .flat_map(|m| m.keys().flat_map(|k| k.iter().cloned()))
                    .collect();
                domain.sort();
                domain.dedup();
                for x in domain {
                    let args = BTreeMap::from([(v.clone(), x)]);
                    if !holds(&args)? {
                        return Some(false);
                    }
                }
                Some(true)
            }
        }
    }

    fn operand(op: &Operand, caller: &str, args: &BTreeMap<String, Val>) -> Val {
        match op {
            Operand::Caller => Val::Addr(caller.to_string()),
            Operand::Param(p) => args
                .get(p)
                .cloned()
                .unwrap_or_else(|| panic!("binding for parameter {p} missing")),
            Operand::Lit(n) => Val::Uint(*n),
            Operand::BoolLit(b) => Val::Bool(*b),
        }
    }

    /// Fires `action` as `caller` with `args` (one per parameter). On a
    /// reject the marking is unchanged.
    pub fn fire(
        &mut self,
        action: &str,
        caller: &str,
        args: &BTreeMap<String, Val>,
    ) -> Result<(), Reject> {
        let a: ActionIr = self
            .ir
            .action(action)
            .unwrap_or_else(|| panic!("no action {action}"))
            .clone();

        // 1. Access, as pflow-metamodel's AccessControl decides it.
        let roles: Vec<String> = if caller == self.admin {
            vec!["admin".into()]
        } else {
            vec![]
        };
        if !self.access.allows(&a.id, &roles) {
            return Err(Reject::Unauthorized { action: a.id });
        }

        // 2. Guard clauses, in order; the first false one is reported.
        for (i, c) in a.clauses.iter().enumerate() {
            let ok = matches!(self.eval(c, caller, args), Some(Val::Bool(true)));
            if !ok {
                return Err(Reject::GuardFailed {
                    action: a.id,
                    clause: i,
                });
            }
        }

        // 3. Token places: pflow-tokenmodel's Runtime, i.e. the
        //    pflow-metamodel firing rule.
        let mut tokens = self.tokens.clone();
        if !self.tokens.is_empty() {
            let mut rt = Runtime::new(self.schema.clone());
            rt.check_constraints = false;
            for (p, n) in &self.tokens {
                rt.set_tokens(p, i64::try_from(*n).expect("token counts fit i64"));
            }
            if !rt.enabled(&a.id) {
                return Err(Reject::NotEnabled { action: a.id });
            }
            rt.execute(&a.id).map_err(|_| Reject::NotEnabled {
                action: a.id.clone(),
            })?;
            for p in self.tokens.keys() {
                tokens.insert(p.clone(), rt.tokens(p) as u128);
            }
        }

        // 4. Data arcs: inputs, then outputs.
        let mut data = self.data.clone();
        for eff in &a.effects {
            match eff {
                Effect::TokenIn { .. } | Effect::TokenOut { .. } => {}
                Effect::Sub { state, keys, value } | Effect::Add { state, keys, value } => {
                    let kv: Vec<Val> = keys
                        .iter()
                        .map(|k| Self::operand(k, caller, args))
                        .collect();
                    let cur = data[state]
                        .get(&kv)
                        .cloned()
                        .unwrap_or(Val::Uint(0))
                        .uint()
                        .expect("typed IR: a numeric state holds uint256");
                    let by = Self::operand(value, caller, args)
                        .uint()
                        .expect("typed IR: a numeric arc moves uint256");
                    let next = if matches!(eff, Effect::Sub { .. }) {
                        cur.checked_sub(by).ok_or(Reject::Underflow {
                            state: state.clone(),
                        })?
                    } else {
                        cur.checked_add(by).ok_or(Reject::Overflow {
                            state: state.clone(),
                        })?
                    };
                    Self::store(&mut data, state, kv, Val::Uint(next));
                }
                Effect::Clear { state, keys } => {
                    let kv: Vec<Val> = keys
                        .iter()
                        .map(|k| Self::operand(k, caller, args))
                        .collect();
                    data.get_mut(state).expect("state").remove(&kv);
                }
                Effect::Set { state, keys, value } => {
                    let kv: Vec<Val> = keys
                        .iter()
                        .map(|k| Self::operand(k, caller, args))
                        .collect();
                    let v = Self::operand(value, caller, args);
                    Self::store(&mut data, state, kv, v);
                }
            }
        }
        self.tokens = tokens;
        self.data = data;
        Ok(())
    }
}
