//! plsBTC reserve auditor.
//!
//! An independent, read-only check of the bridge's core solvency invariant:
//!
//! ```text
//!   Σ confirmed BTC at every bridge wallet's P2WPKH address  ≥  plsBTC.totalSupply() / 10^10
//! ```
//!
//! It is deliberately a *second implementation* in a different language from the bridge's
//! TypeScript/Go components, so a bug in one is less likely to be shared by the other
//! (lesson from Zcash's independent Zebra node, see research/security in the Equilibrium repo).
//! It holds no keys and sends no transactions.

pub mod audit;
pub mod btc;
pub mod evm;
pub mod http;

/// plsBTC has 18 decimals and is minted at `satoshis * 10^10` (TBTCVault `SATOSHI_MULTIPLIER`).
pub const SATOSHI_MULTIPLIER: u128 = 10_000_000_000;
