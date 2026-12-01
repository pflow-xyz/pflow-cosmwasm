#!/usr/bin/env bash
# A test that cannot fail checks nothing. Breaks generated contracts on
# purpose, one at a time, and requires the named tests to fail (each
# contract's parity tests, and the conformance vectors); the file is
# restored afterwards whatever happens.
set -euo pipefail
cd "$(dirname "$0")/.."

# crate | test | file | perl substitution | what it breaks
MUTANTS=(
  "pflow-erc20|parity|generated/pflow-erc20/src/contract.rs|s/\/\/ 2: balances\[caller\] >= value\n    match pflow::clause\(pflow::ge\(/\/\/ 2: balances[caller] >= value\n    match pflow::clause(pflow::gt(/|ERC-20 transfer's balance clause off by one (>= read as >)"
  "pflow-ownable|parity|generated/pflow-ownable/src/contract.rs|s/if caller != load_owner\(deps\.storage\)\? \{/if false \&\& caller != load_owner(deps.storage)? {/|onlyOwner opened to anyone"
  "pflow-erc721|parity|generated/pflow-erc721/src/contract.rs|s/map_or\(2, /map_or(3, /|a false clause reverts with the next clause's OpenZeppelin error"
  "pflow-erc721|parity|generated/pflow-erc721/src/contract.rs|s/if !accepted \{/if accepted {/|a receiver's answer read backwards in reply"
  "pflow-cosmwasm-conformance|scenarios|generated/pflow-accesscontrolenumerable/src/contract.rs|s/store_role_member_positions\(deps\.storage, &role, &moved, v\)\?;//|swap-and-pop forgets the moved member's position"
  "pflow-erc2612|parity|generated/pflow-erc2612/src/permit.rs|s/keccak\(&\[b\"1\"\]\)/keccak(\&[b\"2\"])/|the permit digest's domain version changed"
  "pflow-cosmwasm-conformance|conformance|generated/go-pflow-erc20/src/contract.rs|s/\/\/ 1: balances\[from\] >= amount\n    match pflow::clause\(pflow::ge\(/\/\/ 1: balances[from] >= amount\n    match pflow::clause(pflow::gt(/|transfer guard off by one, against the conformance vectors"
  "pflow-cosmwasm-conformance|conformance|generated/cel-gate/src/contract.rs|s/load_lock\(deps\.storage\)\? >= Uint256::from\(1u128\)/load_lock(deps.storage)? > Uint256::from(1u128)/|inhibitor arc misread, against the conformance vectors"
  "pflow-cosmwasm-conformance|conformance|generated/pflow-erc4626/src/contract.rs|s/map_or\(1, /map_or(2, /|ERC-4626's first clause names the wrong error, against the conformance vectors"
  "pflow-erc721|parity|generated/pflow-erc721/src/contract.rs|s/if o\.is_empty\(\) \{/if false \&\& o.is_empty() {/|OZ ownerOf answers address(0) for a token no one owns (no ERC721NonexistentToken)"
  "pflow-accesscontrolenumerable|parity|generated/pflow-accesscontrolenumerable/src/contract.rs|s/index \+ Uint256::one\(\)/index/|OZ getRoleMember reads the net's 1-based slot as 0-based"
  "pflow-cosmwasm-conformance|conformance|generated/pflow-erc1155/src/contract.rs|s/    if !accepted \{/    if let Some(text) = p.effect_error.clone() {\n        return Err(ContractError::Refused { text });\n    }\n    if !accepted {/|reply names a failing effect over the receiver's refusal (conformance v5 receiver-refuses-effect)"
)

failed=0
for m in "${MUTANTS[@]}"; do
  IFS='|' read -r pkg test file sub what <<<"$m"
  cp "$file" "$file.orig"
  # mv keeps the copy's mtime, older than the mutant's build: touch it, or
  # cargo would go on using the mutant (until the file next changes).
  trap 'mv -f "$file.orig" "$file"; touch "$file"' EXIT
  perl -0pi -e "$sub" "$file"
  if cmp -s "$file" "$file.orig"; then
    echo "mutants: '$what' did not apply to $file (generator output changed?)" >&2
    failed=1
  elif cargo test --quiet --locked -p "$pkg" --test "$test" >/dev/null 2>&1; then
    echo "mutants: SURVIVED: $what ($pkg)" >&2
    failed=1
  else
    echo "mutants: caught: $what ($pkg)"
  fi
  mv -f "$file.orig" "$file"
  touch "$file"
  trap - EXIT
done
exit $failed
