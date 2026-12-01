//! pflow-cel's conformance vectors against the committed contracts, and
//! what is written from the verdicts:
//!
//! - [`route`]: which committed contract (`generated/<dir>`) realizes a
//!   vector's net, or why none does;
//! - [`manifest`]: the ontology's realizations manifest for the canonical
//!   standards (`ontology/cosmwasm.json`, `pflow-contract-manifest` format
//!   1.2, stackdump/ontology-pflow-xyz `docs/contract-manifest.md`): for
//!   every net element what the contract realizes it with, read off the
//!   generator's IR (nothing is matched against the emitted text; the
//!   OpenZeppelin-named queries from `pflow_cosmwasm::oz`, the generator's
//!   own table), and
//!   every vector's standing against the contract;
//! - [`parity_table`]: the README's backend parity table, the CosmWasm
//!   column from that manifest, Solidity and CEL from pflow-rs's own.
//!
//! `tests/conformance.rs` runs the vectors and holds both files to what
//! it regenerates.

use std::collections::BTreeSet;
use std::path::PathBuf;

use pflow_cosmwasm::codegen::effect_doc;
use pflow_cosmwasm::ir::{self, Access, Effect, Ir};
use pflow_cosmwasm::{camel, snake, standard_dir, Options, Schema};
use pflow_cosmwasm_harness::vectors::{Class, Run};
use pflow_tokenmodel::standards::{self, Standard};
use serde_json::{json, Value};

/// pflow-rs's `crates/pflow-cel/testdata/conformance.json` (v5, pflow-rs
/// 35f827f), the same bytes as go-pflow's `cel/testdata`.
pub const VECTORS: &str = include_str!("../testdata/conformance.json");
/// The digest pflow-rs and go-pflow pin.
pub const VECTORS_SHA256: &str = "cc41a9b3041963527ee4cea6f77bf178ecd91ac5069608906b3ecd7db15ee379";
/// The vectors not checked as agreeing, each with its reason.
pub const SKIP: &str = include_str!("../skip.json");
/// The realizations manifest, relative to the repository root.
pub const MANIFEST: &str = "ontology/cosmwasm.json";

/// The format version the manifest is written in (`"version": 1.2`): 1.2
/// adds the artifact kinds `cosmwasm.query` (a view, or an interface
/// `QueryMsg::SupportsInterface` reports), `cosmwasm.statement` (an arc's
/// storage update) and `cosmwasm.constant` (a role id's literal).
pub const VERSION: f64 = 1.2;

/// The repository root.
pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("conformance.json is JSON")
}

pub fn skip() -> Value {
    serde_json::from_str(SKIP).expect("skip.json is JSON")
}

/// Where a vector's net leads.
#[derive(Debug, Clone)]
pub enum Route {
    /// A canonical standard: `generated/<dir>`, generated from `schema`
    /// (genesis parameters unsubstituted).
    Standard { dir: String, schema: Schema },
    /// An example net: `generated/<dir>`, whose `pflow/schema.json` is the
    /// vector's net.
    Example { dir: String, schema: Schema },
    /// The generator refuses the net, with this error.
    Refused(String),
    /// The generator compiles the net, but no committed contract is it.
    Missing,
}

fn committed_schema(dir: &str) -> Option<Schema> {
    let text =
        std::fs::read_to_string(root().join("generated").join(dir).join("pflow/schema.json"))
            .ok()?;
    serde_json::from_str(&text).ok()
}

/// The committed contract a vector net is, if any.
pub fn route(doc: &Value, net: &str) -> Route {
    if let Some(s) = standards::all().into_iter().find(|s| s.id == net) {
        return Route::Standard {
            dir: standard_dir(&s.id),
            schema: s.schema,
        };
    }
    let schema: Schema = serde_json::from_value(doc["nets"][net]["schema"].clone())
        .unwrap_or_else(|e| panic!("{net}: schema: {e}"));
    let cid = schema.cid();
    let mut dirs: Vec<String> = std::fs::read_dir(root().join("generated"))
        .expect("generated/")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    dirs.sort();
    for dir in dirs {
        if let Some(s) = committed_schema(&dir) {
            if s.cid() == cid {
                return Route::Example { dir, schema: s };
            }
        }
    }
    match pflow_cosmwasm::generate(&schema, &Options::new("x")) {
        Err(e) => Route::Refused(e.to_string()),
        Ok(_) => Route::Missing,
    }
}

fn el(net: &str, kind: &str, local: &str) -> String {
    format!("{net}#{kind}:{local}")
}

fn row(element: String, kind: &str, symbol: String, text: Option<String>) -> Value {
    json!({"element": element, "artifact_kind": kind, "symbol": symbol, "text": text})
}

fn row_key(v: &Value, first: &str) -> (String, String, String) {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    (s(first), s("artifact_kind"), s("symbol"))
}

/// The arc an effect is, by the format's arc id: the place and the
/// transition, in the arc's direction, with `~k` for the k-th arc between
/// the same pair (`seen` counts the pairs met so far, in effect order).
fn arc_local(
    a: &str,
    e: &Effect,
    seen: &mut std::collections::BTreeMap<(String, String), usize>,
) -> String {
    let input = matches!(
        e,
        Effect::TokenIn { .. } | Effect::Sub { .. } | Effect::Clear { .. }
    );
    let pair = if input {
        (e.state().to_string(), a.to_string())
    } else {
        (a.to_string(), e.state().to_string())
    };
    let k = seen.entry(pair.clone()).or_insert(0);
    *k += 1;
    if *k == 1 {
        format!("{}->{}", pair.0, pair.1)
    } else {
        format!("{}->{}~{k}", pair.0, pair.1)
    }
}

/// What the contract of standard `s` realizes, element by element; an
/// event a transition emits that the standard does not declare goes to
/// `undeclared` as (transition, event, execute function).
fn realizations(
    s: &Standard,
    ir: &Ir,
    lib: &str,
    dir: &str,
    undeclared: &mut Vec<(String, String, String)>,
) -> Vec<Value> {
    let net = s.id.as_str();
    let ids: BTreeSet<String> = standards::element_ids(&s.id, &s.schema)
        .into_iter()
        .collect();
    let contract =
        std::fs::read_to_string(root().join("generated").join(dir).join("src/contract.rs"))
            .unwrap_or_default();
    let mut rs = Vec::new();
    for st in &ir.states {
        rs.push(row(
            el(net, "place", &st.id),
            "cosmwasm.state_item",
            format!("{lib}::state::{}", snake(&st.id).to_ascii_uppercase()),
            None,
        ));
    }
    for a in &ir.actions {
        let f = snake(&a.id).trim_end_matches('_').to_string();
        let exec = format!("{lib}::contract::execute_{f}");
        rs.push(row(
            el(net, "transition", &a.id),
            "cosmwasm.execute_msg",
            format!("{lib}::msg::ExecuteMsg::{}", camel(&a.id)),
            None,
        ));
        rs.push(row(
            el(net, "transition", &a.id),
            "cosmwasm.test",
            format!("generated/{dir}/tests/parity.rs::fires_{f}"),
            None,
        ));
        if !a.guard.trim().is_empty() {
            rs.push(row(
                el(net, "guard", &a.id),
                "cosmwasm.check",
                exec.clone(),
                Some(a.guard.clone()),
            ));
        }
        let rules: BTreeSet<usize> = pflow_tokenmodel::acl::clause_rules(
            &s.schema,
            s.schema.action_by_id(&a.id).expect("action"),
        )
        .into_iter()
        .map(|r| r.index)
        .collect();
        for (i, text) in a.clause_texts.iter().enumerate() {
            let n = i + 1;
            let local = format!("{}/{n}", a.id);
            let err = match &a.clause_errors[i] {
                Some(e) => e.error.clone(),
                None => "PflowGuardFalse".into(),
            };
            let mut elements = vec![el(net, "clause", &local)];
            if rules.contains(&n) {
                elements.push(el(net, "acl", &local));
            }
            for e in elements {
                rs.push(row(
                    e.clone(),
                    "cosmwasm.check",
                    exec.clone(),
                    Some(text.clone()),
                ));
                rs.push(row(
                    e,
                    "cosmwasm.error",
                    format!("{lib}::error::ContractError::{err}"),
                    None,
                ));
            }
        }
        let modifier = match &a.access {
            Access::Anyone => None,
            Access::Owner => Some((
                "onlyOwner",
                "onlyOwner".to_string(),
                "OwnableUnauthorizedAccount",
            )),
            Access::Role(_, w) => Some((
                "onlyRole",
                format!("onlyRole({w})"),
                "AccessControlUnauthorizedAccount",
            )),
        };
        if let Some((m, text, oz)) = modifier {
            let e = el(net, "acl", &format!("{}/{m}", a.id));
            let err = if ir.declares(oz) { oz } else { "Unauthorized" };
            rs.push(row(e.clone(), "cosmwasm.check", exec.clone(), Some(text)));
            rs.push(row(
                e,
                "cosmwasm.error",
                format!("{lib}::error::ContractError::{err}"),
                None,
            ));
        }
        for ev in std::iter::once(&a.event).chain(a.emits.iter().map(|em| &em.event)) {
            let e = el(net, "event", ev);
            if ids.contains(&e) {
                rs.push(row(
                    e,
                    "cosmwasm.event",
                    exec.clone(),
                    Some(format!("wasm-{ev}")),
                ));
            } else {
                undeclared.push((el(net, "transition", &a.id), ev.clone(), exec.clone()));
            }
        }
        // Arcs: each effect is the storage update of one arc (1.2).
        let mut seen = std::collections::BTreeMap::new();
        for e in &a.effects {
            let id = el(net, "arc", &arc_local(&a.id, e, &mut seen));
            if ids.contains(&id) {
                rs.push(row(
                    id,
                    "cosmwasm.statement",
                    exec.clone(),
                    Some(effect_doc(e)),
                ));
            }
        }
    }
    for em in &ir.genesis_events {
        rs.push(row(
            el(net, "event", &em.event),
            "cosmwasm.event",
            format!("{lib}::contract::instantiate"),
            Some(format!("wasm-{}", em.event)),
        ));
    }
    // Views and ERC-165 interfaces: the query surface (1.2).
    for v in &ir.views {
        rs.push(row(
            el(net, "view", &v.name),
            "cosmwasm.query",
            format!("{lib}::msg::QueryMsg::{}", camel(&v.name)),
            Some(format!("returns {}", v.returns)),
        ));
    }
    for (name, iid) in &ir.interfaces {
        rs.push(row(
            el(net, "interface", name),
            "cosmwasm.query",
            format!("{lib}::msg::QueryMsg::SupportsInterface"),
            Some(format!("interface_id == \"{iid}\" /* {name} */")),
        ));
    }
    // OpenZeppelin-named queries beside the place queries (pflow_cosmwasm::oz):
    // each on every place it reads, its text OZ's function.
    for z in pflow_cosmwasm::oz::queries(ir) {
        for p in &z.places {
            let e = el(net, "place", p);
            if ids.contains(&e) {
                rs.push(row(
                    e,
                    "cosmwasm.query",
                    format!("{lib}::msg::QueryMsg::{}", z.variant),
                    Some(z.signature.clone()),
                ));
            }
        }
    }
    // Roles: the bytes32 id, as the literal the contract writes (1.2).
    for r in &s.schema.roles {
        let lit = format!("\"{}\"", r.id);
        if contract.contains(&lit) {
            rs.push(row(
                el(net, "role", &r.name),
                "cosmwasm.constant",
                format!("{lib}::contract"),
                Some(lit),
            ));
        }
    }
    rs
}

/// Why an element no row realizes has none.
fn gap_reason(kind: &str, local: &str, lib: &str) -> String {
    match kind {
        "arc" => "no storage update in its transition's execute function is this arc".into(),
        "constraint" => "an invariant over every key of a place: not checked on chain; the conformance vectors check it firing by firing".into(),
        "role" => format!("the contract ({lib}::contract) never writes this role's bytes32 id: no transition's access or guard names it, and no genesis grants it"),
        "view" => format!("no {lib}::msg::QueryMsg variant is the view {local}"),
        "interface" => format!(
            "{lib}::msg::QueryMsg::SupportsInterface does not report it"
        ),
        "event" => "declared, and no transition of the net emits it".into(),
        _ => "the generated contract has nothing for it".into(),
    }
}

/// One standard's entry.
fn net_entry(s: &Standard, runs: &[Run], suite: &str) -> Value {
    let dir = standard_dir(&s.id);
    let lib = snake(&dir);
    let ir = match ir::build(&s.schema) {
        Ok(ir) => ir,
        Err(e) => {
            return json!({"net": s.id, "status": "refused", "reason": e.to_string(),
                "file": null, "realizations": [], "extras": [], "gaps": [], "vectors": []})
        }
    };
    let mut undeclared = Vec::new();
    let mut rs = realizations(s, &ir, &lib, &dir, &mut undeclared);
    rs.sort_by_key(|a| row_key(a, "element"));
    rs.dedup();
    let realized: BTreeSet<String> = rs
        .iter()
        .map(|r| r["element"].as_str().unwrap().to_string())
        .collect();
    let mut gaps = Vec::new();
    for id in standards::element_ids(&s.id, &s.schema) {
        if realized.contains(&id) {
            continue;
        }
        let (kind, local) = id
            .split_once('#')
            .and_then(|(_, k)| k.split_once(':'))
            .expect("an element id");
        gaps.push(json!({"element": id, "reason": gap_reason(kind, local, &lib)}));
    }
    gaps.sort_by(|a, b| a["element"].as_str().cmp(&b["element"].as_str()));
    let extra = |kind: &str, symbol: &str, note: &str| {
        json!({"attached_to": s.id, "artifact_kind": kind,
            "symbol": format!("{lib}::{symbol}"), "text": null, "note": note})
    };
    let mut extras = vec![
        extra("cosmwasm.error", "error::ContractError::PflowGuardError", "the guard has no value: int64 overflow or a division by zero (the firing rule's guard_error)"),
        extra("cosmwasm.error", "error::ContractError::PflowUnderflow", "the firing rule's underflow"),
        extra("cosmwasm.error", "error::ContractError::PflowOverflow", "the firing rule's overflow: a place above int64"),
        extra("cosmwasm.error", "error::ContractError::PflowGuardFalse", "a guard clause (1-based, as written) is false and the standard maps no error to it; OpenZeppelin's own error where it names one"),
        extra("cosmwasm.error", "error::ContractError::PflowInsufficientTokens", "the firing rule's insufficient_tokens: a token place lacks what an input or read arc takes"),
        extra("cosmwasm.error", "error::ContractError::PflowInhibited", "the firing rule's inhibited: an inhibitor arc's place holds its weight"),
        extra("cosmwasm.error", "error::ContractError::PflowCapacityExceeded", "the firing rule's capacity_exceeded: a token place above its capacity"),
        extra("cosmwasm.error", "error::ContractError::MalformedBindings", "a message field the transition cannot take: an integer outside int64, a malformed address or bytes32, batch lists of different lengths"),
    ];
    if ir.actions.iter().any(|a| a.callback().is_some()) {
        extras.push(extra("cosmwasm.error", "error::ContractError::Refused", "settled in reply: the receiver refused (the callback clause's error), or it accepted and an arc had failed"));
        extras.push(extra(
            "cosmwasm.state_item",
            "state::PENDING",
            "a receiver callback in flight, settled by reply",
        ));
    }
    for m in &ir.meta {
        extras.push(extra(
            "cosmwasm.state_item",
            &format!("state::META_{}", snake(&m.name).to_ascii_uppercase()),
            "a deployment parameter only the declared views read",
        ));
    }
    for (t, ev, exec) in undeclared {
        extras.push(json!({"attached_to": t, "artifact_kind": "cosmwasm.event",
            "symbol": exec, "text": format!("wasm-{ev}"),
            "note": format!("the event {ev} the transition emits, which the standard does not declare (no #event:{ev} element)")}));
    }
    extras.sort_by_key(|a| row_key(a, "attached_to"));
    let mut vs: Vec<Value> = runs
        .iter()
        .filter(|r| r.net == s.id)
        .map(|r| {
            let t = s
                .schema
                .action_by_id(&r.transition)
                .map(|_| el(&s.id, "transition", &r.transition));
            let mut row = json!({"id": r.name, "suite": suite, "transition": t, "expect": r.expect,
                "contract": r.contract, "result": r.class.result()});
            if let Class::NotACall(c) = &r.class {
                row["not_a_call"] = json!(c);
            }
            row
        })
        .collect();
    vs.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    json!({
        "net": s.id, "status": "generated", "reason": null,
        "file": format!("generated/{dir}"),
        "realizations": rs, "extras": extras, "gaps": gaps, "vectors": vs,
    })
}

/// The sha256 of pflow-rs's standards dump (pflow-contract-manifest).
pub fn standards_sha256() -> String {
    let std = pflow_contract_manifest::to_canonical(&pflow_contract_manifest::standards());
    pflow_contract_manifest::sha256_hex(std.as_bytes())
}

/// The realizations manifest over `standards::all()`, from the runs.
pub fn manifest(runs: &[Run], suite: &str) -> Value {
    let mut nets: Vec<Value> = standards::all()
        .iter()
        .map(|s| net_entry(s, runs, suite))
        .collect();
    nets.sort_by(|a, b| a["net"].as_str().cmp(&b["net"].as_str()));
    json!({
        "format": "pflow-contract-manifest",
        "version": VERSION,
        "kind": "realizations",
        "backend": "cosmwasm",
        "provenance": {
            "builder": format!("pflow-cosmwasm {}", env!("CARGO_PKG_VERSION")),
            "build_target": "cosmwasm",
            "source_repo": "pflow-xyz/pflow-cosmwasm",
            "source_path": "src",
            "checked_by": "make verify: every vector against each contract in cw-multi-test (conformance/), and again against the built .wasm in cosmwasm-vm (wasm-parity/), which must give the same verdicts",
        },
        "standards_sha256": standards_sha256(),
        "nets": nets,
    })
}

/// The manifest as committed: canonical JSON.
pub fn manifest_text(runs: &[Run], suite: &str) -> String {
    pflow_contract_manifest::to_canonical(&manifest(runs, suite))
}

/// The README's backend parity table: one row per standard, each cell
/// "transitions realized · vectors agreeing / run" (with known
/// disagreements and vectors no call can express noted), as pflow-rs
/// writes it, with the CosmWasm column from `cosmwasm`.
pub fn parity_table(cosmwasm: &Value) -> String {
    let all = pflow_contract_manifest::all();
    let sol: Value = serde_json::from_str(&all[1].1).expect("solidity.json");
    let cel: Value = serde_json::from_str(&all[2].1).expect("cel.json");
    let net = |m: &Value, id: &str| -> Option<Value> {
        m["nets"]
            .as_array()?
            .iter()
            .find(|n| n["net"] == id)
            .cloned()
    };
    let transitions = |n: &Value, kind: &str| -> usize {
        n["realizations"]
            .as_array()
            .map(|rs| {
                rs.iter()
                    .filter(|r| {
                        r["artifact_kind"] == kind
                            && r["element"]
                                .as_str()
                                .is_some_and(|e| e.contains("#transition:"))
                    })
                    .map(|r| r["element"].as_str().unwrap().to_string())
                    .collect::<BTreeSet<_>>()
                    .len()
            })
            .unwrap_or(0)
    };
    let cell = |n: Option<Value>, kind: &str, pass: &str, total: usize| -> String {
        let Some(n) = n else { return "—".into() };
        let vs = n["vectors"].as_array().cloned().unwrap_or_default();
        let count = |r: &str| vs.iter().filter(|v| v["result"] == r).count();
        let mut c = format!(
            "{}/{total} · {}/{}",
            transitions(&n, kind),
            count(pass),
            vs.len()
        );
        let mut notes = Vec::new();
        if count("known_disagreement") > 0 {
            notes.push(format!("{} known", count("known_disagreement")));
        }
        if count("not_a_contract_call") > 0 {
            notes.push(format!("{} n/a", count("not_a_contract_call")));
        }
        if !notes.is_empty() {
            c.push_str(&format!(" ({})", notes.join(", ")));
        }
        c
    };
    let mut t = String::from(
        "| # | standard | [Solidity](https://github.com/pflow-xyz/pflow-rs/blob/main/docs/solidity.md) | [Anchor](https://github.com/pflow-xyz/pflow-solana) | CosmWasm (this repo) | [CEL](https://github.com/pflow-xyz/pflow-rs/blob/main/docs/cel-validation.md) |\n|---|---|---|---|---|---|\n",
    );
    for (i, st) in standards::all().iter().enumerate() {
        let total = st.schema.actions.len();
        t.push_str(&format!(
            "| {} | `{}` | {} | pending | {} | {} |\n",
            i + 1,
            st.id,
            cell(net(&sol, &st.id), "solidity.function", "agree", total),
            cell(
                net(cosmwasm, &st.id),
                "cosmwasm.execute_msg",
                "agree",
                total
            ),
            cell(net(&cel, &st.id), "cel.firing", "pass", total),
        ));
    }
    t
}

/// The markers the README keeps the denominator table between.
pub const DENOMINATOR_BEGIN: &str =
    "<!-- denominator table: generated by `make manifest`, do not edit -->";
pub const DENOMINATOR_END: &str = "<!-- end denominator table -->";

/// The shared denominator (pflow-rs README, R3) for this backend: per
/// standard, its conformance vectors, how many ran, agreed and disagreed
/// (known disagreements), and how many are no call here, by `not_a_call`
/// class; from the manifest.
pub fn denominator_table(cosmwasm: &Value) -> String {
    let mut t = String::from(
        "| # | standard | vectors | run | agree | disagree | not a call (by class) |\n|---|---|---:|---:|---:|---:|---|\n",
    );
    let mut sums = [0usize; 5];
    for (i, st) in standards::all().iter().enumerate() {
        let vs: Vec<Value> = cosmwasm["nets"]
            .as_array()
            .and_then(|ns| ns.iter().find(|n| n["net"] == st.id.as_str()))
            .and_then(|n| n["vectors"].as_array().cloned())
            .unwrap_or_default();
        let count = |r: &str| vs.iter().filter(|v| v["result"] == r).count();
        let mut classes: std::collections::BTreeMap<String, usize> = Default::default();
        for v in vs.iter().filter(|v| v["result"] == "not_a_contract_call") {
            *classes
                .entry(v["not_a_call"].as_str().unwrap_or("?").to_string())
                .or_default() += 1;
        }
        let na: usize = classes.values().sum();
        let (a, d) = (count("agree"), count("known_disagreement"));
        let cell = if na == 0 {
            "0".to_string()
        } else {
            let by: Vec<String> = classes.iter().map(|(c, n)| format!("`{c}` {n}")).collect();
            format!("{na} ({})", by.join(", "))
        };
        for (s, x) in sums.iter_mut().zip([vs.len(), a + d, a, d, na]) {
            *s += x;
        }
        t.push_str(&format!(
            "| {} | `{}` | {} | {} | {a} | {d} | {cell} |\n",
            i + 1,
            st.id,
            vs.len(),
            a + d
        ));
    }
    t.push_str(&format!(
        "| | **all** | **{}** | **{}** | **{}** | **{}** | **{}** |\n",
        sums[0], sums[1], sums[2], sums[3], sums[4]
    ));
    t
}

/// `doc` with the denominator table between its markers replaced; `None`
/// when the markers are missing.
pub fn with_denominator_table(doc: &str, table: &str) -> Option<String> {
    let b = doc.find(DENOMINATOR_BEGIN)? + DENOMINATOR_BEGIN.len();
    let e = doc[b..].find(DENOMINATOR_END)? + b;
    Some(format!("{}\n\n{}\n{}", &doc[..b], table, &doc[e..]))
}

/// `doc` with the table between pflow-rs's markers replaced.
pub fn with_parity_table(doc: &str, table: &str) -> Option<String> {
    pflow_contract_manifest::with_parity_table(doc, table, "")
}

/// The markers the README keeps the table between.
pub use pflow_contract_manifest::{PARITY_BEGIN, PARITY_END};

/// Whether a class is a pass for the manifest.
pub fn passes(c: &Class) -> bool {
    matches!(c, Class::Agree)
}
