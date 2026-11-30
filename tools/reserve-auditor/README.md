# plsBTC reserve auditor

An **independent, read-only** proof-of-reserves check for plsBTC. It holds no keys and sends no transactions.

```text
Σ confirmed BTC at every bridge wallet's P2WPKH address  ≥  plsBTC.totalSupply() / 10^10
```

Why a separate tool in Rust: the bridge is TypeScript, Go and Solidity. A **second implementation in a different language** of the core supply
invariant is less likely to share a bug with the code it checks. During 2024–26, Zcash's turnstile check could be silently disabled in one node
implementation, and the independent second node (Zebra) would have caught it. Same idea here.

## Use

```bash
cargo build --release
./target/release/plsbtc-reserve-auditor \
  --evm-rpc https://rpc.pulsechain.com \
  --token   <plsBTC token address> \
  --bridge  <Bridge address> --from-block <Bridge deployment block> \
  --esplora https://blockstream.info/api,https://mempool.space/api \
  --network bitcoin            # testnet | signet | regtest
# add --json for the full report, --wallet <pkh> to add wallets manually
```

All flags also read from env (`PLSBTC_EVM_RPC`, `PLSBTC_TOKEN_ADDRESS`, `PLSBTC_BRIDGE_ADDRESS`, `PLSBTC_BRIDGE_FROM_BLOCK`, `PLSBTC_ESPLORA`).

| Exit code | Meaning | Suggested action |
|---|---|---|
| 0 | **Backed:** reserves ≥ supply | none |
| 1 | Error: RPC, network or config | retry, page if persistent |
| 2 | **Undercollateralized** | page immediately. Candidate trigger for the mint-path pause |
| 3 | **Inconclusive:** sources disagree, or supply > 0 with no wallets | page. Never treat as backed |

## Misconfiguration guards (fail loudly, never "backed")

Added after test-plan Step 2 (2026-11-30). **Before the fix**, auditing an address with no contract returned **BACKED, exit 0**: the empty
`eth_call` was read as "supply = 0". Now each of these is an error (exit 1):

| Guard | Catches |
|---|---|
| Contract code must exist at `--token` (and `--bridge`) | Typos, an undeployed address, the wrong network |
| An empty `eth_call` return is an error, not zero | Same, plus a non-ERC-20 address |
| `symbol()` must equal `--expect-symbol` (default `plsBTC`, `""` disables) | Pointing at the wrong token (e.g. PulseChain's `pBTC`) |
| `--expect-chain-id` (369 mainnet, 943 testnet v4) | An RPC URL for the wrong chain |

Always pass `--expect-chain-id` in scheduled runs.

## How it works

1. Reads `totalSupply()` from the token at the current PulseChain block (raw JSON-RPC).
2. Discovers wallets from the Bridge's `NewWalletRegistered(bytes32,bytes20)` events, scanned in chunks (`--log-chunk`). It can also take `--wallet`.
3. Derives each wallet's P2WPKH address with **rust-bitcoin** (address derivation only).
4. Sums **confirmed** UTXOs per address from **every** Esplora source. If sources disagree on any wallet, the verdict is **Inconclusive**.
   The reserve total used is the **minimum** across sources.
5. Compares in 18-decimal base units, rounding against the bridge (a 1-base-unit shortfall fails in strict mode).

## Trust assumptions and limits

- **Esplora providers are third parties.** Use at least two independent ones, and for production run your own `electrs`/Esplora against your own Bitcoin
  Core node. rust-bitcoin is **not** used for consensus validation (its README forbids that). Block validity comes from the Esplora backends.
- **Optimistic minting:** if enabled, plsBTC can be minted before a deposit is swept into a wallet, so supply can temporarily exceed wallet reserves.
  Use `--tolerance-bps` deliberately, or keep optimistic minting disabled.
- **In-flight transfers** (moving funds, sweeps in the mempool) can briefly lower confirmed balances. `--include-unconfirmed` counts mempool UTXOs.
- **Not counted:** unswept deposits sitting at per-deposit addresses. Those don't back minted supply unless optimistic minting is on.
- The two chains are read at slightly different moments. Run it periodically and alert on persistent failures, not on a single transient one.

## Tests

`cargo test`: 20 tests, including the misconfiguration guards above (each mutation-tested in isolation), BIP-173 address vectors, rounding against the bridge, a one-satoshi shortfall positive control, unconfirmed
handling, and **disagreeing sources ⇒ Inconclusive (never Backed)**, all against a fake network. A mutation check (forcing the verdict to Backed)
makes the shortfall tests fail.

Live smoke test (2026-11-30), against PulseChain's unrelated `pBTC` fork copy with an empty wallet: `UNDERCOLLATERALIZED`, exit 2.
That run predates the symbol guard. Reproduce it with `--expect-symbol pBTC`. Both Esplora
providers agreed on the tip (978,168). This exercises the pipeline only. It makes no claim about pNetwork's reserves.
