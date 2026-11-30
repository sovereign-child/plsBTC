//! Bitcoin side: wallet address derivation (rust-bitcoin) and balances from Esplora.

use crate::http::{Result, Transport};
use bitcoin::{hashes::Hash, Address, Network, ScriptBuf, WPubkeyHash};

/// Parse a network name as used on the command line.
pub fn parse_network(s: &str) -> Result<Network> {
    match s {
        "bitcoin" | "mainnet" => Ok(Network::Bitcoin),
        "testnet" => Ok(Network::Testnet),
        "signet" => Ok(Network::Signet),
        "regtest" => Ok(Network::Regtest),
        other => Err(format!("unknown bitcoin network '{other}'")),
    }
}

/// tBTC-v2-style wallets hold their main UTXO at the P2WPKH address of the wallet public key hash.
pub fn wallet_address(pubkey_hash: [u8; 20], network: Network) -> Result<String> {
    let wpkh = WPubkeyHash::from_byte_array(pubkey_hash);
    let script = ScriptBuf::new_p2wpkh(&wpkh);
    let addr = Address::from_script(&script, network).map_err(|e| format!("address: {e}"))?;
    Ok(addr.to_string())
}

/// Parse a 20-byte wallet public key hash from hex (with or without 0x).
pub fn parse_pkh(s: &str) -> Result<[u8; 20]> {
    let raw =
        hex::decode(s.trim_start_matches("0x")).map_err(|e| format!("bad pubkey hash {s}: {e}"))?;
    raw.try_into()
        .map_err(|_| format!("pubkey hash {s} must be 20 bytes"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Balance {
    pub confirmed_sats: u64,
    pub unconfirmed_sats: u64,
    pub utxos: usize,
}

/// Sum UTXOs at `address` from an Esplora-compatible API (`GET {base}/address/{addr}/utxo`).
pub fn esplora_balance(t: &dyn Transport, base: &str, address: &str) -> Result<Balance> {
    let url = format!("{}/address/{}/utxo", base.trim_end_matches('/'), address);
    let v = t.get_json(&url)?;
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{url}: expected array"))?;
    let mut b = Balance {
        confirmed_sats: 0,
        unconfirmed_sats: 0,
        utxos: arr.len(),
    };
    for u in arr {
        let value = u["value"]
            .as_u64()
            .ok_or_else(|| format!("{url}: utxo without value"))?;
        let confirmed = u["status"]["confirmed"].as_bool().unwrap_or(false);
        if confirmed {
            b.confirmed_sats = b.confirmed_sats.checked_add(value).ok_or("sat overflow")?;
        } else {
            b.unconfirmed_sats = b
                .unconfirmed_sats
                .checked_add(value)
                .ok_or("sat overflow")?;
        }
    }
    Ok(b)
}

/// Current Bitcoin tip height from Esplora (`GET {base}/blocks/tip/height`).
pub fn esplora_tip(t: &dyn Transport, base: &str) -> Result<u64> {
    let url = format!("{}/blocks/tip/height", base.trim_end_matches('/'));
    t.get_text(&url)?
        .trim()
        .parse()
        .map_err(|e| format!("{url}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // BIP-173 test vector: HASH160 of the generator-point pubkey.
    const PKH: &str = "751e76e8199196d454941c45d1b3a323f1433bd6";

    #[test]
    fn derives_bip173_p2wpkh_addresses() {
        let pkh = parse_pkh(PKH).unwrap();
        assert_eq!(
            wallet_address(pkh, Network::Bitcoin).unwrap(),
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
        );
        assert_eq!(
            wallet_address(pkh, Network::Testnet).unwrap(),
            "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"
        );
    }

    #[test]
    fn rejects_bad_pkh() {
        assert!(parse_pkh("0x1234").is_err());
        assert!(parse_pkh("zz").is_err());
    }
}
