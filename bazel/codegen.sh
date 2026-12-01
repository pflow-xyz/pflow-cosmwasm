#!/usr/bin/env bash
# //backends/cosmwasm:<Name>_codegen: one standard's crate from the generator,
# formatted with the toolchain's rustfmt (the generator runs `rustfmt` from
# PATH), written straight into the rule's output directory.
#
#   codegen.sh GENERATOR ID DIR OUT NFILES RUSTFMT_FILES...
#
# The generator writes OUT/../<scratch>/DIR; every file it writes must be one
# of the rule's declared outputs (bazel/contracts_list.bzl), checked by count.
set -euo pipefail
gen="$1"; id="$2"; dir="$3"; out="$4"; want="$5"; shift 5
rustfmt=""
for f in "$@"; do
  case "$f" in */rustfmt) rustfmt="$f" ;; esac
done
[ -n "$rustfmt" ] || { echo "codegen.sh: no rustfmt in the toolchain's files" >&2; exit 1; }
PATH="$(cd "$(dirname "$rustfmt")" && pwd):$PATH"
export PATH
scratch="$out.gen"
"$gen" standards "$scratch" --only "$id" 2>/dev/null
got="$(cd "$scratch/$dir" && find . -type f | wc -l | tr -d ' ')"
if [ "$got" -ne "$want" ]; then
  echo "codegen.sh: the generator wrote $got files for $id, bazel/contracts_list.bzl lists $want" >&2
  exit 1
fi
mkdir -p "$out"
cp -R "$scratch/$dir/." "$out/"
