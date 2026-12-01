//! pflow's addresses (`0x` + 40 hex digits, as the walks and the
//! conformance vectors write them) as CosmWasm accounts.
//!
//! Every `0x` address `a` is the account of a secp256k1 key derived from
//! it: secret `sha256("pflow-cosmwasm key " || a)`, address the bech32
//! (`cosmwasm` prefix, as `MockApi` and cw-multi-test use) of
//! `ripemd160(sha256(compressed pubkey))`, the Cosmos SDK's account address.
//! So any account a walk or a vector names can sign an ERC-2612 permit.
//! `address(0)` is the empty string, as everywhere in this backend.

use std::collections::BTreeMap;

use cosmwasm_std::testing::MockApi;
use cosmwasm_std::{Api, CanonicalAddr};
use k256::ecdsa::SigningKey;
use ripemd::Ripemd160;
use sha2::{Digest, Sha256};

pub const ZERO: &str = "0x0000000000000000000000000000000000000000";

/// Whether `s` is `0x` and 40 hex digits.
pub fn is_hex_addr(s: &str) -> bool {
    s.strip_prefix("0x")
        .is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The key of a `0x` address.
pub fn key_of(hex: &str) -> SigningKey {
    let mut seed = Sha256::new();
    seed.update(b"pflow-cosmwasm key ");
    seed.update(hex.to_ascii_lowercase().as_bytes());
    let secret: [u8; 32] = seed.finalize().into();
    SigningKey::from_bytes(&secret.into()).expect("a sha256 is a valid secret (overwhelmingly)")
}

/// The 33-byte compressed public key of a `0x` address.
pub fn pubkey_of(hex: &str) -> Vec<u8> {
    key_of(hex)
        .verifying_key()
        .to_encoded_point(true)
        .as_bytes()
        .to_vec()
}

/// The Cosmos account address of a compressed secp256k1 public key.
pub fn account_of(pubkey: &[u8]) -> String {
    let h = Ripemd160::digest(Sha256::digest(pubkey));
    MockApi::default()
        .addr_humanize(&CanonicalAddr::from(h.as_slice()))
        .expect("20 bytes humanize")
        .into_string()
}

/// Maps `0x` addresses to accounts and back. The reverse direction knows
/// the addresses mapped through it, and leaves any other account (a
/// contract's own address) as it is.
#[derive(Debug, Default, Clone)]
pub struct Addrs {
    back: BTreeMap<String, String>,
}

impl Addrs {
    pub fn new() -> Self {
        Self::default()
    }

    /// The account of a `0x` address (`""` for `address(0)`).
    pub fn to_chain(&mut self, hex: &str) -> String {
        let hex = hex.to_ascii_lowercase();
        if hex == ZERO {
            return String::new();
        }
        let a = account_of(&pubkey_of(&hex));
        self.back.insert(a.clone(), hex);
        a
    }

    /// The `0x` address of an account (`address(0)` for `""`).
    pub fn to_hex(&self, account: &str) -> String {
        if account.is_empty() {
            return ZERO.to_string();
        }
        self.back
            .get(account)
            .cloned()
            .unwrap_or_else(|| account.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut a = Addrs::new();
        let h = "0x00000000000000000000000000000000000000a1";
        let c = a.to_chain(h);
        assert!(c.starts_with("cosmwasm1"));
        assert_eq!(a.to_hex(&c), h);
        assert_eq!(a.to_chain(ZERO), "");
        assert_eq!(a.to_hex(""), ZERO);
        MockApi::default()
            .addr_validate(&c)
            .expect("a valid account");
    }
}
