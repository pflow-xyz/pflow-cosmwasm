//! OpenZeppelin-named queries beside the place queries.
//!
//! A place query answers with a place's value at its keys
//! (`QueryMsg::Owners { key0 }`), which is the net's view of the contract.
//! A client written against an OpenZeppelin contract asks `ownerOf`,
//! `balanceOf`, `hasRole`. Wherever a standard's net holds the data one of
//! those getters reads, the contract answers it under OZ's name, 1:1, with
//! OZ's behaviour on a missing key: ERC-721 `ownerOf` of a token no one owns
//! is `ERC721NonexistentToken`, `balanceOf(address(0))` is
//! `ERC721InvalidOwner(address(0))`, ERC-1155 `balanceOfBatch` of lists of
//! different lengths is `ERC1155InvalidArrayLength`, and
//! `getRoleMember` past the count is the out-of-bounds panic OZ's
//! `EnumerableSet.at` raises. The rules are pflow-solidity's (its `views`):
//! a getter exists when the place it reads exists, under the name and type
//! OZ's contract gives it. A part of `pflow/Combined` whose places carry a
//! prefix (`vestOwners`) is no OZ contract on its own, and gets none.
//!
//! Three getters are already place queries of the same name and shape
//! (`owner()`, `totalSupply()`, `totalAssets()`): they are recorded, not
//! generated twice.

use std::fmt::Write as _;

use crate::ir::Ir;
use crate::types::{Scalar, StateTy};
use crate::{camel, snake};

/// One OZ getter the contract answers.
#[derive(Debug, Clone)]
pub struct OzQuery {
    /// The `QueryMsg` variant (`OwnerOf`).
    pub variant: String,
    /// OZ's function, as its ABI writes it (`ownerOf(uint256) returns (address)`).
    pub signature: String,
    /// The message's fields: (name, Rust type).
    pub fields: Vec<(String, String)>,
    /// The Rust type answered.
    pub returns: String,
    /// The places it reads, in the net's spelling.
    pub places: Vec<String>,
    /// It is the place query of the same name (`Owner {}`), not a new
    /// variant.
    pub place_query: bool,
    /// What it answers, for the variant's doc.
    pub doc: String,
    /// The body of `fn oz_<variant>(deps: Deps, <fields>) -> StdResult<returns>`.
    pub body: String,
}

fn shape(ir: &Ir, id: &str) -> Option<(Vec<Scalar>, Scalar)> {
    let s = ir.state(id)?;
    match &s.ty {
        StateTy::Token => None,
        StateTy::Scalar(v) => Some((Vec::new(), *v)),
        StateTy::Map { keys, value } => Some((keys.clone(), *value)),
    }
}

fn is(ir: &Ir, id: &str, keys: &[Scalar], value: Scalar) -> bool {
    shape(ir, id).is_some_and(|(k, v)| k == keys && v == value)
}

fn load(id: &str) -> String {
    format!("load_{}", snake(id).trim_end_matches('_'))
}

/// `Err(StdError::msg(ContractError::<id> { .. }))` for a declared error,
/// its parameters given in order; `None` when the schema does not declare
/// it.
fn oz_error(ir: &Ir, id: &str, at: &str, args: &[&str]) -> Option<String> {
    let e = ir.error(id)?;
    let mut f = String::new();
    for ((n, _), v) in e.params.iter().zip(args) {
        let _ = write!(f, " {}: {v},", snake(n));
    }
    Some(format!(
        "return Err(StdError::msg(ContractError::{id} {{ action: {at:?}.into(), clause: 1,{f} }}.to_string()));"
    ))
}

fn q(
    variant: &str,
    signature: &str,
    fields: &[(&str, &str)],
    returns: &str,
    places: &[&str],
    doc: &str,
    body: String,
) -> OzQuery {
    OzQuery {
        variant: variant.into(),
        signature: signature.into(),
        fields: fields
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect(),
        returns: returns.into(),
        places: places.iter().map(|p| p.to_string()).collect(),
        place_query: false,
        doc: doc.into(),
        body,
    }
}

/// The OZ getters `ir`'s contract answers, in a fixed order.
pub fn queries(ir: &Ir) -> Vec<OzQuery> {
    use Scalar::*;
    let mut out = Vec::new();
    let erc721 = is(ir, "owners", &[Uint], Addr);

    // Ownable / ERC-20 / ERC-4626 scalars that are place queries already.
    for (place, ty, sig, doc) in [
        (
            "owner",
            Addr,
            "owner() returns (address)",
            "OpenZeppelin `Ownable.owner()`",
        ),
        (
            "totalSupply",
            Uint,
            "totalSupply() returns (uint256)",
            "OpenZeppelin `ERC20.totalSupply()`",
        ),
        (
            "totalAssets",
            Uint,
            "totalAssets() returns (uint256)",
            "OpenZeppelin `ERC4626.totalAssets()`",
        ),
    ] {
        if is(ir, place, &[], ty) {
            let mut x = q(&camel(place), sig, &[], "", &[place], doc, String::new());
            x.place_query = true;
            out.push(x);
        }
    }

    if is(ir, "balances", &[Addr], Uint) {
        if erc721 {
            let guard = oz_error(ir, "ERC721InvalidOwner", "balanceOf", &["String::new()"])
                .map(|e| format!("    if owner.is_empty() {{\n        {e}\n    }}\n"))
                .unwrap_or_default();
            out.push(q(
                "BalanceOf",
                "balanceOf(address owner) returns (uint256)",
                &[("owner", "String")],
                "Uint256",
                &["balances"],
                "OpenZeppelin `ERC721.balanceOf`: the tokens `owner` holds; the zero address (the empty string) is `ERC721InvalidOwner`",
                format!("{guard}    {}(deps.storage, &owner)\n", load("balances")),
            ));
        } else {
            out.push(q(
                "BalanceOf",
                "balanceOf(address account) returns (uint256)",
                &[("account", "String")],
                "Uint256",
                &["balances"],
                "OpenZeppelin `ERC20.balanceOf`",
                format!("    {}(deps.storage, &account)\n", load("balances")),
            ));
        }
    }
    if is(ir, "balances", &[Uint, Addr], Uint) {
        out.push(q(
            "BalanceOf",
            "balanceOf(address account, uint256 id) returns (uint256)",
            &[("account", "String"), ("id", "Uint256")],
            "Uint256",
            &["balances"],
            "OpenZeppelin `ERC1155.balanceOf`",
            format!("    {}(deps.storage, id, &account)\n", load("balances")),
        ));
        let guard = oz_error(
            ir,
            "ERC1155InvalidArrayLength",
            "balanceOfBatch",
            &["ids.len().to_string()", "accounts.len().to_string()"],
        )
        .unwrap_or_else(|| {
            "return Err(StdError::msg(\"balanceOfBatch: accounts and ids differ in length\"));"
                .into()
        });
        out.push(q(
            "BalanceOfBatch",
            "balanceOfBatch(address[] accounts, uint256[] ids) returns (uint256[])",
            &[("accounts", "Vec<String>"), ("ids", "Vec<Uint256>")],
            "Vec<Uint256>",
            &["balances"],
            "OpenZeppelin `ERC1155.balanceOfBatch`: lists of different lengths are `ERC1155InvalidArrayLength(ids.length, accounts.length)`",
            format!(
                "    if accounts.len() != ids.len() {{\n        {guard}\n    }}\n    accounts\n        .iter()\n        .zip(ids)\n        .map(|(a, id)| {}(deps.storage, id, a))\n        .collect()\n",
                load("balances")
            ),
        ));
    }
    if is(ir, "tokenSupply", &[Uint], Uint) && ir.state("totalSupply").is_none() {
        out.push(q(
            "TotalSupply",
            "totalSupply(uint256 id) returns (uint256)",
            &[("id", "Uint256")],
            "Uint256",
            &["tokenSupply"],
            "OpenZeppelin `ERC1155Supply.totalSupply(id)`",
            format!("    {}(deps.storage, id)\n", load("tokenSupply")),
        ));
    }
    if is(ir, "allowances", &[Addr, Addr], Uint) {
        out.push(q(
            "Allowance",
            "allowance(address owner, address spender) returns (uint256)",
            &[("owner", "String"), ("spender", "String")],
            "Uint256",
            &["allowances"],
            "OpenZeppelin `ERC20.allowance`",
            format!(
                "    {}(deps.storage, &owner, &spender)\n",
                load("allowances")
            ),
        ));
    }
    if erc721 {
        let missing = oz_error(
            ir,
            "ERC721NonexistentToken",
            "ownerOf",
            &["token_id.to_string()"],
        );
        let guard = missing
            .clone()
            .map(|e| format!("    if o.is_empty() {{\n        {e}\n    }}\n"))
            .unwrap_or_default();
        out.push(q(
            "OwnerOf",
            "ownerOf(uint256 tokenId) returns (address)",
            &[("token_id", "Uint256")],
            "String",
            &["owners"],
            "OpenZeppelin `ERC721.ownerOf`: a token no one owns is `ERC721NonexistentToken`",
            format!(
                "    let o = {}(deps.storage, token_id)?;\n{guard}    Ok(o)\n",
                load("owners")
            ),
        ));
        if is(ir, "tokenApprovals", &[Uint], Addr) {
            let guard = oz_error(
                ir,
                "ERC721NonexistentToken",
                "getApproved",
                &["token_id.to_string()"],
            )
            .map(|e| {
                format!(
                    "    if {}(deps.storage, token_id)?.is_empty() {{\n        {e}\n    }}\n",
                    load("owners")
                )
            })
            .unwrap_or_default();
            out.push(q(
                "GetApproved",
                "getApproved(uint256 tokenId) returns (address)",
                &[("token_id", "Uint256")],
                "String",
                &["tokenApprovals", "owners"],
                "OpenZeppelin `ERC721.getApproved`: a token no one owns is `ERC721NonexistentToken`",
                format!(
                    "{guard}    {}(deps.storage, token_id)\n",
                    load("tokenApprovals")
                ),
            ));
        }
    }
    if is(ir, "operatorApprovals", &[Addr, Addr], Bool) {
        let (who, sig, doc) = if erc721 {
            (
                "owner",
                "isApprovedForAll(address owner, address operator) returns (bool)",
                "OpenZeppelin `ERC721.isApprovedForAll`",
            )
        } else {
            (
                "account",
                "isApprovedForAll(address account, address operator) returns (bool)",
                "OpenZeppelin `ERC1155.isApprovedForAll`",
            )
        };
        out.push(q(
            "IsApprovedForAll",
            sig,
            &[(who, "String"), ("operator", "String")],
            "bool",
            &["operatorApprovals"],
            doc,
            format!(
                "    {}(deps.storage, &{who}, &operator)\n",
                load("operatorApprovals")
            ),
        ));
    }
    if is(ir, "roles", &[Bytes32, Addr], Bool) {
        out.push(q(
            "HasRole",
            "hasRole(bytes32 role, address account) returns (bool)",
            &[("role", "String"), ("account", "String")],
            "bool",
            &["roles"],
            "OpenZeppelin `AccessControl.hasRole`",
            format!("    {}(deps.storage, &role, &account)\n", load("roles")),
        ));
    }
    if is(ir, "roleAdmin", &[Bytes32], Bytes32) {
        out.push(q(
            "GetRoleAdmin",
            "getRoleAdmin(bytes32 role) returns (bytes32)",
            &[("role", "String")],
            "String",
            &["roleAdmin"],
            "OpenZeppelin `AccessControl.getRoleAdmin`: `DEFAULT_ADMIN_ROLE` (the zero bytes32) when none is set",
            format!("    {}(deps.storage, &role)\n", load("roleAdmin")),
        ));
    }
    if is(ir, "roleMembers", &[Bytes32, Uint], Addr) && is(ir, "roleMemberCount", &[Bytes32], Uint)
    {
        out.push(q(
            "GetRoleMember",
            "getRoleMember(bytes32 role, uint256 index) returns (address)",
            &[("role", "String"), ("index", "Uint256")],
            "String",
            &["roleMembers", "roleMemberCount"],
            "OpenZeppelin `AccessControlEnumerable.getRoleMember`: 0-based (the net numbers members from 1); an index at or past the count is the out-of-bounds panic OZ's `EnumerableSet.at` raises",
            format!(
                "    if index >= {}(deps.storage, &role)? {{\n        return Err(StdError::msg(format!(\"Panic(0x32): getRoleMember({{role}}, {{index}}): index out of bounds\")));\n    }}\n    {}(deps.storage, &role, index + Uint256::one())\n",
                load("roleMemberCount"),
                load("roleMembers")
            ),
        ));
        out.push(q(
            "GetRoleMemberCount",
            "getRoleMemberCount(bytes32 role) returns (uint256)",
            &[("role", "String")],
            "Uint256",
            &["roleMemberCount"],
            "OpenZeppelin `AccessControlEnumerable.getRoleMemberCount`",
            format!("    {}(deps.storage, &role)\n", load("roleMemberCount")),
        ));
    }
    if is(ir, "totalAssets", &[], Uint)
        && is(ir, "totalSupply", &[], Uint)
        && is(ir, "balances", &[Addr], Uint)
    {
        let one = "Uint256::one()";
        out.push(q(
            "ConvertToShares",
            "convertToShares(uint256 assets) returns (uint256)",
            &[("assets", "Uint256")],
            "Uint256",
            &["totalSupply", "totalAssets"],
            "OpenZeppelin `ERC4626.convertToShares` (decimals offset 0, rounded down): `assets * (totalSupply + 1) / (totalAssets + 1)`",
            format!(
                "    let num = assets\n        .checked_mul({}(deps.storage)? + {one})\n        .map_err(|e| StdError::msg(e.to_string()))?;\n    Ok(num / ({}(deps.storage)? + {one}))\n",
                load("totalSupply"),
                load("totalAssets")
            ),
        ));
        out.push(q(
            "MaxWithdraw",
            "maxWithdraw(address owner) returns (uint256)",
            &[("owner", "String")],
            "Uint256",
            &["balances", "totalAssets", "totalSupply"],
            "OpenZeppelin `ERC4626.maxWithdraw`: the owner's shares as assets, rounded down, `balances[owner] * (totalAssets + 1) / (totalSupply + 1)`",
            format!(
                "    let num = {}(deps.storage, &owner)?\n        .checked_mul({}(deps.storage)? + {one})\n        .map_err(|e| StdError::msg(e.to_string()))?;\n    Ok(num / ({}(deps.storage)? + {one}))\n",
                load("balances"),
                load("totalAssets"),
                load("totalSupply")
            ),
        ));
        out.push(q(
            "MaxRedeem",
            "maxRedeem(address owner) returns (uint256)",
            &[("owner", "String")],
            "Uint256",
            &["balances"],
            "OpenZeppelin `ERC4626.maxRedeem`: the owner's shares",
            format!("    {}(deps.storage, &owner)\n", load("balances")),
        ));
    }

    // A variant a place or a declared view already has keeps its meaning.
    let taken: Vec<String> = ir
        .states
        .iter()
        .map(|s| camel(&s.id))
        .chain(ir.views.iter().map(|v| camel(&v.name)))
        .chain(["Marking", "Model", "SupportsInterface"].map(String::from))
        .collect();
    out.retain(|x| x.place_query || !taken.contains(&x.variant));
    out
}
