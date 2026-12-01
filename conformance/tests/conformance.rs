//! pflow-cel's conformance vectors, run against the generated contracts in
//! cw-multi-test.
//!
//! `testdata/conformance.json` is pflow-rs's
//! `crates/pflow-cel/testdata/conformance.json` (the same bytes as go-pflow's
//! `cel/testdata`), pinned here by sha256. A firing vector names a net, a
//! transition, its bindings, `marking_in` and a proposed `marking_out`, and
//! says whether the firing is valid (and if not, which violation). For every
//! vector whose net this backend compiles:
//!
//! 1. a fresh contract is instantiated (admin = the vector's caller: access
//!    control is not part of the conformance spec), and `marking_in` is
//!    written straight into its storage, then read back through the
//!    `Marking {}` query;
//! 2. the transition is executed as the JSON message a client would send,
//!    its fields the bindings (`caller` is the sender);
//! 3. the contract's verdict is: rejected, or accepted with the marking it
//!    then reports; valid iff accepted and that marking is `marking_out`.
//!
//! The verdict must equal `valid`, and an invalid vector must fail for the
//! vector's reason (a guard clause of that transition, an underflow of that
//! state, a message the contract cannot read, ...): see [`agrees`]. A
//! tampered `marking_out` must be accepted by the contract and differ from
//! what it really produced.
//!
//! Addresses: a vector's `0x...` address `a` is `MockApi::addr_make(a)` in
//! the contract (bech32 `cosmwasm1...`), and `address(0)` is the empty
//! string, as everywhere in this backend.
//!
//! `skip.json` lists every vector not checked this way, with a reason: the
//! nets the generator refuses (this test requires that it still refuses
//! them, with the same error) and vectors where the contract is known to
//! disagree (this test requires that they still do). Every vector in the
//! file is either run or listed.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use cosmwasm_std::{Addr, Storage, Uint256};
use cw_multi_test::{App, ContractWrapper, Executor};
use cw_storage_plus::{Item, Map};
use pflow_cosmwasm::ir::{self, Ir};
use pflow_cosmwasm::parity::{bech32_addr_make, parse_reject, Rejected};
use pflow_cosmwasm::reference::{Marking, Reject};
use pflow_cosmwasm::types::{Scalar, StateTy};
use pflow_cosmwasm::{snake, Options, Schema};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const VECTORS: &str = include_str!("../testdata/conformance.json");
/// pflow-rs and go-pflow pin the same digest.
const VECTORS_SHA256: &str = "408e941244762de2ce0604c8715655a5c0c04621f7b5e9a4013eab7e15ef07c6";
const SKIP: &str = include_str!("../skip.json");
/// Vectors this backend runs: every vector of every compiled net.
const RUN_COUNT: usize = 46;

const ZERO_ADDRESS: &str = "0x0000000000000000000000000000000000000000";

macro_rules! code {
    ($krate:ident) => {
        |app: &mut App| {
            app.store_code(Box::new(ContractWrapper::new(
                $krate::contract::execute,
                $krate::contract::instantiate,
                $krate::contract::query,
            )))
        }
    };
}

/// A vector net this backend compiles, the committed contract it compiles
/// to (`generated/<dir>`), and that contract's code.
struct Net {
    name: &'static str,
    dir: &'static str,
    code: fn(&mut App) -> u64,
}

const NETS: &[Net] = &[
    Net {
        name: "bitwrap/ERC20",
        dir: "bitwrap-erc20",
        code: code!(pflow_bitwrap_erc20),
    },
    Net {
        name: "bitwrap/ERC721",
        dir: "bitwrap-erc721",
        code: code!(pflow_bitwrap_erc721),
    },
    Net {
        name: "bitwrap/ERC1155",
        dir: "bitwrap-erc1155",
        code: code!(pflow_bitwrap_erc1155),
    },
    Net {
        name: "go-pflow/ERC20Token",
        dir: "go-pflow-erc20",
        code: code!(pflow_go_pflow_erc20),
    },
    Net {
        name: "go-pflow/ERC721Token",
        dir: "go-pflow-erc721",
        code: code!(pflow_go_pflow_erc721),
    },
    Net {
        name: "go-pflow/ERC1155Token",
        dir: "go-pflow-erc1155",
        code: code!(pflow_go_pflow_erc1155),
    },
    Net {
        name: "pflow-cel/Gate",
        dir: "cel-gate",
        code: code!(pflow_cel_gate),
    },
];

fn net(name: &str) -> Option<&'static Net> {
    NETS.iter().find(|n| n.name == name)
}

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("conformance.json is JSON")
}

fn skip() -> Value {
    serde_json::from_str(SKIP).expect("skip.json is JSON")
}

fn schema_of(v: &Value, net: &str) -> Schema {
    serde_json::from_value(v["nets"][net]["schema"].clone())
        .unwrap_or_else(|e| panic!("{net}: schema: {e}"))
}

fn ir_of(schema: &Schema) -> Ir {
    ir::build(schema, &Options::new("x").privileged).expect("a compiled net builds")
}

/// A vector address in the contract: `MockApi::addr_make`, `address(0)` the
/// empty string. `None` if `s` is not a `0x` + 40 hex digits address.
fn addr(s: &str) -> Option<String> {
    let hex = s.strip_prefix("0x")?;
    if hex.len() != 40 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let s = s.to_ascii_lowercase();
    Some(if s == ZERO_ADDRESS {
        String::new()
    } else {
        bech32_addr_make("cosmwasm", &s)
    })
}

/// A canonical non-negative decimal integer (no sign, no leading zero).
fn canonical_uint(s: &str) -> Option<Uint256> {
    let ok =
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    ok.then(|| Uint256::from_str(s).ok()).flatten()
}

/// A vector value of type `t`, rendered as the contract's marking query
/// renders it.
fn value(t: Scalar, v: &Value) -> Result<String, String> {
    match (t, v) {
        (Scalar::Uint, Value::Number(n)) => match n.as_u64() {
            Some(u) => Ok(u.to_string()),
            None => Err(format!("{n} is not a uint256")),
        },
        (Scalar::Uint, Value::String(s)) => canonical_uint(s)
            .map(|u| u.to_string())
            .ok_or_else(|| format!("{s:?} is not a uint256")),
        (Scalar::Addr, Value::String(s)) => {
            addr(s).ok_or_else(|| format!("{s:?} is not an address"))
        }
        (Scalar::Bool, Value::Bool(b)) => Ok(b.to_string()),
        (t, v) => Err(format!("{v} is not a {t}")),
    }
}

fn key(t: Scalar, k: &str) -> Result<String, String> {
    match t {
        Scalar::Uint => canonical_uint(k)
            .map(|u| u.to_string())
            .ok_or_else(|| format!("key {k:?} is not a canonical uint256")),
        Scalar::Addr => addr(k).ok_or_else(|| format!("key {k:?} is not an address")),
        Scalar::Bool => match k {
            "true" | "false" => Ok(k.to_string()),
            _ => Err(format!("key {k:?} is not a bool")),
        },
    }
}

fn is_default(v: &str) -> bool {
    v.is_empty() || v == "0" || v == "false"
}

/// A vector marking in the contract's form: every state of the net, entries
/// at their default left out (an absent place or entry holds the zero
/// value, in the vectors and in the contract alike). `Err` when the marking
/// cannot be held by the contract's types at all.
fn encode_marking(ir: &Ir, m: &Value) -> Result<Marking, String> {
    let obj = m.as_object().ok_or("marking is not an object")?;
    for k in obj.keys() {
        if ir.state(k).is_none() {
            return Err(format!("unknown place {k}"));
        }
    }
    let mut out = Marking::new();
    for s in &ir.states {
        let mut entries = BTreeMap::new();
        if let Some(v) = obj.get(&s.id) {
            match &s.ty {
                StateTy::Token | StateTy::Scalar(_) => {
                    let r = value(s.ty.value(), v).map_err(|e| format!("{}: {e}", s.id))?;
                    if !is_default(&r) {
                        entries.insert(vec![], r);
                    }
                }
                StateTy::Map { keys, value: vt } => {
                    flatten(&s.id, keys, *vt, v, &mut vec![], &mut entries)?;
                }
            }
        }
        out.insert(s.id.clone(), entries);
    }
    Ok(out)
}

fn flatten(
    state: &str,
    keys: &[Scalar],
    vt: Scalar,
    v: &Value,
    prefix: &mut Vec<String>,
    out: &mut BTreeMap<Vec<String>, String>,
) -> Result<(), String> {
    let Some((kt, rest)) = keys.split_first() else {
        let r = value(vt, v).map_err(|e| format!("{state}: {e}"))?;
        if !is_default(&r) {
            out.insert(prefix.clone(), r);
        }
        return Ok(());
    };
    let obj = v
        .as_object()
        .ok_or_else(|| format!("{state}: {v} is not a map"))?;
    for (k, inner) in obj {
        prefix.push(key(*kt, k).map_err(|e| format!("{state}: {e}"))?);
        flatten(state, rest, vt, inner, prefix, out)?;
        prefix.pop();
    }
    Ok(())
}

/// `Marking` without its empty states, for comparison.
fn nonempty(m: &Marking) -> Marking {
    m.iter()
        .filter(|(_, e)| !e.is_empty())
        .map(|(k, e)| (k.clone(), e.clone()))
        .collect()
}

/// A contract instantiated by (and administered by) `sender`.
struct Chain {
    app: App,
    addr: Addr,
}

impl Chain {
    fn new(net: &Net, sender: &str) -> Chain {
        let mut app = App::default();
        let code = (net.code)(&mut app);
        let addr = app
            .instantiate_contract(
                code,
                Addr::unchecked(sender),
                &json!({}),
                &[],
                "conformance",
                None,
            )
            .expect("instantiate");
        Chain { app, addr }
    }

    fn marking(&self) -> Marking {
        let r: Value = self
            .app
            .wrap()
            .query_wasm_smart(&self.addr, &json!({"marking": {}}))
            .expect("marking query");
        let mut out = Marking::new();
        for s in r["states"].as_array().expect("states") {
            let entries = s["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .map(|e| {
                    let keys = e["keys"]
                        .as_array()
                        .expect("keys")
                        .iter()
                        .map(|k| k.as_str().expect("key").to_string())
                        .collect();
                    (keys, e["value"].as_str().expect("value").to_string())
                })
                .collect();
            out.insert(s["state"].as_str().expect("state").to_string(), entries);
        }
        out
    }

    /// Writes `m` into the contract's storage, as its own `store_<state>`
    /// helpers lay it out: an `Item` per scalar or place, a `Map` per map
    /// state keyed by the address string or a uint256's 32 big-endian bytes.
    fn seed(&mut self, ir: &Ir, m: &Marking) {
        let mut st = self.app.contract_storage_mut(&self.addr);
        for s in &ir.states {
            let entries = &m[&s.id];
            let json_of = |t: Scalar, v: &str| -> Value {
                match t {
                    Scalar::Bool => Value::Bool(v == "true"),
                    _ => Value::String(v.to_string()),
                }
            };
            match &s.ty {
                StateTy::Token | StateTy::Scalar(_) => {
                    let item: Item<Value> = Item::new_dyn(s.id.clone());
                    item.remove(st.as_mut());
                    if let Some(v) = entries.get(&vec![]) {
                        item.save(st.as_mut(), &json_of(s.ty.value(), v)).unwrap();
                    }
                }
                StateTy::Map { keys, value } => {
                    for (k, v) in entries {
                        let raw: Vec<Vec<u8>> = k
                            .iter()
                            .zip(keys)
                            .map(|(k, t)| match t {
                                Scalar::Uint => {
                                    Uint256::from_str(k).unwrap().to_be_bytes().to_vec()
                                }
                                _ => k.as_bytes().to_vec(),
                            })
                            .collect();
                        let v = json_of(*value, v);
                        save_entry(st.as_mut(), &s.id, &raw, &v);
                    }
                }
            }
        }
    }
}

fn save_entry(st: &mut dyn Storage, ns: &str, k: &[Vec<u8>], v: &Value) {
    match k {
        [a] => Map::<&[u8], Value>::new_dyn(ns.to_string()).save(st, a, v),
        [a, b] => Map::<(&[u8], &[u8]), Value>::new_dyn(ns.to_string()).save(st, (a, b), v),
        [a, b, c] => {
            Map::<(&[u8], &[u8], &[u8]), Value>::new_dyn(ns.to_string()).save(st, (a, b, c), v)
        }
        _ => panic!("{ns}: {} keys", k.len()),
    }
    .unwrap()
}

/// What the contract made of a vector.
#[derive(Debug)]
enum Outcome {
    /// `marking_in` cannot be held by the contract's types (a negative
    /// count, a non-canonical key): no contract state is that marking.
    Unencodable(String),
    /// The contract refused the message.
    Rejected(Rejected),
    /// The contract fired the transition; `equal` is whether the marking it
    /// then reports is `marking_out` (`why` says how it is not).
    Accepted { equal: bool, why: String },
}

impl Outcome {
    fn valid(&self) -> bool {
        matches!(self, Outcome::Accepted { equal: true, .. })
    }

    fn describe(&self) -> String {
        match self {
            Outcome::Unencodable(e) => format!("marking_in not representable: {e}"),
            Outcome::Rejected(Rejected::Pflow(r)) => format!("rejected {r:?}"),
            // cw-multi-test's text is the whole message; its last line says why.
            Outcome::Rejected(Rejected::Other(t)) => {
                format!("message refused: {}", t.lines().last().unwrap_or_default())
            }
            Outcome::Accepted { equal: true, .. } => "accepted, marking_out matches".into(),
            Outcome::Accepted { equal: false, why } => format!("accepted, marking differs: {why}"),
        }
    }
}

/// The message field a binding becomes, typed by the transition's parameter
/// of that name if it has one; anything else passes through as written.
fn binding(t: Option<Scalar>, v: &Value) -> Value {
    match (t, v) {
        // Uint256 is a JSON string; "-5" and "2.5" are the contract's to refuse.
        (Some(Scalar::Uint), Value::Number(n)) => Value::String(n.to_string()),
        (Some(Scalar::Addr), Value::String(s)) => match addr(s) {
            Some(a) => Value::String(a),
            None => v.clone(),
        },
        _ => v.clone(),
    }
}

fn run(net: &Net, ir: &Ir, f: &Value) -> Outcome {
    let transition = f["transition"].as_str().unwrap();
    let bindings = f["bindings"].as_object().unwrap();
    let sender = match bindings
        .get("caller")
        .and_then(Value::as_str)
        .and_then(addr)
    {
        Some(a) if !a.is_empty() => a,
        _ => bech32_addr_make("cosmwasm", "conformance-sender"),
    };
    let action = ir.actions.iter().find(|a| a.id == transition);
    let mut fields = serde_json::Map::new();
    for (name, v) in bindings {
        if name == "caller" {
            continue;
        }
        let t = action
            .and_then(|a| a.params.iter().find(|p| &p.name == name))
            .map(|p| p.ty);
        fields.insert(snake(name), binding(t, v));
    }
    let msg = json!({ snake(transition): Value::Object(fields) });

    let marking_in = match encode_marking(ir, &f["marking_in"]) {
        Ok(m) => m,
        Err(e) => return Outcome::Unencodable(e),
    };
    let mut chain = Chain::new(net, &sender);
    chain.seed(ir, &marking_in);
    assert_eq!(
        nonempty(&chain.marking()),
        nonempty(&marking_in),
        "{}: the seeded contract does not report marking_in",
        f["name"]
    );

    if let Err(err) =
        chain
            .app
            .execute_contract(Addr::unchecked(&sender), chain.addr.clone(), &msg, &[])
    {
        let text = format!("{err:#}");
        return Outcome::Rejected(match parse_reject(&text) {
            Some(r) => Rejected::Pflow(r),
            None => Rejected::Other(text),
        });
    }
    let got = nonempty(&chain.marking());
    match encode_marking(ir, &f["marking_out"]) {
        Err(e) => Outcome::Accepted {
            equal: false,
            why: format!("marking_out is not a marking of this net: {e}"),
        },
        Ok(want) => {
            let want = nonempty(&want);
            let why = if got == want {
                String::new()
            } else {
                let states: BTreeSet<&String> = got.keys().chain(want.keys()).collect();
                states
                    .into_iter()
                    .filter(|s| got.get(*s) != want.get(*s))
                    .map(|s| {
                        format!(
                            "{s}: contract {:?}, marking_out {:?}",
                            got.get(s),
                            want.get(s)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            Outcome::Accepted {
                equal: got == want,
                why,
            }
        }
    }
}

/// The contract's verdict is the vector's, and for an invalid vector, for
/// the vector's reason.
fn agrees(f: &Value, o: &Outcome) -> bool {
    let expect = &f["expect"];
    if expect["valid"].as_bool().unwrap() {
        return o.valid();
    }
    let at = expect["at"].as_str().unwrap_or_default();
    let violation = expect["violation"].as_str().unwrap();
    let other =
        |needle: &str| matches!(o, Outcome::Rejected(Rejected::Other(t)) if t.contains(needle));
    match (violation, o) {
        ("marking_mismatch", Outcome::Accepted { equal: false, .. }) => true,
        ("malformed_marking", Outcome::Unencodable(_)) => true,
        ("malformed_marking", Outcome::Accepted { equal: false, .. }) => true,
        ("guard_false", Outcome::Rejected(Rejected::Pflow(Reject::GuardFailed { action, .. }))) => {
            action == at
        }
        ("guard_error", Outcome::Rejected(Rejected::Pflow(Reject::GuardFailed { action, .. }))) => {
            action == at
        }
        ("guard_error", _) => other("missing field"),
        ("underflow", Outcome::Rejected(Rejected::Pflow(Reject::Underflow { state }))) => {
            state == at
        }
        ("overflow", Outcome::Rejected(Rejected::Pflow(Reject::Overflow { state }))) => state == at,
        (
            "insufficient_tokens" | "inhibited",
            Outcome::Rejected(Rejected::Pflow(Reject::NotEnabled { .. })),
        ) => true,
        ("missing_binding", _) => other(&format!("missing field `{}`", snake(at))),
        ("binding_shadows_state", _) => other(&format!("unknown field `{}`", snake(at))),
        ("unknown_transition", _) => other(&format!("unknown variant `{}`", snake(at))),
        ("malformed_bindings", Outcome::Rejected(Rejected::Other(_))) => true,
        _ => false,
    }
}

#[test]
fn vectors_are_pinned() {
    let got = format!("{:x}", Sha256::digest(VECTORS.as_bytes()));
    assert_eq!(
        got, VECTORS_SHA256,
        "testdata/conformance.json drifted from the pinned pflow-cel vectors"
    );
    assert_eq!(vectors()["version"], 1);
}

/// Each compiled net is the committed contract: generating from the
/// vector's schema gives `generated/<dir>/` file for file (the schema's own
/// copy and its CID aside: the vectors' JSON leaves out fields such as
/// `kind: data` and `merkle_depth` that change the CID and not the contract).
#[test]
fn nets_compile_to_the_committed_contracts() {
    let v = vectors();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../generated");
    for n in NETS {
        let schema = schema_of(&v, n.name);
        let dir = root.join(n.dir);
        let committed: Schema =
            serde_json::from_str(&std::fs::read_to_string(dir.join("pflow/schema.json")).unwrap())
                .unwrap();
        let files = pflow_cosmwasm::generate(&schema, &Options::new(&format!("pflow-{}", n.dir)))
            .unwrap_or_else(|e| panic!("{}: {e}", n.name));
        // Written and rustfmt'd as `pflow-cosmwasm generate` does.
        let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("conformance-nets")
            .join(n.dir);
        let _ = std::fs::remove_dir_all(&out);
        pflow_cosmwasm::write_files(&out, &files).unwrap();
        let rs: Vec<_> = files
            .iter()
            .filter(|f| f.path.ends_with(".rs"))
            .map(|f| out.join(&f.path))
            .collect();
        let st = std::process::Command::new("rustfmt")
            .args(["--edition", "2021"])
            .args(&rs)
            .status()
            .expect("rustfmt");
        assert!(st.success(), "rustfmt failed on {}", n.name);
        for file in files.iter().filter(|f| f.path != "pflow/schema.json") {
            let want = std::fs::read_to_string(dir.join(&file.path)).unwrap();
            let got = std::fs::read_to_string(out.join(&file.path))
                .unwrap()
                .replace(&schema.cid(), &committed.cid());
            if let Some((g, w)) = got.lines().zip(want.lines()).find(|(g, w)| g != w) {
                panic!(
                    "{}: {} differs from generated/{}/{}:\n  generated: {g}\n  committed: {w}",
                    n.name, file.path, n.dir, file.path
                );
            }
            assert_eq!(got, want, "{}: {}", n.name, file.path);
        }
    }
}

/// A fresh contract reports each compiled net's initial marking.
#[test]
fn initial_markings() {
    let v = vectors();
    let mut checked = 0;
    for m in v["initial_markings"].as_array().unwrap() {
        let Some(n) = net(m["net"].as_str().unwrap()) else {
            continue;
        };
        let ir = ir_of(&schema_of(&v, n.name));
        let want = encode_marking(&ir, &m["marking"]).unwrap();
        let chain = Chain::new(n, &bech32_addr_make("cosmwasm", "conformance-sender"));
        assert_eq!(nonempty(&chain.marking()), nonempty(&want), "{}", n.name);
        checked += 1;
    }
    assert_eq!(checked, NETS.len());
}

#[test]
fn firings() {
    let v = vectors();
    let skip = skip();
    let refused = skip["nets"].as_object().unwrap();
    let skipped = skip["vectors"].as_object().unwrap();

    // The nets the skip list says the generator refuses: it still does, for
    // the reason given. One that compiles now must move into NETS.
    for (name, why) in refused {
        let err = pflow_cosmwasm::generate(&schema_of(&v, name), &Options::new("x"))
            .err()
            .unwrap_or_else(|| panic!("{name} compiles now: run its vectors (add it to NETS)"));
        let want = why["error"].as_str().unwrap();
        assert!(
            err.to_string().contains(want),
            "{name}: refused with {err:?}, skip.json says {want:?}"
        );
        assert!(net(name).is_none(), "{name} is both compiled and refused");
    }

    let firings = v["firings"].as_array().unwrap();
    let names: BTreeSet<&str> = firings
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), firings.len(), "vector names are unique");
    for name in skipped.keys() {
        assert!(
            names.contains(name.as_str()),
            "skip.json names {name}, which is not a vector"
        );
    }

    let mut ran = 0;
    let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    for f in firings {
        let name = f["name"].as_str().unwrap();
        let net_name = f["net"].as_str().unwrap();
        let entry = skipped.get(name);
        let kind = entry.map(|e| e["kind"].as_str().unwrap());
        match (net(net_name), kind) {
            (None, Some("net_refused")) => {
                assert!(
                    refused.contains_key(net_name),
                    "{name}: skipped as net_refused, but {net_name} is not in skip.json's nets"
                );
                *by_reason
                    .entry(format!("net refused: {net_name}"))
                    .or_default() += 1;
                continue;
            }
            (None, _) => failures.push(format!(
                "{name}: net {net_name} is neither compiled nor listed in skip.json"
            )),
            (Some(_), Some("net_refused")) => failures.push(format!(
                "{name}: skipped as net_refused, but {net_name} compiles"
            )),
            (Some(n), kind) => {
                let ir = ir_of(&schema_of(&v, n.name));
                let o = run(n, &ir, f);
                let ok = agrees(f, &o);
                ran += 1;
                let line = format!(
                    "{name:<40} expect {:<60} contract: {}",
                    f["expect"].to_string(),
                    o.describe()
                );
                match (kind, ok) {
                    (None, true) => println!("ok    {line}"),
                    (None, false) => {
                        println!("FAIL  {line}");
                        failures.push(format!(
                            "{name}: disagrees with pflow-cel: {}",
                            o.describe()
                        ));
                    }
                    (Some("known_disagreement"), false) => {
                        println!("known {line}");
                        *by_reason
                            .entry("known disagreement (run, still disagrees)".into())
                            .or_default() += 1;
                    }
                    (Some("known_disagreement"), true) => failures.push(format!(
                        "{name}: agrees with pflow-cel now: take it out of skip.json"
                    )),
                    (Some(k), _) => failures.push(format!("{name}: unknown skip kind {k}")),
                }
            }
        }
    }
    println!("conformance: {ran} vectors run; skipped: {by_reason:?}");
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    assert_eq!(
        ran, RUN_COUNT,
        "vectors run: a vector went missing, or a new one must be counted"
    );
}
