//! End-to-end audit against a fake network (no internet).

use plsbtc_reserve_auditor::audit::{self, Config, Verdict};
use plsbtc_reserve_auditor::btc;
use plsbtc_reserve_auditor::evm::NEW_WALLET_TOPIC;
use plsbtc_reserve_auditor::http::{Result, Transport};
use serde_json::{json, Value};
use std::collections::HashMap;

const RPC: &str = "http://evm";
const TOKEN: &str = "0x00000000000000000000000000000000000000aa";
const BRIDGE: &str = "0x00000000000000000000000000000000000000bb";
const PKH_A: &str = "751e76e8199196d454941c45d1b3a323f1433bd6";
const PKH_B: &str = "1111111111111111111111111111111111111111";

struct Fake {
    supply_units: u128,
    /// esplora base -> address -> list of (value, confirmed)
    utxos: HashMap<String, HashMap<String, Vec<(u64, bool)>>>,
}

impl Transport for Fake {
    fn get_json(&self, url: &str) -> Result<Value> {
        for (base, by_addr) in &self.utxos {
            if let Some(rest) = url.strip_prefix(&format!("{base}/address/")) {
                let addr = rest.trim_end_matches("/utxo");
                let list = by_addr.get(addr).cloned().unwrap_or_default();
                return Ok(Value::Array(
                    list.into_iter()
                        .map(|(v, c)| json!({"txid": "00", "vout": 0, "value": v, "status": {"confirmed": c}}))
                        .collect(),
                ));
            }
        }
        Err(format!("unexpected GET {url}"))
    }

    fn get_text(&self, url: &str) -> Result<String> {
        if url.ends_with("/blocks/tip/height") {
            return Ok("900000".into());
        }
        Err(format!("unexpected GET {url}"))
    }

    fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        assert_eq!(url, RPC);
        let result = match body["method"].as_str().unwrap() {
            "eth_chainId" => json!("0x171"),
            "eth_blockNumber" => json!("0x64"),
            "eth_call" => {
                assert_eq!(body["params"][0]["to"], TOKEN);
                json!(format!("0x{:064x}", self.supply_units))
            }
            "eth_getLogs" => {
                assert_eq!(body["params"][0]["address"], BRIDGE);
                assert_eq!(body["params"][0]["topics"][0], NEW_WALLET_TOPIC);
                let topic = |pkh: &str| format!("0x{pkh}{}", "0".repeat(24));
                json!([
                    {"topics": [NEW_WALLET_TOPIC, format!("0x{}", "ab".repeat(32)), topic(PKH_A)]},
                    {"topics": [NEW_WALLET_TOPIC, format!("0x{}", "cd".repeat(32)), topic(PKH_B)]},
                    {"topics": [NEW_WALLET_TOPIC, format!("0x{}", "ab".repeat(32)), topic(PKH_A)]} // duplicate ignored
                ])
            }
            m => panic!("unexpected method {m}"),
        };
        Ok(json!({"jsonrpc": "2.0", "id": 1, "result": result}))
    }
}

fn addr(pkh: &str) -> String {
    btc::wallet_address(btc::parse_pkh(pkh).unwrap(), bitcoin::Network::Bitcoin).unwrap()
}

fn cfg(sources: &[&str]) -> Config {
    Config {
        evm_rpc: RPC.into(),
        token: TOKEN.into(),
        bridge: Some(BRIDGE.into()),
        from_block: 0,
        log_chunk: 30, // forces several eth_getLogs chunks over blocks 0..=100
        wallets: vec![],
        esplora: sources.iter().map(|s| s.to_string()).collect(),
        network: bitcoin::Network::Bitcoin,
        include_unconfirmed: false,
        tolerance_bps: 0,
    }
}

fn fake(supply_sats: u128, per_source: &[(&str, u64, u64)]) -> Fake {
    // per_source: (base, sats at wallet A, sats at wallet B) all confirmed; plus an unconfirmed UTXO at A
    let mut utxos = HashMap::new();
    for (base, a, b) in per_source {
        let mut m = HashMap::new();
        m.insert(addr(PKH_A), vec![(*a, true), (5_000, false)]);
        m.insert(addr(PKH_B), vec![(*b, true)]);
        utxos.insert(base.to_string(), m);
    }
    Fake {
        supply_units: supply_sats * 10_000_000_000,
        utxos,
    }
}

#[test]
fn backed_when_reserves_cover_supply_and_sources_agree() {
    let f = fake(
        150_000_000,
        &[
            ("http://e1", 100_000_000, 50_000_000),
            ("http://e2", 100_000_000, 50_000_000),
        ],
    );
    let r = audit::run(&f, &cfg(&["http://e1", "http://e2"])).unwrap();
    assert_eq!(r.verdict, Verdict::Backed, "{}", r.reason);
    assert_eq!(r.wallets.len(), 2, "discovery should find 2 unique wallets");
    assert_eq!(
        r.reserve_sats, 150_000_000,
        "unconfirmed UTXOs must not count by default"
    );
}

#[test]
fn undercollateralized_by_one_satoshi_trips() {
    let f = fake(150_000_000, &[("http://e1", 100_000_000, 49_999_999)]);
    let r = audit::run(&f, &cfg(&["http://e1"])).unwrap();
    assert_eq!(r.verdict, Verdict::Undercollateralized);
}

#[test]
fn unconfirmed_counts_only_when_enabled() {
    let f = fake(150_005_000, &[("http://e1", 100_000_000, 50_000_000)]);
    let mut c = cfg(&["http://e1"]);
    assert_eq!(
        audit::run(&f, &c).unwrap().verdict,
        Verdict::Undercollateralized
    );
    c.include_unconfirmed = true;
    assert_eq!(audit::run(&f, &c).unwrap().verdict, Verdict::Backed);
}

#[test]
fn disagreeing_sources_are_inconclusive_never_backed() {
    // e2 is lying (or stale) and claims more BTC; the auditor must refuse a verdict
    let f = fake(
        150_000_000,
        &[
            ("http://e1", 100_000_000, 50_000_000),
            ("http://e2", 900_000_000, 50_000_000),
        ],
    );
    let r = audit::run(&f, &cfg(&["http://e1", "http://e2"])).unwrap();
    assert_eq!(r.verdict, Verdict::Inconclusive);
    assert!(r.reason.contains("disagree"));
}

#[test]
fn no_wallets_with_nonzero_supply_is_inconclusive() {
    let f = fake(1, &[]);
    let mut c = cfg(&["http://e1"]);
    c.bridge = None;
    let r = audit::run(
        &Fake {
            utxos: HashMap::from([("http://e1".to_string(), HashMap::new())]),
            ..f
        },
        &c,
    )
    .unwrap();
    assert_eq!(r.verdict, Verdict::Inconclusive);
}
