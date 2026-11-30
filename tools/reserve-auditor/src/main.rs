//! CLI. Exit codes: 0 backed · 1 error · 2 undercollateralized · 3 inconclusive.

use clap::Parser;
use plsbtc_reserve_auditor::{audit, btc, http::Ureq};
use std::process::ExitCode;

#[derive(Parser, Debug)]
#[command(version, about = "Read-only proof-of-reserves check for plsBTC")]
struct Cli {
    /// PulseChain JSON-RPC URL
    #[arg(long, env = "PLSBTC_EVM_RPC")]
    evm_rpc: String,
    /// plsBTC token contract address
    #[arg(long, env = "PLSBTC_TOKEN_ADDRESS")]
    token: String,
    /// Bridge contract address (enables wallet discovery from NewWalletRegistered events)
    #[arg(long, env = "PLSBTC_BRIDGE_ADDRESS")]
    bridge: Option<String>,
    /// First block to scan for wallet registrations (the Bridge deployment block)
    #[arg(long, env = "PLSBTC_BRIDGE_FROM_BLOCK", default_value_t = 0)]
    from_block: u64,
    /// Blocks per eth_getLogs request
    #[arg(long, default_value_t = 50_000)]
    log_chunk: u64,
    /// Wallet public key hash (hex, 20 bytes). Repeatable; added to discovered wallets.
    #[arg(long = "wallet")]
    wallets: Vec<String>,
    /// Esplora API base URL. Repeat to cross-check independent providers (recommended: 2+).
    #[arg(long = "esplora", env = "PLSBTC_ESPLORA", value_delimiter = ',')]
    esplora: Vec<String>,
    /// bitcoin | testnet | signet | regtest
    #[arg(long, default_value = "bitcoin")]
    network: String,
    /// Count unconfirmed UTXOs as reserves (off by default)
    #[arg(long)]
    include_unconfirmed: bool,
    /// Allowed shortfall in basis points (0 = strict)
    #[arg(long, default_value_t = 0)]
    tolerance_bps: u32,
    /// Print the full JSON report
    #[arg(long)]
    json: bool,
    /// Expected token symbol; refuse to audit anything else. Pass an empty string to disable.
    #[arg(long, env = "PLSBTC_EXPECT_SYMBOL", default_value = "plsBTC")]
    expect_symbol: String,
    /// Expected EVM chain id (369 PulseChain, 943 PulseChain testnet v4)
    #[arg(long, env = "PLSBTC_EXPECT_CHAIN_ID")]
    expect_chain_id: Option<u64>,
    /// HTTP timeout in seconds
    #[arg(long, default_value_t = 30)]
    timeout: u64,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let cfg = match build_config(&cli) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            return ExitCode::from(1);
        }
    };
    let report = match audit::run(&Ureq::new(cli.timeout), &cfg) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("audit error: {e}");
            return ExitCode::from(1);
        }
    };
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serializable")
        );
    } else {
        println!(
            "{:?}: {} | supply {} sats (ceil) | reserves {} sats | coverage {} bps | {} wallet(s) | EVM block {} | sources {}",
            report.verdict,
            report.reason,
            report.supply_sats_ceil,
            report.reserve_sats,
            report.coverage_bps.map_or("n/a".into(), |c| c.to_string()),
            report.wallets.len(),
            report.evm_block,
            report.esplora_sources.len(),
        );
    }
    match report.verdict {
        audit::Verdict::Backed => ExitCode::SUCCESS,
        audit::Verdict::Undercollateralized => ExitCode::from(2),
        audit::Verdict::Inconclusive => ExitCode::from(3),
    }
}

fn build_config(cli: &Cli) -> Result<audit::Config, String> {
    Ok(audit::Config {
        evm_rpc: cli.evm_rpc.clone(),
        token: cli.token.clone(),
        bridge: cli.bridge.clone(),
        from_block: cli.from_block,
        log_chunk: cli.log_chunk.max(1),
        wallets: cli
            .wallets
            .iter()
            .map(|w| btc::parse_pkh(w))
            .collect::<Result<_, _>>()?,
        esplora: cli.esplora.clone(),
        network: btc::parse_network(&cli.network)?,
        include_unconfirmed: cli.include_unconfirmed,
        tolerance_bps: cli.tolerance_bps,
        expect_symbol: (!cli.expect_symbol.is_empty()).then(|| cli.expect_symbol.clone()),
        expect_chain_id: cli.expect_chain_id,
    })
}
