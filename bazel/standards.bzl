"""The canonical standards as Bazel data, for //backends/cosmwasm.

A copy of pflow-rs's standards/standards.bzl (STANDARDS, LEGACY_NETS) until
this repo depends on pflow-rs's Bazel module: pflow-rs's Cargo pin here
(80a055f) predates its MODULE.bazel, so `git_override` cannot reach it yet
(docs/bazel.md). Then load("@pflow_rs//standards:standards.bzl", ...) and
delete this file. The split (//backends/cosmwasm:split) fails when these
lists and conformance/testdata/conformance.json's nets differ, so the copy
cannot drift silently.
"""

STANDARDS = [
    "Ownable",
    "AccessControl",
    "AccessControlEnumerable",
    "ERC20",
    "ERC721",
    "ERC1155",
    "ERC2612",
    "ERC1363",
    "ERC4626",
    "ERC4907",
    "ERC5192",
    "ERC5725",
    "ZKPoll",
    "Combined",
]
LEGACY_NETS = [
    "go-pflow/ERC20Token",
    "go-pflow/ERC721Token",
    "go-pflow/ERC1155Token",
    "bitwrap/ERC20",
    "bitwrap/ERC721",
    "bitwrap/ERC1155",
    "bitwrap/ERC4626",
    "bitwrap/ERC5725",
    "bitwrap/ZKPoll",
    "bitwrap/Combined",
    "pflow-cel/Gate",
    "pflow-cel/Shop",
]

def standard_id(std):
    """ERC20 -> pflow/ERC20, the net id."""
    return "pflow/" + std

def standard_dir(std):
    """ERC20 -> pflow-erc20, its directory under generated/
    (pflow_cosmwasm::standard_dir)."""
    return "pflow-" + std.lower()

def net_slug(net):
    """go-pflow/ERC20Token -> go_pflow_ERC20Token (go-pflow's naming)."""
    return "".join([c if c.isalnum() else "_" for c in net.elems()])

def std_tags(std, backend = "cosmwasm"):
    """std:<Name> and backend:<b>, so `--test_tag_filters=std:ERC20` slices
    the matrix."""
    return ["std:" + std, "backend:" + backend]
