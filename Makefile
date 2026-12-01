# pflow-cosmwasm. `make verify` is the whole check: run it before every push.
#
#   tools           pinned wasm-opt (binaryen version_133) and cosmwasm-check 3.0.11 into .tools/
#   fmt             rustfmt --check over the workspace (generator and generated contracts)
#   check-generated regenerate every example into target/regen/ and diff against generated/
#   clippy          clippy -D warnings, all targets
#   test            unit tests and every generated contract's cw-multi-test parity
#                   walks (seeded, held to pflow_tokenmodel::Runtime step by step; the
#                   OpenZeppelin-named queries against the marking at deployment and
#                   after each walk)
#   conformance     pflow-cel's conformance vectors v5 (sha256-pinned), every one, against
#                   the contracts in cw-multi-test; conformance/skip.json lists exactly the
#                   vectors that do not simply agree (a not_a_call vector by its shared
#                   class), with reasons; then regenerates
#                   ontology/cosmwasm.json and README.md's parity table and diffs them
#   wasm            build every contract to wasm32, lower it for the CosmWasm VM, cosmwasm-check
#   wasm-parity     the parity walks and the vectors against those .wasm files in
#                   cosmwasm-vm; the vectors' verdicts must be the manifest's
#   mutants         contracts broken on purpose: their parity tests, or the
#                   conformance vectors, must fail
#   verify-bazel    then, when bazelisk or bazel is on PATH, the hermetic Bazel
#                   graph (docs/bazel.md): bazel test //..., one target per
#                   standard (codegen, cw-multi-test, conformance, wasm32 through
#                   wasm-opt, cosmwasm-check and cosmwasm-vm). BAZEL=none skips
#                   it; with no bazel binary it is skipped with a note.
#                   STD=ERC20 slices it by tag (std:ERC20).
#
# The toolchain is pinned in rust-toolchain.toml, dependencies by Cargo.lock (--locked).

EXAMPLES := $(basename $(notdir $(wildcard examples/*.json)))
CARGO := cargo

.PHONY: verify tools fmt check-generated gen-into-regen clippy test conformance manifest contract-manifests wasm wasm-parity mutants regen clean verify-bazel bazel-test

verify: tools fmt check-generated clippy test conformance mutants wasm wasm-parity verify-bazel
	@echo "verify: OK ($(EXAMPLES))"

BAZEL ?= $(shell command -v bazelisk 2>/dev/null || command -v bazel 2>/dev/null || echo none)
BAZEL_TARGETS = //... $(if $(STD),--test_tag_filters=std:$(STD))

verify-bazel:
	@if [ "$(BAZEL)" = none ]; then \
		echo "no bazelisk/bazel on PATH: skipped bazel test //... (the cargo run above covered the same tests)"; \
	else \
		echo "$(BAZEL) test $(BAZEL_TARGETS)"; \
		"$(BAZEL)" test $(BAZEL_TARGETS); \
	fi

# CI's bazel job: every target, failing if MODULE.bazel.lock (crate_universe's
# resolution of Cargo.lock) is stale. Any local bazel run refreshes it.
bazel-test:
	@if [ "$(BAZEL)" = none ]; then echo "bazel-test needs bazelisk or bazel on PATH" >&2; exit 1; fi
	"$(BAZEL)" test --lockfile_mode=error //...

tools:
	./scripts/tools.sh

fmt:
	$(CARGO) fmt --all --check

clippy:
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings

test:
	$(CARGO) test --workspace --locked --exclude pflow-cosmwasm-conformance --exclude pflow-cosmwasm-wasm-parity

# Prints one line per vector: what pflow-cel expects, what the contract did.
conformance:
	$(CARGO) test --locked -p pflow-cosmwasm-conformance -- --nocapture --test-threads 1

# Rewrite ontology/cosmwasm.json and README.md's parity table from the
# vectors' verdicts (after changing the generator or the vectors).
manifest contract-manifests:
	PFLOW_COSMWASM_REGEN=1 $(CARGO) test --locked -p pflow-cosmwasm-conformance -- --test-threads 1

mutants:
	./scripts/mutants.sh

wasm:
	./scripts/build-wasm.sh

wasm-parity: wasm
	$(CARGO) test --release --locked -p pflow-cosmwasm-wasm-parity -- --ignored --nocapture

# Rewrite generated/ from examples/ (after changing the generator or an example).
regen: gen-into-regen
	rm -rf generated
	cp -r target/regen generated

# The generated crates are committed; this fails if they are stale.
check-generated: gen-into-regen
	diff -r generated target/regen
	@echo "check-generated: generated/ is up to date"

# Built before anything under generated/ moves: the workspace's members
# include generated/*.
gen-into-regen:
	@$(CARGO) build --quiet --locked --bin pflow-cosmwasm
	@rm -rf target/regen
	@target/debug/pflow-cosmwasm standards target/regen 2>/dev/null
	@for e in $(EXAMPLES); do \
	  target/debug/pflow-cosmwasm generate examples/$$e.json target/regen/$$e 2>/dev/null || exit 1; \
	done

clean:
	rm -rf target/regen target/contracts
