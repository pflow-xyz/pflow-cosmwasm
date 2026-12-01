"""The canonical standards as Bazel data, for //backends/cosmwasm.

STANDARDS, LEGACY_NETS, standard_id and net_slug are pflow-rs's
(`@pflow_rs//standards:standards.bzl`, the pflow_rs module at the rev
Cargo.toml pins; bazel/pins_test.sh holds the two pins equal). Only what is
CosmWasm's own is defined here.
"""

load(
    "@pflow_rs//standards:standards.bzl",
    _LEGACY_NETS = "LEGACY_NETS",
    _STANDARDS = "STANDARDS",
    _net_slug = "net_slug",
    _standard_id = "standard_id",
    _std_tags = "std_tags",
)

STANDARDS = _STANDARDS
LEGACY_NETS = _LEGACY_NETS
standard_id = _standard_id
net_slug = _net_slug

def standard_dir(std):
    """ERC20 -> pflow-erc20, its directory under generated/
    (pflow_cosmwasm::standard_dir)."""
    return "pflow-" + std.lower()

def std_tags(std, backend = "cosmwasm"):
    """std:<Name> and backend:<b>, so `--test_tag_filters=std:ERC20` slices
    the matrix."""
    return _std_tags(std, backend)
