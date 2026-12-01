#!/usr/bin/env bash
# Fails unless every pflow-rs pin is the same rev: the git rev each
# Cargo.toml gives pflow-rs's crates, and MODULE.bazel's git_override commit
# for the pflow_rs module; and unless bazel/pflow_rs_version.env's version is
# the pflow_rs bazel_dep's (pflow-rs's [workspace.package] version at that rev).
# Usage: pins_test.sh MODULE.bazel pflow_rs_version.env Cargo.toml...
set -euo pipefail
module="$1"
env="$2"
shift 2
commit="$(sed -n '/module_name = "pflow_rs"/,/)/s/.*commit = "\([0-9a-f]*\)".*/\1/p' "$module")"
if [ -z "$commit" ]; then
  echo "$module: no git_override commit for pflow_rs" >&2
  exit 1
fi
for toml in "$@"; do
  for rev in $(sed -n 's/.*pflow-xyz\/pflow-rs", rev = "\([0-9a-f]*\)".*/\1/p' "$toml"); do
    if [ "$rev" != "$commit" ]; then
      echo "$toml pins pflow-rs $rev, MODULE.bazel's git_override $commit: bump them together" >&2
      exit 1
    fi
  done
done
dep="$(sed -n 's/^bazel_dep(name = "pflow_rs", version = "\(.*\)")/\1/p' "$module")"
ver="$(sed -n 's/^CARGO_PKG_VERSION=//p' "$env")"
if [ -z "$dep" ] || [ "$dep" != "$ver" ]; then
  echo "bazel_dep pflow_rs is '$dep', $env says '$ver': make them equal" >&2
  exit 1
fi
echo "pflow-rs $commit ($ver) everywhere"
