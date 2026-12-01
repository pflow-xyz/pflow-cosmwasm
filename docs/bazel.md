# Bazel in pflow-cosmwasm

The CosmWasm row of the standard x backend matrix in go-pflow's
`docs/bazel.md` (the design) and pflow-rs's `docs/bazel.md` (part 2). Cargo
stays primary: Cargo.toml, Cargo.lock and rust-toolchain.toml are the source
of truth, and `make verify` runs every cargo check first, unchanged. Bazel adds
hermetic per-target builds and tests, one row per canonical standard, so a
change to one standard (or its contract, or its vectors) re-verifies only that
row.

## Setup

- `MODULE.bazel`: rules_rust 0.75.0, Rust 1.99.1 (rust-toolchain.toml) with
  the `wasm32-unknown-unknown` standard library, Bazel 7.6.1; the same lines
  as pflow-rs, so actions share remote-cache keys.
- **pflow-rs comes in twice, at one rev.** Its crates are a crate_universe
  git dependency: Cargo.lock's git source at the rev Cargo.toml pins
  (35f827f), so Bazel builds exactly the pflow-tokenmodel,
  pflow-contract-manifest etc. that cargo does. Its Bazel module is a
  `bazel_dep(name = "pflow_rs")` + `git_override(commit = 35f827f…)`, for
  `@pflow_rs//standards:standards.bzl` (`STANDARDS`, `LEGACY_NETS`,
  `standard_id`, `net_slug`, `std_tags`), which `bazel/standards.bzl`
  re-exports beside the CosmWasm-only `standard_dir`; the copied lists are
  gone. `//:pins_test` (`bazel/pins_test.sh`) fails unless every Cargo.toml
  rev is the `git_override` commit and `bazel/pflow_rs_version.env` is the
  module's version.
- **Only Starlark crosses the module boundary.** pflow-rs's MODULE.bazel
  calls `crate.from_cargo(name = "crates")` with no `lockfile` (still so
  at 35f827f: `cargo_lockfile` only), and
  rules_rust 0.75 refuses that in a non-root module ("Transitive
  crate_universe repositories must ship a `lockfile = ...`"); the two hubs
  also share the name `crates`. So this repo's crate extension is
  `use_extension(..., isolate = True)` (`.bazelrc`:
  `common --experimental_isolated_extension_usages`), and pflow-rs's is never
  evaluated: loading a `.bzl` file does not need it, but any pflow-rs package
  that builds Rust does. That is why the conformance splitter
  (`bazel/tools/conformance_split.rs`) is still a copy of pflow-rs's
  `crates/pflow-cel/examples/conformance_split.rs`: referencing that source
  loads its package, which evaluates pflow-rs's crates and fails. Once
  pflow-rs's `crate.from_cargo` ships a `lockfile` (or its crate extension
  is a `dev_dependency`), drop the copy and the isolation flag, and build
  pflow-rs's `//crates/pflow-cel:conformance_split` or use
  `//backends/cel:split` directly.
- One patch, through a crate annotation: pflow-solidity `include_str!`s
  pflow-cel's `testdata/conformance.json` by a path outside its own crate,
  and crate_universe vendors each crate on its own.
  `bazel/patches/pflow-solidity-vectors.patch` reads the path from an env var
  the annotation sets.
- rules_rust reads `CARGO_PKG_VERSION` from each vendored crate's own
  Cargo.toml and cannot resolve pflow-rs's `version.workspace = true`, so it
  would be `0.0.0`, which pflow-contract-manifest writes into the manifests
  (`standards_sha256` changes). `bazel/pflow_rs_version.env` (an extra
  `rustc_env_files` entry on each pflow-rs crate; plain `rustc_env` does not
  override the crate's env file) sets the version at the pinned rev. Bump it
  with the rev.
- `.bazelrc` as pflow-rs's: Bzlmod only, a per-repo disk cache,
  `--config=remote`, `--config=gir` (the resource cap; turn it on in a
  gitignored `user.bazelrc`).

## Targets

- `//:pflow_cosmwasm` (generator library), `//:pflow-cosmwasm` (its CLI),
  `//harness`, `//conformance`, `//wasm-parity`: libraries and their tests
  (`bazel/rust.bzl`).
- `//contracts:<crate>`, `:<crate>_parity_test`, `:<crate>_wasm` for every
  committed crate under `generated/` (24: the 14 standards and 10 examples).
  `generated/` holds no BUILD files, because `make regen` rewrites it whole
  and `make check-generated` diffs it; the root package exports its files and
  `bazel/contracts_list.bzl` lists each crate's files. The root package fails
  to load when that list and `generated/` differ.
- `:<crate>_wasm` is the cdylib built for `//bazel/platforms:wasm32` through
  a transition that also sets Cargo's release profile (`bazel/wasm.bzl`:
  opt, fat LTO, one codegen unit, panic=abort, overflow checks on), with
  `.cargo/config.toml`'s wasm32 rustflags (`-C link-arg=--allow-undefined`,
  `-D warnings`). `CARGO_PRIMARY_PACKAGE=1` is set for it as cargo sets it,
  because cosmwasm-derive's `#[entry_point]` emits the wasm exports only then.
  It is not byte-identical to the cargo build, and is not meant to be (ERC20:
  327,145 bytes after wasm-opt, cargo's 327,227). What is checked is
  cosmwasm-check plus the parity walks and the vectors in cosmwasm-vm.
- **Same capabilities as cargo's.** The Bazel `.wasm` exported
  `requires_staking` and cargo's did not: crate_universe resolves features
  per target triple across the whole workspace, dev-dependencies included,
  and cw-multi-test (a dev-dependency of every contract, and a dependency of
  the harness) turns on cosmwasm-std's `staking`, as cosmwasm-vm does in
  wasm-parity. Every native-only dependency is now declared under
  `[target.'cfg(not(target_arch = "wasm32"))'.…]` (the generator's contract
  Cargo.toml; `harness/`, `conformance/`, `wasm-parity/`), which cargo
  treats exactly as before. crate_universe then resolves cosmwasm-std for
  `wasm32-unknown-unknown` without `staking` (MODULE.bazel.lock:
  `crate_features = [...] + select({<native triples>: ["staking"]})`), and
  the Bazel `ERC20.wasm` exports only `requires_iterator`, as cargo's does.
  No second crate_universe repo and no feature override.

Per standard (`//backends/cosmwasm`, `cosmwasm.bzl`; every target tagged
`std:<Name>` and `backend:cosmwasm`):

| Label | What |
|---|---|
| `:<Name>_codegen` | the generator's crate for it (`pflow-cosmwasm standards OUT --only pflow/<Name>`), formatted with the toolchain's rustfmt |
| `:<Name>_codegen_test` | that crate is the committed `generated/pflow-<name>` (`make check-generated`, per standard) |
| `:<Name>_conformance` | its slice of `conformance/testdata/conformance.json` against the committed contract in cw-multi-test; `skip.json` exactly for its vectors |
| `:<Name>_wasm` | `<Name>.wasm`: `//contracts:<crate>_wasm` lowered by wasm-opt as `scripts/build-wasm.sh` does |
| `:<Name>_wasm_check` | cosmwasm-check 3.0.11 on it |
| `:<Name>_wasm_test` | the seeded parity walks in cosmwasm-vm on it, and every vector of its slice, whose cosmwasm-vm verdict must be cw-multi-test's |
| `:<Name>_test` | suite: `//contracts:<crate>_parity_test`, `_codegen_test`, `_wasm_check`, `_wasm_test` |
| `:<Name>_verify` | `_conformance` + `_test` |

`:<Name>_conformance` and `:<Name>_wasm_test` compile one Bazel-only test
source each (`bazel/tests/standard_conformance.rs`, `standard_wasm.rs`) with
that standard's contract linked as `contract_under_test` (a rules_rust crate
alias). So each row links only its own contract, and a change to one contract
re-runs only its own row. They do not link the conformance crate, which
`include_str!`s the whole vectors file, so a vector edit would relink every
row. Instead they look the standard up in `standards::all()` themselves and
read `skip.json` as data. `:split` (`bazel/tools/conformance_split.rs`, a
copy of pflow-rs's, above) cuts the vectors per net and fails when
pflow-rs's `standards.bzl` (at the pinned rev) and the file differ.

The whole-file checks stay too: `//conformance:conformance_test` runs every
vector against every contract, `skip.json` exactly, and holds
`ontology/cosmwasm.json` and README.md's parity table to the verdicts.
`//conformance:scenarios_test` and the crates' own tests also run.

## Hermetic or not

- Hermetic: Rust and every crate (Cargo.lock), wasm32 std, binaryen
  version_133's wasm-opt (`http_archive` per host, the sha256s
  `scripts/tools.sh` pins), cosmwasm-check 3.0.11 (its crates.io `.crate`,
  sha256-pinned, built from the Cargo.lock it ships with its deps through
  crate_universe; a bin-only crate cannot be a crate_universe dependency).
- Not: the `sh_test`/genrule wrappers use the
  host's bash and coreutils. The
  codegen's rustfmt is the toolchain's, found by name among
  `current_rustfmt_files`. Linux x86_64 is the only host exercised (gir, CI).
- Not covered: the examples' codegen check (cargo's `make check-generated`
  covers it; the examples' contracts are built and parity-tested here),
  `make mutants`, clippy and rustfmt.

## `make verify`

`make verify` = the cargo checks (unchanged), then `verify-bazel`:
`bazel test //...` when bazelisk or bazel is on PATH, skipped with a note
otherwise, and `BAZEL=none` skips it. `STD=ERC20` slices it by tag. CI runs
the cargo half as before (`make verify BAZEL=none`) and the Bazel half as
its own `bazel` job (`make bazel-test`: `--lockfile_mode=error`).
