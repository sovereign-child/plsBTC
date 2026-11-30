//! PulseChain (EVM) side: plsBTC total supply and bridge wallet discovery over raw JSON-RPC.

use crate::http::{Result, Transport};
use serde_json::{json, Value};

/// keccak256("totalSupply()")[..4]
const TOTAL_SUPPLY: &str = "0x18160ddd";
/// keccak256("NewWalletRegistered(bytes32,bytes20)"), both arguments indexed.
pub const NEW_WALLET_TOPIC: &str =
    "0x2dbb47dce81d6b11cca1f1e3b10143d6f7e1e7e92d2dd9aacbb1f875379d308e";

fn rpc(t: &dyn Transport, url: &str, method: &str, params: Value) -> Result<Value> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let v = t.post_json(url, &body)?;
    if let Some(err) = v.get("error") {
        return Err(format!("{method}: {err}"));
    }
    v.get("result")
        .cloned()
        .ok_or_else(|| format!("{method}: no result"))
}

fn parse_u128_hex(s: &str) -> Result<u128> {
    let h = s.trim_start_matches("0x");
    let h = h.trim_start_matches('0');
    if h.is_empty() {
        return Ok(0);
    }
    if h.len() > 32 {
        return Err(format!("value {s} exceeds u128"));
    }
    u128::from_str_radix(h, 16).map_err(|e| format!("bad hex {s}: {e}"))
}

pub fn block_number(t: &dyn Transport, url: &str) -> Result<u64> {
    let v = rpc(t, url, "eth_blockNumber", json!([]))?;
    Ok(parse_u128_hex(v.as_str().ok_or("eth_blockNumber: not a string")?)? as u64)
}

pub fn chain_id(t: &dyn Transport, url: &str) -> Result<u64> {
    let v = rpc(t, url, "eth_chainId", json!([]))?;
    Ok(parse_u128_hex(v.as_str().ok_or("eth_chainId: not a string")?)? as u64)
}

/// `totalSupply()` of the token at `block` (hex block number), in base units (18 decimals).
pub fn total_supply(t: &dyn Transport, url: &str, token: &str, block: u64) -> Result<u128> {
    let v = rpc(
        t,
        url,
        "eth_call",
        json!([{"to": token, "data": TOTAL_SUPPLY}, format!("0x{block:x}")]),
    )?;
    parse_u128_hex(v.as_str().ok_or("eth_call: not a string")?)
}

/// Discover wallet public key hashes from `NewWalletRegistered` events, in chunks of `chunk` blocks.
pub fn discover_wallets(
    t: &dyn Transport,
    url: &str,
    bridge: &str,
    from_block: u64,
    to_block: u64,
    chunk: u64,
) -> Result<Vec<[u8; 20]>> {
    let mut out: Vec<[u8; 20]> = Vec::new();
    let mut start = from_block;
    while start <= to_block {
        let end = (start + chunk - 1).min(to_block);
        let logs = rpc(
            t,
            url,
            "eth_getLogs",
            json!([{"address": bridge, "topics": [NEW_WALLET_TOPIC], "fromBlock": format!("0x{start:x}"), "toBlock": format!("0x{end:x}")}]),
        )?;
        for log in logs.as_array().ok_or("eth_getLogs: not an array")? {
            let topic = log["topics"][2]
                .as_str()
                .ok_or("log without walletPubKeyHash topic")?;
            // bytes20 indexed → left-aligned in the 32-byte topic
            let raw = hex::decode(topic.trim_start_matches("0x"))
                .map_err(|e| format!("topic hex: {e}"))?;
            if raw.len() != 32 {
                return Err("topic is not 32 bytes".into());
            }
            let mut pkh = [0u8; 20];
            pkh.copy_from_slice(&raw[..20]);
            if !out.contains(&pkh) {
                out.push(pkh);
            }
        }
        start = end + 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_quantities() {
        assert_eq!(parse_u128_hex("0x0").unwrap(), 0);
        assert_eq!(parse_u128_hex("0x").unwrap(), 0);
        // an 18-decimal supply of 22.935688472576960870, as a 32-byte eth_call word
        assert_eq!(
            parse_u128_hex("0x0000000000000000000000000000000000000000000000013e4bef25b6f8a966")
                .unwrap(),
            22_935_688_472_576_960_870
        );
        assert!(parse_u128_hex("0x1000000000000000000000000000000000").is_err());
        // > u128
    }
}
