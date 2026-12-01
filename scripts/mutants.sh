#!/usr/bin/env bash
# A test that cannot fail checks nothing. Breaks four generated contracts on
# purpose, one at a time, and requires each one's parity tests to fail; the
# file is restored afterwards whatever happens.
set -euo pipefail
cd "$(dirname "$0")/.."

# crate | file | perl substitution | what it breaks
MUTANTS=(
  "pflow-bitwrap-erc20|generated/bitwrap-erc20/src/contract.rs|s/load_balances\(st, &from\)\? >= amount/load_balances(st, &from)? > amount/|guard off by one (>= read as >)"
  "pflow-bitwrap-erc20|generated/bitwrap-erc20/src/contract.rs|s/if caller != ADMIN\.load/if false && caller != ADMIN.load/|admin-only mint opened to anyone"
  "pflow-bitwrap-erc721|generated/bitwrap-erc721/src/contract.rs|s/store_approved\(deps\.storage, token_id, String::new\(\)\)\?;//|approval not cleared by transferFrom (an input arc dropped)"
  "pflow-tickets|generated/tickets/src/contract.rs|s/load_paused\(deps\.storage\)\? >= Uint256::from\(1u128\)/load_paused(deps.storage)? > Uint256::from(1u128)/|inhibitor arc misread"
)

failed=0
for m in "${MUTANTS[@]}"; do
  IFS='|' read -r pkg file sub what <<<"$m"
  cp "$file" "$file.orig"
  trap 'mv -f "$file.orig" "$file"' EXIT
  perl -0pi -e "$sub" "$file"
  if cmp -s "$file" "$file.orig"; then
    echo "mutants: '$what' did not apply to $file (generator output changed?)" >&2
    failed=1
  elif cargo test --quiet --locked -p "$pkg" --test parity >/dev/null 2>&1; then
    echo "mutants: SURVIVED: $what ($pkg)" >&2
    failed=1
  else
    echo "mutants: caught: $what ($pkg)"
  fi
  mv -f "$file.orig" "$file"
  trap - EXIT
done
exit $failed
