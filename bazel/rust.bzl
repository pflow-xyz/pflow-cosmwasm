"""Shared shapes for pflow-cosmwasm's BUILD files (docs/bazel.md)."""

load("@crates//:defs.bzl", "aliases", "all_crate_deps")
load("@rules_rust//rust:defs.bzl", "rust_binary", "rust_library", "rust_test")

# Cargo.toml's package versions: rules_rust sets CARGO_PKG_VERSION from it,
# and the generator writes it into every generated crate. //bazel:version_test
# holds it to Cargo.toml.
VERSION = "0.1.0"

# env!("CARGO_MANIFEST_DIR") is read at run time (conformance's and
# wasm-parity's root()). rules_rust bakes in the compile action's (sandboxed,
# since removed) directory, so point it at the package relative to the test's
# working directory, the workspace root of its runfiles, where the declared
# data is.
def manifest_dir():
    return {"CARGO_MANIFEST_DIR": native.package_name() or "."}

def workspace_crate(name, deps = [], compile_data = [], test_data = [], test_deps = [], crate_features = []):
    """The package's library (src/lib.rs) and its unit tests (:unit_test).

    Args:
      name: the crate name (pflow_cosmwasm_harness).
      deps: workspace (path) deps; the rest come from Cargo.lock.
      compile_data: files include_str! reads.
      test_data: files the unit tests read.
      test_deps: workspace dev-dependencies.
      crate_features: Cargo features.
    """
    rust_library(
        name = name,
        srcs = native.glob(["src/**/*.rs"]),
        aliases = aliases(),
        compile_data = compile_data,
        crate_features = crate_features,
        rustc_env = manifest_dir(),
        version = VERSION,
        deps = deps + all_crate_deps(normal = True),
        proc_macro_deps = all_crate_deps(proc_macro = True),
        visibility = ["//visibility:public"],
    )
    rust_test(
        name = "unit_test",
        crate = ":" + name,
        aliases = aliases(normal_dev = True, proc_macro_dev = True),
        compile_data = compile_data,
        crate_features = crate_features,
        data = test_data,
        rustc_env = manifest_dir(),
        version = VERSION,
        deps = test_deps + all_crate_deps(normal_dev = True),
        proc_macro_deps = all_crate_deps(proc_macro_dev = True),
    )

def integration_test(name, crate, deps = [], data = [], compile_data = [], **kwargs):
    """tests/<name>.rs as its own test binary, as cargo builds it: :<name>_test."""
    rust_test(
        name = name + "_test",
        srcs = ["tests/%s.rs" % name],
        crate_root = "tests/%s.rs" % name,
        aliases = aliases(normal_dev = True, proc_macro_dev = True),
        compile_data = compile_data,
        data = data,
        rustc_env = manifest_dir(),
        version = VERSION,
        deps = [crate] + deps + all_crate_deps(normal = True, normal_dev = True),
        proc_macro_deps = all_crate_deps(proc_macro = True, proc_macro_dev = True),
        **kwargs
    )

def example_binary(name, crate, srcs, deps = [], **kwargs):
    """A binary of the package (src/bin/<name>.rs), linking its library."""
    rust_binary(
        name = name,
        srcs = srcs,
        aliases = aliases(),
        version = VERSION,
        deps = [crate] + deps + all_crate_deps(normal = True),
        proc_macro_deps = all_crate_deps(proc_macro = True),
        visibility = ["//visibility:public"],
        **kwargs
    )
