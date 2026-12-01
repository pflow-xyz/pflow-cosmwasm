//! What a client sends for the bindings a contract checks rather than
//! computes: an ERC-2612 permit signature and a verifier proof. Mirrors the
//! generated `permit.rs` and `verifier.rs` (the digest and the stub proof
//! are their spec), from the client's side.

use cosmwasm_std::Uint256;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use k256::ecdsa::Signature;
use sha2::{Digest, Sha256};
use sha3::Keccak256;

use crate::addr::key_of;

fn keccak(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Keccak256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// The EIP-712 digest of `Permit(owner, spender, value, nonce, deadline)`
/// on CosmWasm, as the generated `permit::digest` computes it.
#[allow(clippy::too_many_arguments)]
pub fn permit_digest(
    chain_id: &str,
    contract: &str,
    name: &str,
    owner: &str,
    spender: &str,
    value: u128,
    nonce: u128,
    deadline: u128,
) -> [u8; 32] {
    let word = |v: u128| Uint256::from(v).to_be_bytes();
    let domain_type = keccak(&[
        b"EIP712Domain(string name,string version,string chainId,string verifyingContract)",
    ]);
    let domain = keccak(&[
        &domain_type,
        &keccak(&[name.as_bytes()]),
        &keccak(&[b"1"]),
        &keccak(&[chain_id.as_bytes()]),
        &keccak(&[contract.as_bytes()]),
    ]);
    let permit_type = keccak(&[
        b"Permit(string owner,string spender,uint256 value,uint256 nonce,uint256 deadline)",
    ]);
    let st = keccak(&[
        &permit_type,
        &keccak(&[owner.as_bytes()]),
        &keccak(&[spender.as_bytes()]),
        &word(value),
        &word(nonce),
        &word(deadline),
    ]);
    keccak(&[b"\x19\x01", &domain, &st])
}

/// `r || s` (low s) by the key of the `0x` address `signer`.
pub fn sign(signer_hex: &str, digest: &[u8; 32]) -> Vec<u8> {
    let sig: Signature = key_of(signer_hex)
        .sign_prehash(digest)
        .expect("signing a 32-byte digest");
    let sig = sig.normalize_s().unwrap_or(sig);
    sig.to_bytes().to_vec()
}

/// The proof the generated stub verifier accepts for these public inputs
/// (name, the value as the contract renders it), in order.
pub fn stub_proof(inputs: &[(String, String)]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(b"pflow-cosmwasm stub verifier");
    for (name, v) in inputs {
        h.update(b"|");
        h.update(name.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
    }
    h.finalize().to_vec()
}
