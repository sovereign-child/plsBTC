//! The audit itself: gather, cross-check sources, decide.

use crate::btc::{self, Balance};
use crate::evm;
use crate::http::{Result, Transport};
use crate::SATOSHI_MULTIPLIER;
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct Config {
    pub evm_rpc: String,
    pub token: String,
    pub bridge: Option<String>,
    pub from_block: u64,
    pub log_chunk: u64,
    pub wallets: Vec<[u8; 20]>,
    pub esplora: Vec<String>,
    pub network: bitcoin::Network,
    pub include_unconfirmed: bool,
    /// Allowed shortfall in basis points before declaring undercollateralization (0 = strict).
    pub tolerance_bps: u32,
    /// Refuse to audit unless the token's `symbol()` equals this (None = skip check).
    pub expect_symbol: Option<String>,
    /// Refuse to audit unless the RPC's chain id equals this (None = skip check).
    pub expect_chain_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    /// Reserves cover supply.
    Backed,
    /// Reserves are below supply beyond the tolerance. Exit code 2.
    Undercollateralized,
    /// Data sources disagree or no wallets found; no verdict is safe. Exit code 3.
    Inconclusive,
}

#[derive(Debug, Clone, Serialize)]
pub struct WalletReport {
    pub pubkey_hash: String,
    pub address: String,
    pub balance: Balance,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub verdict: Verdict,
    pub reason: String,
    pub evm_chain_id: u64,
    pub evm_block: u64,
    pub bitcoin_network: String,
    pub bitcoin_tip_heights: Vec<(String, u64)>,
    pub token: String,
    pub supply_base_units: String,
    pub supply_sats_ceil: u128,
    pub reserve_sats: u128,
    pub coverage_bps: Option<u128>,
    pub include_unconfirmed: bool,
    pub tolerance_bps: u32,
    pub esplora_sources: Vec<String>,
    pub wallets: Vec<WalletReport>,
}

/// Pure decision function (unit-tested). `supply` is in 18-decimal base units.
pub fn decide(supply: u128, reserve_sats: u128, tolerance_bps: u32) -> (Verdict, Option<u128>) {
    if supply == 0 {
        return (Verdict::Backed, None);
    }
    // Compare in base units to avoid rounding in the auditor's favour.
    let reserve_units = reserve_sats.saturating_mul(SATOSHI_MULTIPLIER);
    let coverage_bps = reserve_units.saturating_mul(10_000) / supply;
    let required = 10_000u128.saturating_sub(tolerance_bps as u128);
    if coverage_bps >= required && (tolerance_bps > 0 || reserve_units >= supply) {
        (Verdict::Backed, Some(coverage_bps))
    } else {
        (Verdict::Undercollateralized, Some(coverage_bps))
    }
}

pub fn run(t: &dyn Transport, cfg: &Config) -> Result<Report> {
    if cfg.esplora.is_empty() {
        return Err("at least one --esplora source is required".into());
    }
    let chain_id = evm::chain_id(t, &cfg.evm_rpc)?;
    if let Some(want) = cfg.expect_chain_id {
        if want != chain_id {
            return Err(format!(
                "RPC is chain {chain_id}, expected {want}: wrong network?"
            ));
        }
    }
    let block = evm::block_number(t, &cfg.evm_rpc)?;
    // Misconfiguration guards: an audit of the wrong thing must fail loudly, never report "backed".
    evm::require_code(t, &cfg.evm_rpc, &cfg.token, block)?;
    if let Some(bridge) = &cfg.bridge {
        evm::require_code(t, &cfg.evm_rpc, bridge, block)?;
    }
    if let Some(want) = &cfg.expect_symbol {
        let got = evm::symbol(t, &cfg.evm_rpc, &cfg.token, block)?;
        if &got != want {
            return Err(format!(
                "token symbol is '{got}', expected '{want}': wrong token?"
            ));
        }
    }
    let supply = evm::total_supply(t, &cfg.evm_rpc, &cfg.token, block)?;

    let mut wallets = cfg.wallets.clone();
    if let Some(bridge) = &cfg.bridge {
        for pkh in evm::discover_wallets(
            t,
            &cfg.evm_rpc,
            bridge,
            cfg.from_block,
            block,
            cfg.log_chunk,
        )? {
            if !wallets.contains(&pkh) {
                wallets.push(pkh);
            }
        }
    }

    let mut tips = Vec::new();
    for src in &cfg.esplora {
        tips.push((src.clone(), btc::esplora_tip(t, src)?));
    }

    let mut reports = Vec::new();
    let mut per_source_totals: Vec<u128> = vec![0; cfg.esplora.len()];
    let mut disagreement: Option<String> = None;
    for pkh in &wallets {
        let address = btc::wallet_address(*pkh, cfg.network)?;
        let mut first: Option<Balance> = None;
        for (i, src) in cfg.esplora.iter().enumerate() {
            let b = btc::esplora_balance(t, src, &address)?;
            let counted = b.confirmed_sats as u128
                + if cfg.include_unconfirmed {
                    b.unconfirmed_sats as u128
                } else {
                    0
                };
            per_source_totals[i] += counted;
            match first {
                None => first = Some(b),
                Some(f) if f.confirmed_sats != b.confirmed_sats && disagreement.is_none() => {
                    disagreement = Some(format!(
                        "sources disagree on {address}: {} vs {} confirmed sats",
                        f.confirmed_sats, b.confirmed_sats
                    ));
                }
                _ => {}
            }
        }
        reports.push(WalletReport {
            pubkey_hash: format!("0x{}", hex::encode(pkh)),
            address,
            balance: first.expect("at least one source"),
        });
    }

    let reserve_sats = per_source_totals.iter().copied().min().unwrap_or(0);
    let supply_sats_ceil = supply.div_ceil(SATOSHI_MULTIPLIER);
    let (mut verdict, coverage_bps) = decide(supply, reserve_sats, cfg.tolerance_bps);
    let mut reason = match verdict {
        Verdict::Backed => "reserves cover supply".to_string(),
        _ => format!("reserves {reserve_sats} sats < supply {supply_sats_ceil} sats"),
    };
    if let Some(d) = disagreement {
        verdict = Verdict::Inconclusive;
        reason = d;
    } else if wallets.is_empty() && supply > 0 {
        verdict = Verdict::Inconclusive;
        reason = "no bridge wallets found but supply is non-zero".into();
    }

    Ok(Report {
        verdict,
        reason,
        evm_chain_id: chain_id,
        evm_block: block,
        bitcoin_network: cfg.network.to_string(),
        bitcoin_tip_heights: tips,
        token: cfg.token.clone(),
        supply_base_units: supply.to_string(),
        supply_sats_ceil,
        reserve_sats,
        coverage_bps,
        include_unconfirmed: cfg.include_unconfirmed,
        tolerance_bps: cfg.tolerance_bps,
        esplora_sources: cfg.esplora.clone(),
        wallets: reports,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_BTC_SATS: u128 = 100_000_000;
    const ONE_BTC_UNITS: u128 = ONE_BTC_SATS * SATOSHI_MULTIPLIER;

    #[test]
    fn fully_backed() {
        assert_eq!(decide(ONE_BTC_UNITS, ONE_BTC_SATS, 0).0, Verdict::Backed);
    }

    #[test]
    fn one_satoshi_short_is_undercollateralized_when_strict() {
        // positive control: the smallest possible shortfall must trip the alarm
        assert_eq!(
            decide(ONE_BTC_UNITS, ONE_BTC_SATS - 1, 0).0,
            Verdict::Undercollateralized
        );
    }

    #[test]
    fn sub_satoshi_supply_rounds_against_the_bridge() {
        // supply of 1 sat + 1 base unit needs 2 sats of reserves
        assert_eq!(
            decide(SATOSHI_MULTIPLIER + 1, 1, 0).0,
            Verdict::Undercollateralized
        );
        assert_eq!(decide(SATOSHI_MULTIPLIER + 1, 2, 0).0, Verdict::Backed);
    }

    #[test]
    fn tolerance_allows_small_shortfall_only() {
        assert_eq!(
            decide(ONE_BTC_UNITS, ONE_BTC_SATS * 9_990 / 10_000, 10).0,
            Verdict::Backed
        );
        assert_eq!(
            decide(ONE_BTC_UNITS, ONE_BTC_SATS * 9_980 / 10_000, 10).0,
            Verdict::Undercollateralized
        );
    }

    #[test]
    fn zero_supply_is_backed() {
        assert_eq!(decide(0, 0, 0).0, Verdict::Backed);
    }
}
