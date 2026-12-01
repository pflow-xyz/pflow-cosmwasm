"""//contracts: the committed contract crates under generated/, built from
the root package's exported files (generated/ holds no BUILD files; see
bazel/contracts_list.bzl)."""

load("@crates//:defs.bzl", "aliases", "all_crate_deps")
load("@rules_rust//rust:defs.bzl", "rust_library", "rust_shared_library", "rust_test")
load(":contracts_list.bzl", "CONTRACTS", "contract_srcs")
load(":rust.bzl", "VERSION")
load(":standards.bzl", "STANDARDS", "standard_dir", "std_tags")
load(":wasm.bzl", "wasm_contract")

def contract_crate(dir):
    """One generated crate, generated/<dir>, as targets named by its crate
    (pflow_erc20):

      :<crate>              the rlib (cw-multi-test, the conformance tests)
      :<crate>_parity_test  tests/parity.rs: the cw-multi-test parity walks
      :<crate>_wasm         the contract for wasm32-unknown-unknown with the
                            release profile (bazel/wasm.bzl), <crate>_wasm.wasm

    Args:
      dir: the directory under generated/.
    """
    c = CONTRACTS[dir]
    pkg = "generated/" + dir
    srcs = contract_srcs(dir)
    root = "//:%s/src/lib.rs" % pkg
    # A standard's crate carries its matrix tags too (std:<Name>), so
    # `--test_tag_filters=std:<Name>` picks its parity test.
    tags = ["contract:" + dir] + [t for s in STANDARDS if standard_dir(s) == dir for t in std_tags(s)]
    rust_library(
        name = c.crate,
        srcs = srcs,
        crate_root = root,
        aliases = aliases(package_name = pkg),
        version = VERSION,
        deps = all_crate_deps(normal = True, package_name = pkg),
        proc_macro_deps = all_crate_deps(proc_macro = True, package_name = pkg),
        tags = tags,
        visibility = ["//visibility:public"],
    )
    rust_test(
        name = c.crate + "_parity_test",
        size = "medium",
        # Combined's walks take over 5 minutes unoptimized on a loaded gir.
        timeout = "long",
        srcs = ["//:%s/tests/parity.rs" % pkg],
        crate_root = "//:%s/tests/parity.rs" % pkg,
        compile_data = ["//:%s/pflow/schema.json" % pkg],
        version = VERSION,
        deps = [
            ":" + c.crate,
            "//harness:pflow_cosmwasm_harness",
        ] + all_crate_deps(normal = True, normal_dev = True, package_name = pkg),
        proc_macro_deps = all_crate_deps(proc_macro = True, proc_macro_dev = True, package_name = pkg),
        tags = tags,
    )
    rust_shared_library(
        name = c.crate + "_cdylib",
        srcs = srcs,
        crate_root = root,
        crate_name = c.crate,
        aliases = aliases(package_name = pkg),
        # cosmwasm-derive's #[entry_point] emits the wasm exports
        # (instantiate, execute, query, reply) only when this is set, as cargo
        # sets it for the package it is asked to build.
        rustc_env = {"CARGO_PRIMARY_PACKAGE": "1"},
        # .cargo/config.toml's [target.wasm32-unknown-unknown] rustflags: the
        # host functions (db_read, abort, ...) stay undefined for the VM to
        # provide, and warnings are errors.
        rustc_flags = [
            "-Clink-arg=--allow-undefined",
            "-Dwarnings",
        ],
        version = VERSION,
        deps = all_crate_deps(normal = True, package_name = pkg),
        proc_macro_deps = all_crate_deps(proc_macro = True, package_name = pkg),
        tags = ["manual"],
    )
    wasm_contract(
        name = c.crate + "_wasm",
        cdylib = ":%s_cdylib" % c.crate,
        tags = tags,
        visibility = ["//visibility:public"],
    )

def all_contracts():
    for dir in CONTRACTS:
        contract_crate(dir)
