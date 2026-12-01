#!/usr/bin/env bash
# A test that cannot fail checks nothing. Breaks generated contracts on
# purpose, one at a time, and requires the named tests to fail (each
# contract's parity tests, and the conformance vectors); the file is
# restored afterwards whatever happens.
set -euo pipefail
cd "$(dirname "$0")/.."

# crate | test | file | perl substitution | what it breaks
MUTANTS=(
  "pflow-bitwrap-erc20|parity|generated/bitwrap-erc20/src/contract.rs|s/load_balances\(st, &from\)\? >= amount/load_balances(st, &from)? > amount/|guard off by one (>= read as >)"
  "pflow-bitwrap-erc20|parity|generated/bitwrap-erc20/src/contract.rs|s/if caller != ADMIN\.load/if false && caller != ADMIN.load/|admin-only mint opened to anyone"
  "pflow-bitwrap-erc721|parity|generated/bitwrap-erc721/src/contract.rs|s/store_approved\(deps\.storage, token_id, String::new\(\)\)\?;//|approval not cleared by transferFrom (an input arc dropped)"
  "pflow-tickets|parity|generated/tickets/src/contract.rs|s/load_paused\(deps\.storage\)\? >= Uint256::from\(1u128\)/load_paused(deps.storage)? > Uint256::from(1u128)/|inhibitor arc misread"
  "pflow-cosmwasm-conformance|conformance|generated/go-pflow-erc20/src/contract.rs|s/load_balances\(st, &from\)\? >= amount/load_balances(st, &from)? > amount/|transfer guard off by one, against the conformance vectors"
  "pflow-cosmwasm-conformance|conformance|generated/cel-gate/src/contract.rs|s/load_lock\(deps\.storage\)\? >= Uint256::from\(1u128\)/load_lock(deps.storage)? > Uint256::from(1u128)/|inhibitor arc misread, against the conformance vectors"
)

failed=0
for m in "${MUTANTS[@]}"; do
  IFS='|' read -r pkg test file sub what <<<"$m"
  cp "$file" "$file.orig"
  trap 'mv -f "$file.orig" "$file"' EXIT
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
  trap - EXIT
done
exit $failed
