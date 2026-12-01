"""One canonical standard's row of the matrix for the CosmWasm backend
(docs/bazel.md). BUILD files cannot define functions, hence this file."""

load("@rules_rust//rust:defs.bzl", "rust_test")
load("@rules_shell//shell:sh_test.bzl", "sh_test")
load("//bazel:contracts_list.bzl", "CONTRACTS")
load("//bazel:standards.bzl", "standard_dir", "standard_id", "std_tags")

_TEST_DEPS = [
    "//:pflow_cosmwasm",
    "//harness:pflow_cosmwasm_harness",
    "@crates//:cosmwasm-std",
    "@crates//:cw-multi-test",
    "@crates//:pflow-tokenmodel",
    "@crates//:serde_json",
]

def cosmwasm_standard(std):
    """The targets for standard std (ERC20):

      :<std>_codegen        the generator's crate for it (pflow-cosmwasm
                            standards --only pflow/<std>), every file
      :<std>_codegen_test   that crate is the committed generated/<dir>
      :<std>_conformance    its conformance vectors (its slice) against the
                            committed contract in cw-multi-test
      :<std>_wasm           the contract for wasm32 (release profile) lowered
                            by wasm-opt for the CosmWasm VM: <std>.wasm
      :<std>_wasm_check     cosmwasm-check on it
      :<std>_wasm_test      the parity walks and its vectors on it, in
                            cosmwasm-vm (verdicts as cw-multi-test's)
      :<std>_test           test_suite: the cw-multi-test parity walks
                            (//contracts:<crate>_parity_test), the codegen
                            check, cosmwasm-check and the wasm tests

    Args:
      std: the standard's name, as in standards.bzl.
    """
    dir = standard_dir(std)
    c = CONTRACTS[dir]
    tags = std_tags(std)
    vectors = "vectors/%s.json" % std
    files = c.files

    native.genrule(
        name = std + "_codegen",
        outs = ["%s/%s" % (std, f) for f in files],
        cmd = "$(execpath //bazel:codegen.sh) $(execpath //:pflow-cosmwasm) %s %s $(RULEDIR)/%s %d $(execpaths @rules_rust//rust/toolchain:current_rustfmt_files)" % (
            standard_id(std),
            dir,
            std,
            len(files),
        ),
        tags = tags,
        tools = [
            "//:pflow-cosmwasm",
            "//bazel:codegen.sh",
            "@rules_rust//rust/toolchain:current_rustfmt_files",
        ],
    )

    sh_test(
        name = std + "_codegen_test",
        size = "small",
        srcs = ["//bazel:same_files.sh"],
        args = [
            "$(rootpath %s/%s)=$(rootpath //:generated/%s/%s)" % (std, f, dir, f)
            for f in files
        ],
        data = ["%s/%s" % (std, f) for f in files] + ["//:generated/%s/%s" % (dir, f) for f in files],
        tags = tags,
    )

    rust_test(
        name = std + "_conformance",
        size = "medium",
        srcs = ["//bazel/tests:standard_conformance.rs"],
        crate_root = "//bazel/tests:standard_conformance.rs",
        aliases = {"//contracts:" + c.crate: "contract_under_test"},
        data = [
            vectors,
            "//conformance:skip.json",
        ],
        env = {
            "CW_CONFORMANCE_NET": standard_id(std),
            "CW_CONFORMANCE_VECTORS": "$(rootpath %s)" % vectors,
            "CW_SKIP": "$(rootpath //conformance:skip.json)",
        },
        rustc_flags = ["--cfg=with_reply"] if c.reply else [],
        tags = ["conformance"] + tags,
        deps = ["//contracts:" + c.crate] + _TEST_DEPS,
    )

    native.genrule(
        name = std + "_wasm",
        srcs = ["//contracts:%s_wasm" % c.crate],
        outs = [std + ".wasm"],
        # The lowering scripts/build-wasm.sh does: the pinned rustc emits
        # bulk-memory, sign-ext and non-trapping float-to-int ops, which
        # cosmwasm-vm 3.0 rejects.
        cmd = " ".join([
            "$(execpath //bazel/tools:wasm-opt) -Os",
            "--enable-bulk-memory --enable-sign-ext --enable-nontrapping-float-to-int --enable-mutable-globals",
            "--llvm-memory-copy-fill-lowering --llvm-nontrapping-fptoint-lowering --signext-lowering",
            "--strip-debug --strip-target-features",
            "$(location //contracts:%s_wasm) -o $@" % c.crate,
        ]),
        tags = tags,
        tools = ["//bazel/tools:wasm-opt"],
    )

    sh_test(
        name = std + "_wasm_check",
        size = "small",
        srcs = ["//bazel:run_with_env.sh"],
        args = [
            "$(rootpath //bazel/tools:cosmwasm-check)",
            "$(rootpath %s.wasm)" % std,
        ],
        data = [
            std + ".wasm",
            "//bazel/tools:cosmwasm-check",
        ],
        tags = tags,
    )

    rust_test(
        name = std + "_wasm_test",
        size = "large",
        # The walks in cosmwasm-vm are slow on the biggest nets (Combined:
        # over 15 minutes on a loaded gir, in fastbuild).
        timeout = "eternal",
        srcs = ["//bazel/tests:standard_wasm.rs"],
        crate_root = "//bazel/tests:standard_wasm.rs",
        aliases = {"//contracts:" + c.crate: "contract_under_test"},
        data = [
            std + ".wasm",
            vectors,
            "//:generated/%s/pflow/schema.json" % dir,
        ],
        env = {
            "CW_CONFORMANCE_NET": standard_id(std),
            "CW_CONFORMANCE_VECTORS": "$(rootpath %s)" % vectors,
            "CW_SCHEMA": "$(rootpath //:generated/%s/pflow/schema.json)" % dir,
            "CW_WASM": "$(rootpath %s.wasm)" % std,
        },
        rustc_flags = ["--cfg=with_reply"] if c.reply else [],
        tags = ["wasm"] + tags,
        deps = [
            "//contracts:" + c.crate,
            "//wasm-parity:pflow_cosmwasm_wasm_parity",
        ] + _TEST_DEPS,
    )

    # No tags here: a test_suite's tags filter its tests, and the parity test
    # (//contracts) is tagged by contract, not by standard.
    native.test_suite(
        name = std + "_test",
        tests = [
            "//contracts:%s_parity_test" % c.crate,
            ":%s_codegen_test" % std,
            ":%s_wasm_check" % std,
            ":%s_wasm_test" % std,
        ],
    )
