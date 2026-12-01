# pflow-cosmwasm

CosmWasm contracts from pflow token models: a Petri net goes in, and a
CosmWasm contract (Rust, `cosmwasm-std` + `cw-storage-plus`) comes out,
together with the tests that check the contract behaves like the net. It is
the third pflow contract backend, beside
[pflow-solidity](https://github.com/pflow-xyz/pflow-rs/tree/main/crates/pflow-solidity)
(EVM) and [pflow-solana](https://github.com/pflow-xyz/pflow-solana) (Anchor),
and it generates from the same schemas.

Three backends written independently, each reproducing the same net's
behaviour on its own chain, are evidence that the net is right, not only that
one compiler is.

The net stays the source of truth. The generated contract is a function of
it, and so are its tests: every contract ships with cw-multi-test tests that
fire seeded random walks on the net (in pflow) and on the contract side by
side, and require the same outcome at every step.

```sh
make verify   # generator tests, freshness, clippy, parity, mutants, wasm32 + cosmwasm-check, parity in cosmwasm-vm
```

Nothing here deploys anywhere: the contracts run in cw-multi-test and in
cosmwasm-vm's test instance, locally. Not on crates.io.

## What `make verify` checks

| Step | What it proves |
|---|---|
| `tools` | Installs the pinned `wasm-opt` (binaryen version_133, sha256-checked) and `cosmwasm-check` 3.0.11 into `.tools/`. |
| `fmt`, `clippy` | The generator and every generated contract are rustfmt-clean and clippy-clean (`-D warnings`). |
| `check-generated` | `generated/` is exactly what `examples/` generates today. A hand edit or a stale generation fails. |
| `test`: generator | Guard translation (on pflow-tokenmodel's shared guard AST), type inference, refusals, names, the reject-tag reader. |
| `test`: Runtime cross-check | The reference machine the parity tests trust is held to pflow-rs itself: every step it accepts is replayed through `pflow_tokenmodel::Runtime::execute_with_bindings`, and every numeric map state must come out equal (`tests/runtime_crosscheck.rs`). Token places are fired by Runtime directly. |
| `test`: parity | Each contract's generated `tests/parity.rs`, in cw-multi-test: a mixed random walk plus one walk focused on each transition, 3 seeds x 300 steps each. At every step net and contract both accept, or both refuse with the same `ContractError` (same variant, same guard clause); the markings are equal; an accepted step emits the transition's `wasm-<Event>` with `caller`, `seq` and every argument. Every transition must fire, and every guard clause must reject, at least once. |
| `conformance` | pflow-cel's language-neutral conformance vectors (sha256-pinned), each fired on the contract in cw-multi-test from the vector's `marking_in`: the contract's accept/reject and resulting marking must match the vector, for the vector's reason. See [Conformance](#conformance-with-pflow-cel). |
| `mutants` | Contracts are broken on purpose: a guard off by one, the admin check removed, an input arc dropped, an inhibitor misread (parity tests must fail), and a guard off by one and an inhibitor misread against the conformance vectors (they must fail). A test that cannot fail checks nothing. |
| `wasm` | Every contract builds to `wasm32-unknown-unknown` (`--locked`), is lowered for the CosmWasm VM (below) and passes `cosmwasm-check`. |
| `wasm-parity` | The same parity walks again, against those `.wasm` files executed in cosmwasm-vm 3.0.11: the bytes a chain would run, not the native build. |

### Toolchain

| | version |
|---|---|
| Rust | 1.99.1 (`rust-toolchain.toml`, with the wasm32 target) |
| cosmwasm-std, cosmwasm-schema, cosmwasm-vm | 3.0.11 |
| cw-storage-plus, cw-multi-test | 3.0.1 |
| cosmwasm-check | 3.0.11 |
| binaryen `wasm-opt` | version_133 |
| pflow-rs | `10e3500` (git rev in `Cargo.toml`) |

Everything else is pinned by `Cargo.lock`, and every cargo call in the
Makefile passes `--locked`.

Two things the pinned Rust needs for CosmWasm, both in this repo rather than
left to the reader:

- rust-lld no longer leaves undefined symbols alone, and cosmwasm-std's host
  imports (`db_read`, `abort`, ...) are undefined by design:
  `.cargo/config.toml` passes `--allow-undefined` for the wasm32 target only.
- rustc now emits bulk-memory, sign-extension and non-trapping float-to-int
  instructions, which cosmwasm-vm 3.0 rejects. `scripts/build-wasm.sh` lowers
  them with `wasm-opt --llvm-memory-copy-fill-lowering
  --llvm-nontrapping-fptoint-lowering --signext-lowering`, and `wasm-parity`
  then checks that the lowered contract still behaves like the net.

## Usage

```sh
cargo run -- generate examples/bitwrap-erc20.json out/erc20 [--crate-name NAME] [--privileged mint,...]
```

The input is pflow-tokenmodel schema JSON (as `pflow_tokenmodel::erc` and
Go's `json.Marshal` write it) or the pflow-dsl S-expression form. The output
is a contract crate:

```
Cargo.toml
pflow/schema.json    the schema it was generated from (its CID is in the contract)
pflow/contract.json  crate, wasm name, model CID, admin-only transitions
src/msg.rs           InstantiateMsg, ExecuteMsg (one variant per transition), QueryMsg
src/state.rs         one Item/Map per state, with load_/store_ helpers
src/contract.rs      instantiate, execute (one fn per transition), query
src/error.rs         ContractError
tests/parity.rs      the cw-multi-test parity tests
```

## Example

bitwrap's ERC-20 `transfer`: guard `balances[from] >= amount && to !=
address(0)`, an input arc `balances[from]` and an output arc `balances[to]`.

```rust
// msg.rs
pub enum ExecuteMsg {
    /// Fires `transfer`.
    ///
    /// Guard: `balances[from] >= amount && to != address(0)`
    ///
    /// Arcs:
    /// - `balances[from] -= amount`
    /// - `balances[to] += amount`
    Transfer { from: String, to: String, amount: Uint256 },
    // ...
}

// contract.rs
pub fn execute_transfer(deps: DepsMut, info: MessageInfo, from: String, to: String, amount: Uint256)
    -> Result<Response, ContractError> {
    let caller = info.sender.to_string();
    let from = valid_addr(deps.api, from)?;
    let to = valid_addr(deps.api, to)?;

    // Guard, one check per && clause.
    let st: &dyn Storage = deps.storage;
    if !(load_balances(st, &from)? >= amount) {
        return Err(guard_failed("transfer", 0, "balances[from] >= amount"));
    }
    if to.is_empty() {
        return Err(guard_failed("transfer", 1, "to != address(0)"));
    }

    // Arcs: inputs, then outputs.
    // balances[from] -= amount
    let v = load_balances(deps.storage, &from)?
        .checked_sub(amount)
        .map_err(|_| ContractError::Underflow { state: "balances".into() })?;
    store_balances(deps.storage, &from, v)?;
    // balances[to] += amount
    // ... checked_add, then the wasm-Transfer event with seq, caller, from, to, amount
}
```

On the wire it is the usual CosmWasm JSON:
`{"transfer": {"from": "cosmwasm1...", "to": "cosmwasm1...", "amount": "5"}}`.
`{"marking": {}}` returns every state's non-default entries, and
`{"model": {}}` returns the net's name, version, pflow CID and the admin.

## How a net becomes a contract

| Net | Contract |
|---|---|
| token state (a place) | `Item<Uint256>`, set to the place's initial tokens by `instantiate` |
| scalar data state (`uint256`, `address`, `bool`) | `Item<Uint256 / String / bool>` |
| map data state `map[K1]..map[Kn]V` (n <= 3) | `Map<(K1, .., Kn), V>`: an address key is `&str`, a `uint256` key its 32 big-endian bytes. A key at its default value (0, `address(0)`, `false`) is removed, so an absent entry reads as zero, as an unset Solidity mapping slot does. |
| transition | one `ExecuteMsg` variant and one `execute_<id>` fn; its fields are the transition's parameters, typed from the arcs (key and value types) and then the guard |
| guard | one check per top-level `&&` clause, translated from the guard's AST: `ContractError::GuardFailed { action, clause, expr }` |
| input arc from a token state | the firing rule: `NotEnabled` unless tokens >= weight, then consume |
| read arc / inhibitor arc | `NotEnabled` unless tokens >= weight / tokens < weight; nothing consumed |
| output arc to a token state | produce `weight`, checked (`Overflow`) |
| data arc, numeric | `-=` / `+=` the arc's value (a parameter, default `amount`, or a literal such as bitwrap's `1`), checked: `Underflow` / `Overflow` |
| data arc, `address` / `bool` | input clears the entry; output stores the value (default `to` / `isApproved`) |
| `caller` | `info.sender` |
| `address(0)` | the empty string; any other address argument must pass `addr_validate` |
| privileged transitions (`mint`, as go-pflow's `onlyOwner` list) | `Unauthorized` unless the sender is the admin set at `instantiate` |
| event | `Event::new(<event_id or Id>)` (`wasm-Transfer` on chain) with `seq`, `caller` and every argument; plus the `action` attribute |
| `uint256` | `cosmwasm_std::Uint256`. The reference uses `u128`; the walks stay far below 2^128. |

Every `ContractError` but `Std` starts its message with a tag,
`[pflow:guard_failed action=transfer clause=0]`, because cw-multi-test 3 and
a chain's tx log keep only the error's text. The parity tests compare that
tag with the reference's reject.

Guards are parsed by `pflow_tokenmodel::guard`, the lexer, parser and AST
(go-pflow's, ported) that pflow-solidity and pflow-cel use too; `src/guard.rs`
only adds what this backend refuses and the canonical clause text. The
translator refuses what a contract would compute differently from pflow: `/`
and `%` (go-pflow's guard evaluator divides as float64), fractional literals,
unary minus, string literals, field access, and any function but
`address(0)`.

## Parity with pflow-solidity and pflow-solana

The canonical standards (`pflow_tokenmodel::standards::all()`) on each
backend, each cell "transitions realized · conformance vectors agreeing /
run" (known disagreements and vectors no contract call can express noted).
The CosmWasm column is this repo's `ontology/cosmwasm.json`; Solidity and
CEL are pflow-rs's manifests at the pinned rev.

<!-- parity table: generated by `make contract-manifests`, do not edit -->

| # | standard | [Solidity](https://github.com/pflow-xyz/pflow-rs/blob/main/docs/solidity.md) | [Anchor](https://github.com/pflow-xyz/pflow-solana) | CosmWasm (this repo) | [CEL](https://github.com/pflow-xyz/pflow-rs/blob/main/docs/cel-validation.md) |
|---|---|---|---|---|---|
| 1 | `pflow/Ownable` | 2/2 · 10/10 | pending | 2/2 · 10/10 | 2/2 · 10/10 |
| 2 | `pflow/AccessControl` | 3/3 · 10/10 | pending | 3/3 · 10/10 | 3/3 · 10/10 |
| 3 | `pflow/AccessControlEnumerable` | 3/3 · 10/10 | pending | 3/3 · 10/10 | 3/3 · 10/10 |
| 4 | `pflow/ERC20` | 8/8 · 25/25 | pending | 8/8 · 25/25 | 8/8 · 25/25 |
| 5 | `pflow/ERC721` | 9/9 · 27/29 (2 n/a) | pending | 9/9 · 27/29 (2 n/a) | 9/9 · 29/29 |
| 6 | `pflow/ERC1155` | 10/10 · 31/35 (4 n/a) | pending | 10/10 · 31/35 (4 n/a) | 10/10 · 35/35 |
| 7 | `pflow/ERC2612` | 9/9 · 26/28 (2 n/a) | pending | 9/9 · 26/28 (2 n/a) | 9/9 · 28/28 |
| 8 | `pflow/ERC1363` | 11/11 · 30/33 (3 n/a) | pending | 11/11 · 30/33 (3 n/a) | 11/11 · 33/33 |
| 9 | `pflow/ERC4626` | 11/11 · 33/35 (2 n/a) | pending | 11/11 · 33/35 (2 n/a) | 11/11 · 35/35 |
| 10 | `pflow/ERC4907` | 10/10 · 27/29 (2 n/a) | pending | 10/10 · 27/29 (2 n/a) | 10/10 · 29/29 |
| 11 | `pflow/ERC5192` | 9/9 · 26/28 (2 n/a) | pending | 9/9 · 26/28 (2 n/a) | 9/9 · 28/28 |
| 12 | `pflow/ERC5725` | 11/11 · 29/33 (4 n/a) | pending | 11/11 · 28/33 (5 n/a) | 11/11 · 33/33 |
| 13 | `pflow/ZKPoll` | 6/6 · 25/26 (1 n/a) | pending | 6/6 · 26/26 | 6/6 · 26/26 |
| 14 | `pflow/Combined` | 31/31 · 70/80 (10 n/a) | pending | 31/31 · 69/80 (11 n/a) | 31/31 · 80/80 |

<!-- end parity table -->

All three backends generate from the same nets in `pflow_tokenmodel::erc`.
`examples/` holds those schemas byte for byte (the go-pflow and bitwrap-io
JSON that pflow-rs pins in `erc-goldens.lock`; sha256 below), plus `tickets`,
this repo's own net with token states, and `cel-gate`, pflow-cel's Gate
conformance net (copied from its vectors). The columns follow pflow-solidity's
`docs/solidity.md`. "Fires" counts steps the net and the contract both
accepted, and "rejects" counts steps both refused with the same error, over
all walks of the native parity tests (`wasm-parity` repeats them in
cosmwasm-vm with the same counts). "Constraints the net breaks" evaluates the
schema's constraints on the net's marking after every step, which the
contract's marking equals.

| Example | Origin | compiles | fires tests | rejects tests | untested transitions | constraints the net breaks |
|---|---|---|---|---|---|---|
| `go-pflow-erc20` | go-pflow ERC20Token | yes | 2612 | 2788 | none | none (`conservation`, `non_negative` hold in every marking) |
| `go-pflow-erc721` | go-pflow ERC721Token | yes | 1886 | 3514 | none | `ownership`, in 115 of 900 markings of the mixed walk (see below) |
| `go-pflow-erc1155` | go-pflow ERC1155Token | yes | 2099 | 3301 | none | none (`conservation` holds in every marking) |
| `go-pflow-testtoken` | go-pflow TestToken | yes | 1627 | 3773 | none | none (`conservation` holds in every marking) |
| `go-pflow-counter` | go-pflow Counter | yes | 2574 | 126 | none | (no constraints) |
| `bitwrap-erc20` | bitwrap ERC20 | yes | 2612 | 2788 | none | (no constraints) |
| `bitwrap-erc721` | bitwrap ERC721 | yes | 1801 | 3599 | none | (no constraints) |
| `bitwrap-erc1155` | bitwrap ERC1155 | yes | 3596 | 3604 | none | (no constraints) |
| `tickets` | this repo (token states) | yes | 1436 | 4864 | none | none (`seats_conserved` holds in every marking) |
| `cel-gate` | pflow-cel Gate (token states) | yes | 2477 | 2023 | none | (no constraints; its capacities are not in the schema, see below) |
| ERC4626 | bitwrap | refused | | | | guard calls `maxWithdraw(owner)`, which has no translation |
| ERC5725 | bitwrap | refused | | | | `VestingSchedule` struct state has no CosmWasm mapping yet |
| ZKPoll | bitwrap | refused | | | | `weight` is used as both an integer and a bool |
| Combined | bitwrap | refused | | | | `VestingSchedule` struct state |

"Untested transitions": every transition fires at least once in every
contract's walks, and every guard clause rejects at least once in its
transition's focused walk (`Report::assert_covered`). `approve` and
`setApprovalForAll` have no guard, so only access control, token inputs or
decrements could refuse them, and they have none.

`tickets` has no ERC counterpart. It is here because the ERC nets have no
token states, apart from Counter: it exercises weighted arcs (`buyPair` takes
2 seats), read arcs (`open`), inhibitor arcs (`paused`), constant-value data
arcs and a three-clause guard.

How the three backends map the same net:

| | pflow-solidity | pflow-solana | pflow-cosmwasm |
|---|---|---|---|
| target | Solidity ^0.8.20 contract | Anchor 1.2.2 program | CosmWasm contract, cosmwasm-std 3.0 |
| state | contract storage | `Marking` PDA plus one PDA per map entry | `Item` per scalar/place, `Map` per map state (cw-storage-plus) |
| transition | `function` | instruction | `ExecuteMsg` variant |
| integers | `uint256` | `u64`, checked | `Uint256`, checked |
| guard | `require(cond, "message")` per clause | `require!(cond, PflowError::{Action}Guard{n})` per clause | `ContractError::GuardFailed { action, clause, expr }` per clause |
| caller | `msg.sender` | the signer | `info.sender` |
| access control | `onlyOwner` (`mint`) | `marking.authority` (`mint`) | admin set at `instantiate` (`mint`) |
| event | `event X(epoch, seq, ..)` | `#[event] XEvent { seq, caller, .. }` | `wasm-X` event: `seq`, `caller`, every argument |
| value-less address / bool output arc | `to` / `isApproved` | `to` / `isApproved` | `to` / `isApproved` |
| consumed address / bool entry | deleted | cleared (and not created if absent) | removed |
| validation | generated Foundry tests | generated LiteSVM tests plus a trace | generated cw-multi-test walks, the same walks in cosmwasm-vm, a Runtime cross-check, mutants |

## What the nets leave open

These are models as their authors wrote them, faults included. All three
backends reproduce them, which is the point: the net is the place to fix
them, not the code generator.

- **go-pflow ERC-721 breaks `ownership`.** `setApprovalForAll` has no guard,
  so anyone can make themselves an operator for `address(0)`, and then
  `transferFrom(from = address(0))` passes the guard for a token that was
  never minted (`owners[t] == address(0) == from`). Its balance arcs also
  carry no value, so they move `amount`, not 1. The first breaking step the
  walk finds: seed 2, step 163, `{"transfer_from": {"amount": "0", "from": "",
  "to": <caller>, "token_id": "3"}}`.
- **bitwrap ERC-721 `burn` takes `from` without tying it to
  `owners[tokenId]`**, so a burn can decrement someone else's balance. The
  walks see it as later `Underflow` rejects on that account.
- **ERC-20 `approve` (both origins) sets anyone's allowance.** `owner` is a
  parameter, not the caller. `transfer` likewise has no `caller == from`
  guard.

## Conformance with pflow-cel

`conformance/testdata/conformance.json` is pflow-cel's language-neutral
vector file, byte for byte (pflow-rs `crates/pflow-cel/testdata`, go-pflow
`cel/testdata`; sha256 `408e9412…`, pinned by the test). A firing vector
gives a net, a transition, bindings, `marking_in` and a proposed
`marking_out`, and says whether that firing is valid. `make conformance`
runs every vector whose net this backend compiles (`conformance/tests/conformance.rs`):

1. The net must compile to the committed contract (`generated/<example>/`,
   file for file), and a fresh contract must report the net's initial marking.
2. `marking_in` is written into the contract's storage and read back through
   `Marking {}`. A vector address `0x…` is `MockApi::addr_make("0x…")`;
   `address(0)` is `""`. A marking the contract's types cannot hold (a
   negative count, a key such as `"07"`) is a reject.
3. The transition is executed as the JSON message a client sends, its fields
   the bindings; `caller` is the sender, and also the admin (access control
   is not part of the vectors).
4. Valid iff the contract accepts and then reports `marking_out`. That must
   equal the vector's `valid`. An invalid vector must also fail for its
   reason: `guard_false` as `GuardFailed` of that transition, `underflow` as
   `Underflow` of that state, `insufficient_tokens`/`inhibited` as
   `NotEnabled`, a missing or unknown binding or transition as a message the
   contract cannot read, `marking_mismatch` as accepted with a different
   marking (so a tampered `marking_out` is one the contract's real output
   does not equal).

46 of the 74 vectors run, and 42 agree. Everything else is in
`conformance/skip.json` with its reason, and the test fails if a vector is
neither run nor listed, or if a listed one changes status:

| skipped | vectors | why |
|---|---|---|
| net refused: pflow-cel Shop | 22 | string-keyed map, signed `int` place, string literals, `len()` |
| net refused: bitwrap ZKPoll | 4 | `weight` is both a uint256 and a bool |
| net refused: bitwrap ERC5725 | 1 | `VestingSchedule` struct state, guard call `vestedAmount()` |
| net refused: bitwrap ERC4626 | 1 | guard calls `maxWithdraw()` / `maxRedeem()` |
| known disagreement (run) | 4 | below |

The four known disagreements are findings, kept running so a fix shows up:

- `gate-pair-over-capacity`, `gate-refill-at-capacity`: the Gate net caps
  `ready` and `done` at 3, but the cap lives beside the schema, not in it.
  pflow-tokenmodel's `Schema` has no capacity, so the contract fires past it.
- `erc721-go-pflow-mint`: go-pflow's ERC-721 `mint` arc into `owners`
  names no value. pflow-cel takes go-pflow's default `amount` (a uint) and
  refuses it; this backend, like pflow-solidity and pflow-solana, stores `to`.
- `erc20-transfer-shadowing`: a binding named `balances` is refused by
  pflow-cel. The contract's messages (cosmwasm-schema 3.0.11 `cw_serde`, no
  `deny_unknown_fields`) drop unknown fields, so the contract fires
  `transfer`. Its verdict only matches because this vector's `marking_out`
  says nothing moved.

## The examples' sources

Copied byte for byte from pflow-rs `crates/pflow-tokenmodel/tests/fixtures/erc/`
at `f00a6f7`, unchanged at `10e3500` (written there from go-pflow `2a9a0e5` and bitwrap-io `eac38b1`,
both MIT, by `scripts/erc-goldens.sh`):

| file | from | sha256 |
|---|---|---|
| `bitwrap-erc20.json` | `bitwrap/ERC20.schema.json` | `65ed7565…` |
| `bitwrap-erc721.json` | `bitwrap/ERC721.schema.json` | `666b92f9…` |
| `bitwrap-erc1155.json` | `bitwrap/ERC1155.schema.json` | `54f09d14…` |
| `go-pflow-erc20.json` | `go-pflow/ERC20Token.schema.json` | `865c0c3b…` |
| `go-pflow-erc721.json` | `go-pflow/ERC721Token.schema.json` | `3d41ae4c…` |
| `go-pflow-erc1155.json` | `go-pflow/ERC1155Token.schema.json` | `de7b626f…` |
| `go-pflow-testtoken.json` | `go-pflow/TestToken.schema.json` | `144d165e…` |
| `go-pflow-counter.json` | `go-pflow/Counter.schema.json` | `baf18a6b…` |

`cel-gate.json` is the `pflow-cel/Gate` net's `schema` from
`conformance/testdata/conformance.json`, pretty-printed (sha256 `ddcbba9d…`); its
capacities are not part of a schema and are left out.

## Not done yet

- Struct states (`VestingSchedule`), guard functions (`maxWithdraw`) and
  array (batch) parameters are refused, not translated.
- Place capacities: the schema has none, so the contracts enforce none
  (the two Gate capacity vectors).
- Messages accept unknown fields (`cw_serde` does not deny them), so a stray
  or state-shadowing binding is ignored rather than refused.
- The `.wasm` builds are checked, not reproducible byte for byte across
  hosts: `target/contracts/checksums.txt` records this host's hashes only.
- No JSON Schema export for the messages (`cosmwasm-schema`'s `write_api`).

## License

MIT. See `LICENSE`.
