"""A contract's .wasm: its cdylib built for wasm32-unknown-unknown with
Cargo's release profile (Cargo.toml [profile.release]): opt-level 3, fat LTO,
one codegen unit, panic=abort, overflow checks on, no debug info. The
transition sets these for the cdylib and every crate under it; the flags
live here, not in a Cargo profile."""

def _release_wasm_impl(settings, attr):
    return {
        "//command_line_option:platforms": str(attr._platform),
        "//command_line_option:compilation_mode": "opt",
        "@rules_rust//rust/settings:lto": "fat",
        "@rules_rust//rust/settings:extra_rustc_flags": [
            "-Ccodegen-units=1",
            "-Cpanic=abort",
            "-Coverflow-checks=on",
            "-Cdebuginfo=0",
            "-Cdebug-assertions=off",
        ],
    }

_release_wasm = transition(
    implementation = _release_wasm_impl,
    inputs = [],
    outputs = [
        "//command_line_option:platforms",
        "//command_line_option:compilation_mode",
        "@rules_rust//rust/settings:lto",
        "@rules_rust//rust/settings:extra_rustc_flags",
    ],
)

def _wasm_contract_impl(ctx):
    wasm = [f for f in ctx.attr.cdylib[0][DefaultInfo].files.to_list() if f.extension == "wasm"]
    if len(wasm) != 1:
        fail("%s: want one .wasm from %s, got %s" % (ctx.label, ctx.attr.cdylib, wasm))
    out = ctx.actions.declare_file(ctx.label.name + ".wasm")
    ctx.actions.symlink(output = out, target_file = wasm[0])
    return [DefaultInfo(files = depset([out]))]

wasm_contract = rule(
    implementation = _wasm_contract_impl,
    doc = "<name>.wasm: the cdylib built for wasm32 with the release profile.",
    attrs = {
        "cdylib": attr.label(cfg = _release_wasm, mandatory = True),
        "_platform": attr.label(default = "//bazel/platforms:wasm32"),
        "_allowlist_function_transition": attr.label(
            default = "@bazel_tools//tools/allowlists/function_transition_allowlist",
        ),
    },
)
