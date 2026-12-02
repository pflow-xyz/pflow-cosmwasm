# pflow-cosmwasm

CosmWasm contracts from pflow token models: a Petri net goes in, and a
CosmWasm contract (Rust, `cosmwasm-std` + `cw-storage-plus`) comes out,
together with the tests that hold the contract to the net. It is a pflow
contract backend beside
[pflow-solidity](https://github.com/pflow-xyz/pflow-rs/tree/main/crates/pflow-solidity)
(EVM, the reference) and [pflow-solana](https://github.com/pflow-xyz/pflow-solana)
(Anchor), and it generates from the same nets: the 14 canonical standards
of `pflow_tokenmodel::standards::all()` (`pflow/Ownable`, `pflow/ERC20`,
... `pflow/Combined`), which say what OpenZeppelin 5.x and the EIPs do,
plus the go-pflow and bitwrap examples.

The net stays the source of truth. The generated contract is a function of
it, and so are its tests: every contract ships with cw-multi-test walks that
fire the same seeded transactions on pflow's firing rule
(`pflow_tokenmodel::Runtime`) and on the contract, step by step, and every
contract is run against every pflow-cel conformance vector of its net, in
cw-multi-test and again as built `.wasm` in cosmwasm-vm.

```sh
make verify   # fmt, freshness, clippy, parity walks, conformance v6 (vectors and traces), manifest, mutants, wasm32 + cosmwasm-check, the same in cosmwasm-vm
```

Nothing here deploys anywhere: the contracts run in cw-multi-test and in
cosmwasm-vm's test instance, locally. Not on crates.io.

## What `make verify` checks

| Step | What it proves |
|---|---|
| `tools` | Installs the pinned `wasm-opt` (binaryen version_133, sha256-checked) and `cosmwasm-check` 3.0.11 into `.tools/`. |
| `fmt`, `clippy` | The generator, the harness and every generated contract are rustfmt-clean and clippy-clean (`-D warnings`). |
| `check-generated` | `generated/` is exactly what the generator writes today from `standards::all()` and `examples/`. A hand edit or a stale generation fails. |
| `test` | Generator unit tests, and each contract's generated `tests/parity.rs` in cw-multi-test (the harness is `harness/`): a mixed walk and one walk focused on each transition (three seeds; a focused walk first builds up state, and takes more seeds until its transition fires). At every step pflow and the contract both fire, or both refuse with the same violation kind at the same place, binding or transition **and the same OpenZeppelin error**; the markings are equal; a firing emits the transition's event with exactly its standard attributes (no extra ones), and the `emits` events whose condition holds. At deployment and after every walk: the genesis events, every declared view (`name`, `tokenURI`, ...) over the marking, `supportsInterface`, and every OpenZeppelin-named query (`balanceOf`, `ownerOf`, `hasRole`, ...) at every key the marking holds and at missing ones, against an oracle computed from the marking with OZ's semantics (`harness/src/oz.rs`). Every transition must fire. |
| `conformance` | pflow-cel's conformance vectors v6 (sha256-pinned): all 666 firings, and the 166 traces (1,484 steps) of the net's bounded reachability graph replayed on one deployment each with the state carried, in cw-multi-test (below). Then `ontology/cosmwasm.json` and this README's parity table are regenerated from the verdicts and must equal the committed ones. Also scripted scenarios no random walk reaches, replayed with the walks' checks (`conformance/tests/scenarios.rs`: AccessControlEnumerable's swap-and-pop when a member other than the last is revoked or renounces, pflow-rs's own script). |
| `mutants` | Contracts broken on purpose (a clause off by one, `onlyOwner` opened, the wrong clause's OZ error, a receiver's answer read backwards, swap-and-pop forgetting a position (against the scenario), the permit digest changed; and four against the vectors, one of them a `reply` that names a failing effect over the receiver's refusal, which only the v5 `receiver-refuses-effect` vectors catch): the tests must fail. A test that cannot fail checks nothing. |
| `wasm` | Every contract builds to `wasm32-unknown-unknown` (`--locked`), is lowered for the CosmWasm VM (below) and passes `cosmwasm-check`. |
| `wasm-parity` | The walks and the vectors again, against those `.wasm` files in cosmwasm-vm 3.0.11 (a receiver and `reply` played by the harness): every vector's verdict must be the one the manifest records from cw-multi-test. |

### Toolchain

| | version |
|---|---|
| Rust | 1.99.1 (`rust-toolchain.toml`, with the wasm32 target) |
| cosmwasm-std, cosmwasm-schema, cosmwasm-vm | 3.0.11 |
| cw-storage-plus, cw-multi-test | 3.0.1 |
| cosmwasm-check | 3.0.11 |
| binaryen `wasm-opt` | version_133 |
| pflow-rs | `0c80157` (main: standards v2.2, conformance v6, manifest 1.2; git rev in `Cargo.toml`) |

Everything else is pinned by `Cargo.lock`, and every cargo call in the
Makefile passes `--locked`.

Two things the pinned Rust needs for CosmWasm, both in this repo:

- rust-lld no longer leaves undefined symbols alone, and cosmwasm-std's host
  imports (`db_read`, `abort`, ...) are undefined by design:
  `.cargo/config.toml` passes `--allow-undefined` for the wasm32 target only.
- rustc emits bulk-memory, sign-extension and non-trapping float-to-int
  instructions, which cosmwasm-vm 3.0 rejects. `scripts/build-wasm.sh` lowers
  them with `wasm-opt --llvm-memory-copy-fill-lowering
  --llvm-nontrapping-fptoint-lowering --signext-lowering`, and `wasm-parity`
  then checks that the lowered contract still behaves like the net.

## Usage

```sh
cargo run -- standards out/            # one crate per canonical standard: out/pflow-erc20, ...
cargo run -- generate examples/bitwrap-erc20.json out/erc20 [--crate-name NAME]
```

`generate` reads pflow-tokenmodel schema JSON or the pflow-dsl S-expression
form. A crate is:

```
Cargo.toml
pflow/schema.json    the schema it was generated from (its CID is in the contract)
pflow/contract.json  crate, wasm name, model CID
src/msg.rs           InstantiateMsg, ExecuteMsg (one variant per transition), QueryMsg, ReceiverMsg
src/state.rs         one Item/Map per place, with load_/store_/read_ helpers
src/contract.rs      instantiate, execute (one fn per transition), reply, query
src/error.rs         ContractError: pflow's violations and the standard's custom errors
src/pflow.rs         pflow's integers and CEL's guard semantics
src/permit.rs        ERC-2612's EIP-712 digest and signer (when a net has a permit)
src/verifier.rs      the stub proof verifier (when a net has a verifier binding)
tests/parity.rs      the walks
```

## How a standard becomes a contract

| Net | Contract |
|---|---|
| place `map[K1]..map[Kn]V` (n <= 3), scalar or token place | `Map<(K1, .., Kn), V>` / `Item<V>` (cw-storage-plus). An address key is its bech32 string, a `uint256` key its 32 big-endian bytes, a bytes32 its `0x` hex. A value at zero is removed, so an absent entry reads as zero, as an unset Solidity slot. A declared struct (`VestingSchedule`) is a `cw_serde` struct with `Default`, unknown fields refused. |
| transition | one `ExecuteMsg` variant (`deny_unknown_fields`, as pflow refuses an unknown binding) and one `execute_<id>`. Its fields are the net's bindings, typed from the arcs and the guard: what the guard pins (ERC-20 `current`, AccessControlEnumerable's `index` and `moved`) is part of the message and checked, not derived. A batch arc's lists are `Vec<Uint256>`, applied entry by entry, their lengths checked. |
| genesis parameters | `InstantiateMsg`. `string` and `uint8` ones (`name`, `decimals`, `baseURI`) are stored for the views. |
| access modifier `onlyOwner` / `onlyRole(R)` | checked first: `owner` / `roles[R][caller]` as cw-storage-plus state, never an admin; `OwnableUnauthorizedAccount` / `AccessControlUnauthorizedAccount(account, neededRole)` when the net declares them. |
| guard | one check per top-level `&&` clause, in OpenZeppelin's check order as the net writes it, with CEL's semantics (`false && error` is false, int64 arithmetic). The refusal is the first clause that does not hold, as pflow names it: its custom error from `Action.errors` with OZ's arguments (`ERC20InsufficientBalance(sender, balance, needed)`), else `PflowGuardFalse { clause }`. |
| `clock` binding | `env.block.time` in seconds. |
| `view` binding | computed in the contract from its own state: ERC-4626 `maxWithdraw` / `maxRedeem`, ERC-5725 `vestedPayout` at the block time. |
| `signature` binding (ERC-2612 `signer`) | the message carries `pubkey` and `signature`; `secp256k1_verify` over the EIP-712 digest of `Permit(owner, spender, value, nonces[owner], deadline)` gives the signer's address, `address(0)` for a malformed signature, an `s` above half the order, or one that does not verify; the guard requires `signer == owner` (`ERC2612InvalidSigner`). EIP-712 on Cosmos: `EIP712Domain(string name,string version,string chainId,string verifyingContract)`, addresses hashed as bech32 strings. |
| `callback` binding | a `SubMsg` to the receiver's hook (`ReceiverMsg::OnErc721Received`, ...), settled in `reply`: accepted iff the receiver answers with an `accepted` attribute naming the hook. A receiver that is not a contract accepts (ERC-721/1155) or refuses (ERC-1363). Since pflow checks the whole guard before the effect, a later false clause or a failing arc waits for the receiver's answer, and the receiver's refusal wins. |
| `verifier` binding (ZKPoll) | a **stub**: the proof is `sha256` over the public inputs, standing where a Groth16 verifier would be queried (`src/verifier.rs`). |
| arcs | inputs, then outputs, with the firing rule's bounds (`PflowUnderflow`, `PflowOverflow` at int64); token places check enablement and capacities (`PflowInsufficientTokens`, `PflowInhibited`, `PflowCapacityExceeded`). A value-less bool arc stores `isApproved`, which the message may leave out (`true`), as pflow reads it. |
| event | `Event::new(<event>)` (`wasm-Transfer` on chain) with the net's `event_bindings` in the declared parameter order and nothing else (no sequence number: the chain orders events); `Action.emits` add events when their condition holds (ERC-5192 `Locked` on a locking `safeMint`); `Schema.genesis_events` are emitted by `instantiate` (`RoleAdminChanged`). A net that declares `RoleAdminChanged`, holds `roleAdmin` and emits it nowhere (`pflow/AccessControl`, `pflow/AccessControlEnumerable`, whose one role is `DEFAULT_ADMIN_ROLE`) emits `RoleAdminChanged(DEFAULT_ADMIN_ROLE, DEFAULT_ADMIN_ROLE, DEFAULT_ADMIN_ROLE)` at `instantiate`: the admin relation the deployment starts with. OpenZeppelin's AccessControl emits nothing there (its admin of `DEFAULT_ADMIN_ROLE` is implicit). |
| declared views | `QueryMsg` variants: `Name {}`, `Symbol {}`, `Decimals {}`, `TokenUri { token_id }` (`concat($baseURI, tokenId)`, refused with `ERC721NonexistentToken` for an unminted token), `Uri { id }`. |
| ERC-165 | `QueryMsg::SupportsInterface { interface_id }`: true iff the id (the Solidity interface id, `0x` and 8 hex digits, any case) is one of the net's `interfaces`, IERC165 included. CosmWasm has no ERC-165; the ids name the Solidity interfaces whose functions this contract's messages and queries stand for, so a client can ask either backend the same question. |
| marking | `QueryMsg::Marking {}` (every place's non-zero entries), a point query per place, `QueryMsg::Model {}` (name, version, pflow CID). |
| OpenZeppelin getters | beside the place queries, `QueryMsg` variants under OZ's names wherever the standard's net holds the data (`src/oz.rs`, pflow-solidity's rules): `BalanceOf`, `Allowance`, `TotalSupply`, `Owner`, `OwnerOf`, `GetApproved`, `IsApprovedForAll`, `HasRole`, `GetRoleAdmin`, `GetRoleMember`, `GetRoleMemberCount`, ERC-1155 `BalanceOf { account, id }` / `BalanceOfBatch` / `TotalSupply { id }`, ERC-4626 `TotalAssets` / `ConvertToShares` / `MaxWithdraw` / `MaxRedeem`. 1:1 with OZ's getter, including its behaviour on a missing key: `OwnerOf` / `GetApproved` of an unowned token is `ERC721NonexistentToken`, ERC-721 `BalanceOf` of `address(0)` (`""`) is `ERC721InvalidOwner`, `BalanceOfBatch` of lists of different lengths is `ERC1155InvalidArrayLength`, `GetRoleMember` past the count is OZ's out-of-bounds panic (`Panic(0x32)`). `Owner {}`, `TotalSupply {}` and `TotalAssets {}` are the place queries of the same name. `pflow/Combined`'s prefixed parts (`vestOwners`, `vaultTotalAssets`) get none; its unprefixed ERC-20 part gets the ERC-20 getters. |

The refusals that are pflow's own carry the error names every pflow backend
uses (pflow-rs `docs/backends.md`): `PflowGuardFalse { clause }`,
`PflowInsufficientTokens`, `PflowInhibited`, `PflowCapacityExceeded`,
`PflowGuardError`, `PflowUnderflow`, `PflowOverflow`; a clause or access check
the standard maps to an OpenZeppelin error raises OZ's name. Every
`ContractError` but `Std` also starts its message with a tag naming the
violation kind in the same spelling,
`[pflow:PflowGuardFalse at=transfer clause=2] ERC20InsufficientBalance(...)`,
because cw-multi-test 3 and a chain's tx log keep only the error's text (an
inherent difference: the EVM keeps the revert data); the harness reads the
violation kind, the place and the custom error from it.

## Parity with pflow-solidity and pflow-solana

The canonical standards on each backend, each cell "transitions realized ·
conformance vectors agreeing / run" (known disagreements and vectors no
contract call can express noted). The CosmWasm column is this repo's
`ontology/cosmwasm.json`; Solidity and CEL are pflow-rs's manifests at the
pinned rev (`make manifest` regenerates the table).

<!-- parity table: generated by `make contract-manifests`, do not edit -->

| # | standard | [Solidity](https://github.com/pflow-xyz/pflow-rs/blob/main/docs/solidity.md) | [Anchor](https://github.com/pflow-xyz/pflow-solana) | CosmWasm (this repo) | [CEL](https://github.com/pflow-xyz/pflow-rs/blob/main/docs/cel-validation.md) |
|---|---|---|---|---|---|
| 1 | `pflow/Ownable` | 2/2 · 10/10 | pending | 2/2 · 10/10 | 2/2 · 10/10 |
| 2 | `pflow/AccessControl` | 3/3 · 11/11 | pending | 3/3 · 11/11 | 3/3 · 11/11 |
| 3 | `pflow/AccessControlEnumerable` | 3/3 · 11/11 | pending | 3/3 · 11/11 | 3/3 · 11/11 |
| 4 | `pflow/ERC20` | 8/8 · 30/30 | pending | 8/8 · 30/30 | 8/8 · 30/30 |
| 5 | `pflow/ERC721` | 9/9 · 44/46 (2 n/a) | pending | 9/9 · 44/46 (2 n/a) | 9/9 · 46/46 |
| 6 | `pflow/ERC1155` | 10/10 · 57/61 (4 n/a) | pending | 10/10 · 56/61 (5 n/a) | 10/10 · 61/61 |
| 7 | `pflow/ERC2612` | 9/9 · 33/35 (2 n/a) | pending | 9/9 · 32/35 (3 n/a) | 9/9 · 35/35 |
| 8 | `pflow/ERC1363` | 11/11 · 50/53 (3 n/a) | pending | 11/11 · 50/53 (3 n/a) | 11/11 · 53/53 |
| 9 | `pflow/ERC4626` | 11/11 · 41/43 (2 n/a) | pending | 11/11 · 41/43 (2 n/a) | 11/11 · 43/43 |
| 10 | `pflow/ERC4907` | 10/10 · 44/46 (2 n/a) | pending | 10/10 · 44/46 (2 n/a) | 10/10 · 46/46 |
| 11 | `pflow/ERC5192` | 9/9 · 44/46 (2 n/a) | pending | 9/9 · 44/46 (2 n/a) | 9/9 · 46/46 |
| 12 | `pflow/ERC5725` | 11/11 · 39/43 (4 n/a) | pending | 11/11 · 38/43 (5 n/a) | 11/11 · 43/43 |
| 13 | `pflow/ZKPoll` | 6/6 · 23/24 (1 n/a) | pending | 6/6 · 23/24 (1 n/a) | 6/6 · 24/24 |
| 14 | `pflow/Combined` | 31/31 · 123/133 (10 n/a) | pending | 31/31 · 121/133 (12 n/a) | 31/31 · 133/133 |

<!-- end parity table -->

Where the CosmWasm column differs from Solidity's, it is by the shared
`not_a_call` classes each backend can express (pflow-rs `docs/backends.md`,
rows 7 and 15):

- `timestamp_range` (`ERC2612/permit/now-1000000000000`,
  `ERC5725/revoke/now-1000000000000` and its Combined twin): a block time of
  10^12 seconds is past what a CosmWasm `Timestamp` (nanoseconds in a u64)
  holds. The EVM's `uint256` timestamp (`vm.warp`) can.
- `zero_caller` (`ERC1155/burn/guard_false-ERC1155InvalidSender` and its
  Combined twin): no key signs for the empty address, so no CosmWasm message
  has it as sender. Foundry's `vm.prank(address(0))` sends one.

## One denominator

Every backend counts against the same vectors (pflow-rs README, R3): per
standard, its conformance vectors v5, how many this backend ran, how many
agree and how many are known disagreements, and how many are no call here,
by the shared `not_a_call` class (conformance v5's vocabulary; this
backend's classes and why are in `conformance/skip.json`). From
`ontology/cosmwasm.json`.

<!-- denominator table: generated by `make manifest`, do not edit -->

| # | standard | vectors | run | agree | disagree | not a call (by class) |
|---|---|---:|---:|---:|---:|---|
| 1 | `pflow/Ownable` | 10 | 10 | 10 | 0 | 0 |
| 2 | `pflow/AccessControl` | 11 | 11 | 11 | 0 | 0 |
| 3 | `pflow/AccessControlEnumerable` | 11 | 11 | 11 | 0 | 0 |
| 4 | `pflow/ERC20` | 30 | 30 | 30 | 0 | 0 |
| 5 | `pflow/ERC721` | 46 | 44 | 44 | 0 | 2 (`missing_binding` 2) |
| 6 | `pflow/ERC1155` | 61 | 56 | 56 | 0 | 5 (`missing_binding` 4, `zero_caller` 1) |
| 7 | `pflow/ERC2612` | 35 | 32 | 32 | 0 | 3 (`missing_binding` 2, `timestamp_range` 1) |
| 8 | `pflow/ERC1363` | 53 | 50 | 50 | 0 | 3 (`missing_binding` 3) |
| 9 | `pflow/ERC4626` | 43 | 41 | 41 | 0 | 2 (`missing_binding` 2) |
| 10 | `pflow/ERC4907` | 46 | 44 | 44 | 0 | 2 (`missing_binding` 2) |
| 11 | `pflow/ERC5192` | 46 | 44 | 44 | 0 | 2 (`missing_binding` 2) |
| 12 | `pflow/ERC5725` | 43 | 38 | 38 | 0 | 5 (`missing_binding` 4, `timestamp_range` 1) |
| 13 | `pflow/ZKPoll` | 24 | 23 | 23 | 0 | 1 (`missing_binding` 1) |
| 14 | `pflow/Combined` | 133 | 121 | 121 | 0 | 12 (`missing_binding` 10, `timestamp_range` 1, `zero_caller` 1) |
| | **all** | **592** | **555** | **555** | **0** | **37** |

<!-- end denominator table -->

## Conformance with pflow-cel

`conformance/testdata/conformance.json` is pflow-cel's vector file v5, byte
for byte (pflow-rs `crates/pflow-cel/testdata` at 0c80157, go-pflow
`cel/testdata`; sha256 `cc41a9b3…`, pinned by the test). A vector gives a
net, a transition, bindings, `marking_in` and a proposed `marking_out`, and
says whether that firing is valid, else the violation and, for a standard's
refusal, the custom error OpenZeppelin raises. `make conformance` runs every
vector of every net the generator compiles (`harness/src/vectors.rs`):

1. The committed contract is deployed with the walks' genesis arguments,
   its genesis marking cleared and `marking_in` written in its place, and
   read back through `Marking {}`. A vector's address `0x…` is the Cosmos
   account of a secp256k1 key derived from it, so any account can sign a
   permit; `address(0)` is `""`.
2. The transition is executed as the JSON message a client sends: the
   bindings as its fields, `caller` as the sender, the block time at the
   vector's `now`, a permit signed by the vector's `signer`, a receiver
   contract at the callback's account (never the caller, in v5) answering
   as the vector says.
3. The contract's verdict must be the vector's: valid and then reporting
   `marking_out` (a tampered `marking_out` must differ where the vector
   says), or refused with the same violation kind at the same place,
   binding or transition, and the same OpenZeppelin error, the v4
   per-clause refusals (`<Name>/<t>/clause-<n>-<Error>`) and the v5
   multi-failure refusals (below) included.

A vector some backend cannot send carries `not_a_call`, the classes of the
file's shared vocabulary that apply to it. This backend cannot express
`missing_binding`, `zero_caller`, `malformed_marking`, `timestamp_range` and
`negative_uint` (`vectors::NOT_A_CALL`, each with why in `skip.json`); a
vector carrying one is not run and is recorded as `not_a_contract_call`
with that class. `field_omitted` it can (an omitted struct field is its
zero, as the vector means). A vector the runner finds it cannot send that
carries none of those classes is a failure.

All 666 vectors are accounted for: 638 run, **594 agree, 0 disagree, 44
are not a contract call**; 28 belong to four example nets the generator
refuses. `conformance/skip.json` lists every one of the 44 (by class) and
the four nets (with the generator's error), and the test requires the list
to be exactly what happens:

| | vectors | why |
|---|---|---|
| not a call: `missing_binding` | 34 | `without-receiverAccepted`, `without-now`, `without-maxWithdraw`, ...: no message can withhold a binding the contract computes itself or leave out a field of its variant |
| not a call: `malformed_marking` | 4 | a negative balance, an unknown place, a non-canonical key: no contract storage holds them |
| not a call: `timestamp_range` | 3 | `now = 10^12` (above) |
| not a call: `zero_caller` | 2 | the empty address as sender (above) |
| not a call: `negative_uint` | 1 | a negative integer where the message has a `Uint256` |
| net refused: pflow-cel Shop | 22 | string-keyed map, signed `int` place, string literals, `len()` |
| net refused: bitwrap ZKPoll | 4 | `weight` is both a uint256 and a bool |
| net refused: bitwrap ERC5725 | 1 | `VestingSchedule` has no struct declaration in that net |
| net refused: bitwrap ERC4626 | 1 | the guard calls `maxWithdraw()` / `maxRedeem()` as functions |

No vector is a known disagreement: where the contract computes a binding a
vector also gives (an ERC-4626 or ERC-5725 view), it computes the vector's
value (for `vestedAmount` with no clock of its own, at a block time that
gives it).

### v5: a refusing receiver and another failure

Conformance v5 adds 66 vectors (pflow-rs `docs/standards.md`, *Conformance
v5*): the receiver refusing together with each other clause of the guard
(`<Std>/<t>/receiver-refuses-clause-<k>`), and where the effect can fail
with every clause holding, that failure with the receiver refusing
(`receiver-refuses-effect`) and accepting (`receiver-accepts-effect`). The
expected error is the net's first failing clause, the receiver's answer
being a guard binding and the guard coming before the effect. The contract
already names it that way: a clause before the callback's returns its
error before any `SubMsg` is sent; a false clause after it (ERC-4907 and
ERC-5192 `safeTransferFrom` clause 6) or a failing arc (a short ERC-1155
batch, a mint past `int64`) is held in `Pending` and named in `reply` only
if the receiver accepted, its refusal naming the callback's clause
otherwise. On success the hook still runs after the effect and the event.
All 66 agree, error names included, in cw-multi-test and cosmwasm-vm:

| standard | v5 vectors | agree |
|---|---|---|
| `pflow/ERC721` | 6 | 6 |
| `pflow/ERC1155` | 15 | 15 |
| `pflow/ERC1363` | 8 | 8 |
| `pflow/ERC4907` | 7 | 7 |
| `pflow/ERC5192` | 7 | 7 |
| `pflow/ERC5725` | 4 | 4 |
| `pflow/Combined` | 19 | 19 |

## The ontology manifest

`ontology/cosmwasm.json` is this backend's realization manifest in the
`pflow-contract-manifest` format 1.2 (stackdump/ontology-pflow-xyz
`docs/contract-manifest.md`), tied to pflow-rs's standards dump by its
sha256. For each standard: every place (`cosmwasm.state_item`), transition
(`cosmwasm.execute_msg`, `cosmwasm.test`), guard and clause
(`cosmwasm.check`, and the clause's `cosmwasm.error`), ACL rule and event
(`cosmwasm.event`) the contract realizes, read off the generator's IR, and
(1.2) every arc as its storage update (`cosmwasm.statement`), every role as
the id literal the contract writes (`cosmwasm.constant`) and every view and
ERC-165 interface as its `QueryMsg` variant (`cosmwasm.query`), and every
OpenZeppelin-named query on each place it reads (`cosmwasm.query`, the text
OZ's function); an event a
transition emits that the standard does not declare is an extra on the
transition; the gaps with reasons (only the constraints, which are checked
by the vectors and not on chain); and every vector's verdict, from the
contract on cw-multi-test (and the same in cosmwasm-vm), a
`not_a_contract_call` row naming its `not_a_call` class. The conformance test regenerates it and fails on
any difference; `make manifest` rewrites it.

## Examples

`examples/` holds go-pflow's and bitwrap's ERC nets as pflow-rs pins them
(`crates/pflow-tokenmodel/tests/fixtures/erc/`), `tickets` (this repo's net
with token places: weighted, read and inhibitor arcs) and `cel-gate`
(pflow-cel's Gate, the `schema` of its vectors, capacities included).
They are generated and walked like the standards. They are models as their
authors wrote them, faults included (go-pflow's ERC-721 breaks its own
`ownership` constraint; ERC-20 `approve` takes `owner` as a parameter): the
net is the place to fix them, not the code generator.

## Not done yet

- The verifier is a stub (`src/verifier.rs`), not a Groth16 check.
- The `.wasm` builds are checked, not reproducible byte for byte across
  hosts: `target/contracts/checksums.txt` records this host's hashes only.
- No JSON Schema export for the messages (`cosmwasm-schema`'s `write_api`).

## License

MIT. See `LICENSE`.
