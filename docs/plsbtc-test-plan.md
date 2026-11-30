# plsBTC: step-by-step safe test plan

This is the single ordered path from "unit tests pass" to "open to testers". It ties together the existing guides (`TESTNET.md`,
`system-tests/regtest/RUNBOOK.md`, `docs/plsbtc-testnet-deploy-runbook.md`, `docs/plsbtc-test-signer-spec.md`) and the reserve auditor
(`tools/reserve-auditor/`). **Mainnet is out of scope.** It stays behind audits, a testnet soak, a bug bounty and guarded caps.

## Safety rules (apply to every step)

1. **No real value, ever.** Regtest coins first, then Bitcoin testnet/signet faucet coins and PulseChain testnet v4 (chain 943) faucet PLS.
   **Never** a mainnet key, a personal wallet, or real BTC/PLS.
2. **Fresh, dedicated test keys**, generated for this purpose only. Keep them in `.env` / `.env.testnet` (gitignored) or a secrets manager.
   Never in code, chat, docs or screenshots. Rotate freely. A key that ever touched a public channel is burned.
3. **No fundable deposit address before signer milestone M3** (`plsbtc-test-signer-spec.md`). Until then the API stays in `mock` mode or the
   deposit UI is disabled, the portal shows "Simulated demo — do not send BTC", and the testnet site is `noindex`.
4. **Every check has a positive control**, a deliberate "this must fail" case: a tampered proof is rejected, the auditor trips on a shortfall,
   a pause actually blocks. A check that can't fail proves nothing.
5. **Don't advance on red.** Each step lists pass criteria and stop conditions. A failure is investigated and logged, never skipped.
6. **Log every run** in the table at the bottom: date, commit, command, result. Results in chat don't count.

## Where Claude helps vs where you act

| Step | Who runs it | Keys or funds involved |
|---|---|---|
| 1–2 | Claude, locally | None |
| 3–5 | You start Docker / Bitcoin Core. Claude drives and verifies | Local throwaway regtest keys only |
| 6–8 | You run deploys with your testnet key. Claude prepares commands and verifies on-chain (read-only) | Testnet-only keys, faucet coins |
| 9–10 | Together | Testnet only |

---

## Step 0: Prepare (once)

- **Merge order:** #38 → #39 → #40 (rebase after #39) → #41, or test from the current branches and re-run after merging.
- **Tools:** Node 22 (`nvm use 22`), Foundry (`cast`), Rust (auditor), Docker Desktop running and reachable from WSL (Settings → Resources →
  WSL integration), Bitcoin Core 27.x for regtest (or the regtest Docker image).
- **Fresh testnet keys:** a PulseChain testnet deployer EOA (e.g. `cast wallet new`, stored only in `.env.testnet`), faucet PLS on chain 943, and later a
  Bitcoin testnet/signet wallet with faucet coins.
- **Secret hygiene:** confirm `git status` never shows `.env*` files. `.gitignore` covers `.env`, `.env.testnet` and (since this plan) `.env.*` except examples.

**Pass:** tools print versions, the test key's address has faucet PLS, `git check-ignore .env.testnet` matches.

## Step 1: Offline unit tests (no network, no keys)

| Component | Command | Pass |
|---|---|---|
| Relay maintainer | `cd apps/plsbtc-relay-maintainer && npm run typecheck && npm test` | All non-live tests pass |
| Bridge API | `cd apps/plsbtc-bridge-api && npm run typecheck && npm run build` | Clean |
| Portal | `cd apps/plsbtc-portal && npm run build` | Builds; assets resolve |
| Reserve auditor | `cd tools/reserve-auditor && cargo test --locked` | 20 pass |
| Contracts (token, vault, bridge subsets) | `cd solidity && npx hardhat test test/bridge/VendingMachine.test.ts test/vault/TBTCVault.test.ts` | Known: 1 pre-existing failure (`Not owner`, deploy script 27). Anything new = stop |

**Stop if:** any new failure, or a test that passes when its positive control is reverted.

## Step 2: Live read-only checks (public networks, no keys)

**Use Bitcoin testnet4 or signet, not testnet3.** On 2026-11-30, Blockstream's testnet3 index was **~25.5 h stale** (502 errors, and its tip matched
mempool.space's block from a day earlier), while both providers agreed exactly on testnet4 and signet. Bitcoin is also retiring testnet3.

- **Bitcoin header/PoW logic against real headers** (relay maintainer live tests), on **both** providers:
  ```bash
  cd apps/plsbtc-relay-maintainer
  for base in https://mempool.space/testnet4/api https://blockstream.info/testnet4/api \
              https://mempool.space/signet/api   https://blockstream.info/signet/api; do
    NODE_OPTIONS="--dns-result-order=ipv4first --network-family-autoselection-attempt-timeout=2000" \
    RUN_BTC_INTEGRATION=1 BTC_ESPLORA_URL=$base npm test
  done
  ```
  The `NODE_OPTIONS` line is needed **on WSL**. It has no IPv6 route, and Node's connection fallback times out (`ENETUNREACH`/`ETIMEDOUT` to Blockstream) even though `curl` works.
- **Auditor misconfiguration checks** (no deployment needed). Each must **error (exit 1)**, never report Backed:
  ```bash
  A=tools/reserve-auditor/target/release/plsbtc-reserve-auditor
  $A --evm-rpc https://rpc.v4.testnet.pulsechain.com --expect-chain-id 943 --token 0x000000000000000000000000000000000000dEaD \
     --esplora https://mempool.space/testnet4/api,https://blockstream.info/testnet4/api --network testnet   # no code → error
  $A --evm-rpc https://rpc.pulsechain.com --expect-chain-id 369 --token 0x5228a22e72ccc52d415ecfd199f99d0665e7733b \
     --esplora https://mempool.space/api                                                                  # wrong token → error
  $A --evm-rpc https://rpc.pulsechain.com --expect-chain-id 943 --token 0x5228a22e72ccc52d415ecfd199f99d0665e7733b \
     --esplora https://mempool.space/api                                                                  # wrong chain → error
  ```

**Pass:** 22/22 relay tests on every provider and network listed, and all three auditor cases exit 1. **Stop if:** PoW checks fail, providers disagree persistently on testnet4/signet, or the auditor ever reports Backed for a misconfiguration.

## Step 3: Local mock stack (no chain)

Either `./testnet-start.sh` (Docker), or **natively without Docker** (what was run on 2026-11-30):
```bash
# bridge API in mock mode (state in a throwaway file)
cd apps/plsbtc-bridge-api && npm run build && npm run test:unit && npm run test:contract
PORT=3007 BRIDGE_API_MODE=mock STORE_FILE_PATH=/tmp/plsbtc-state.json node dist/index.js &
# portal wired to it, demo mode is the default (VITE_LIVE_BRIDGE unset)
cd ../plsbtc-portal && VITE_BRIDGE_API_URL=http://localhost:3007 VITE_PULSECHAIN_CHAIN_ID=943 npm run build && npx vite preview --port 4173 &
# open http://localhost:4173 in a Windows browser (WSL2 forwards localhost)
```
Then walk through `TESTNET.md` "What to Test".

**Checks (each one was run):**
- [x] `/health` reports `mode: mock`, and `mintingAllowed: false` with 0 guardians.
- [x] **Must fail:** a deposit with no active guardian is refused (`guardian_quorum_unmet`). An invalid payload returns HTTP 400.
- [x] After a heartbeat, the deposit returns `DEMO-DO-NOT-SEND-…`. **Never a real-looking BTC address.**
- [x] Deposit lifecycle: confirming 1→6 → `minted`. Redemption: initialized → pending_wallet → btc_broadcast → `completed`.
- [x] `/metrics` exposes `plsbtc_*` series, including the refused deposit as a failure.
- [x] Portal: title "plsBTC Portal", demo banner ("Simulated testnet demo… Do not send BTC") in the bundle, wired to the API, **0 stray `pBTC` strings**, CORS preflight OK.
- [x] **Must fail:** the API refuses to start in a non-mock mode without `GUARDIAN_KEYS` (fail-closed).
- [ ] Docker-only extras (Prometheus/Grafana/monitor, guardian-heartbeat sidecar): run with `testnet-start.sh` once Docker Desktop's WSL integration is enabled.
- [ ] Human visual walkthrough in a browser, including wallet connect.

**Pass:** all of the above. **Stop if:** any real deposit address appears, or minting works without guardian quorum.
**Note for Step 6:** `CORS_ORIGIN=*` reflects any origin. Set it to the portal's real domain on the testnet deployment.

## Step 4: Local regtest SPV end-to-end

**One command** (run in your own terminal; it downloads and verifies Bitcoin Core, so it needs normal internet access):
```bash
bash scripts/step4-regtest-e2e.sh            # after PR #39 merges: REF=origin/main bash scripts/step4-regtest-e2e.sh
```
If your network's DNS sinkholes `bitcoincore.org` (seen 2026-11-30: it resolved to the non-routable `2001:db8::/32` range), the script
detects it and offers two options. `USE_DOH=1` resolves via DNS-over-HTTPS (TLS still verified). `BTC_FILES_DIR=<dir>` uses files you downloaded
elsewhere. **Either way the same verification applies:** SHA256SUMS must carry ≥ 3 good signatures from *distinct* Bitcoin Core builder keys
pinned to a `guix.sigs` commit (gpg mandatory, temporary keyring), then the tarball must match it. Negative test run: a fake release signed by
an attacker key was rejected, with nothing extracted, while 40 real builder keys loaded.

It runs PR #39's harness in an isolated
worktree, starts bitcoind regtest + hardhat, deploys LightRelay + the SPV verifier, runs the driver, prints `STEP 4: PASS/FAIL`, and always
cleans up. Logs: `~/.cache/plsbtc-step4/logs`.

Manual equivalent:

Follow `system-tests/regtest/RUNBOOK.md` Level 3: Bitcoin Core regtest, local hardhat node, deploy relay, genesis, inclusion proof
(or run `.github/workflows/plsbtc-e2e.yml` locally).

**Pass:** the on-chain proof is accepted **and** the one-bit-tampered proof reverts (positive control). **Stop if:** either result differs.

## Step 5: Local regtest deposit → sweep → mint (signer milestone M2)

Needs the test signer (M2 in `plsbtc-test-signer-spec.md`). Reveal a deposit, the signer sweeps on regtest, `submitDepositSweepProof` succeeds, the Bank is
credited, **plsBTC** is minted. Then run the **reserve auditor on regtest** (`--network regtest`, local Esplora/electrs):
- Expect **exit 0** (backed).
- **Positive control:** move regtest BTC out of the wallet (or add a fake wallet in the config) and expect **exit 2**.
- **Positive control:** point the second `--esplora` at a deliberately stale or wrong source and expect **exit 3**.

**Pass:** all three auditor outcomes behave, and supply equals the swept sats × 10¹⁰. **Stop if:** the auditor ever says Backed when reserves are short.

## Step 6: PulseChain testnet deploy (contracts live, deposits still simulated)

`docs/plsbtc-testnet-deploy-runbook.md` §1–4, with your dedicated testnet deployer key.

**Pass:** the runbook §6 checklist:
- bytecode is live;
- `Bank.bridge() == Bridge`;
- `Bridge.isVaultTrusted(TBTCVault)`;
- `LightRelay.ready()`;
- token `name()`/`symbol()` read **plsBTC** (`cast call <token> "symbol()(string)" --rpc-url https://rpc.v4.testnet.pulsechain.com`);
- the portal shows real addresses, and deposits are still **simulated**.

**Stop if:** wiring assertions fail or metadata isn't plsBTC.

## Step 7: Bitcoin testnet deposit → mint (signer M3)

Tiny faucet amounts only. Then flip off demo mode **only after this step passes end to end and the custody disclosure is live**.
- Schedule the auditor (e.g. every 10 minutes) against **testnet4** (`https://mempool.space/testnet4/api,https://blockstream.info/testnet4/api`) with `--bridge` + deployment block, `--expect-chain-id 943`, alerts on exit 1 (persistent), 2 and 3.
- Confirm the minted plsBTC equals the deposited sats minus fees, × 10¹⁰.

**Pass:** the deposit is minted, the auditor shows Backed with real wallets, alerts are wired (test them by temporarily adding a fake wallet → exit 2 → alert fires).

## Step 8: Redemption (signer M4)

Redeem plsBTC → BTC testnet. Supply drops at the request and BTC leaves after. The auditor stays Backed throughout (reserves ≥ supply).

**Pass:** BTC arrives at the redeemer address, supply and reserves reconcile, nothing stuck.

## Step 9: Adversarial drills (testnet)

| Drill | Expect |
|---|---|
| Stop the relay maintainer for > 1 h | Proofs fail safely and alerts fire. No funds move incorrectly |
| Signer offline mid-sweep | Deposit stays refundable after the timeout. No loss |
| One Esplora source returns stale data | Auditor → Inconclusive (exit 3), alert |
| PulseChain RPC down | Auditor → error (exit 1), retry, alert if persistent |
| Mint-path pause drill (once built) | Mints blocked, transfers and redemptions unaffected, pause auto-expires |
| Tampered SPV proof submitted on testnet | Reverts |

## Step 10: Open to testers (signer M5)

Custody disclosure ("centralized testnet custody"), small caps, monitoring on, feedback channel (`docs/plsbtc-testnet-onboarding-and-feedback.adoc`).

---

## Test log

| Date | Step | Commit | Command | Result | Notes |
|---|---|---|---|---|---|
| 2026-11-30 | 3 | 9512a956 | Step 3 native (no Docker) | **PASS** (core stack): bridge-api contract smoke + 9 unit tests; live mock API gates, deposit→minted and redemption→completed lifecycles, metrics, portal build/serve/CORS, fail-closed startup | Docker-only monitoring extras and the human browser walkthrough are still open. Recommend restricting `CORS_ORIGIN` at Step 6 |
| 2026-11-30 | 2 | ab51ccab | Step 2 commands | **PASS after fix**: relay live tests 22/22 on testnet4 + signet × mempool.space + Blockstream. Auditor misconfiguration cases all exit 1 | **Found and fixed a real auditor bug**: a no-code token address returned BACKED/exit 0 (empty `eth_call` read as supply 0). Added guards + 7 tests, mutation-tested. Also found Blockstream testnet3 ~25.5 h stale → plan now uses testnet4/signet. WSL needs `NODE_OPTIONS` ipv4first |
| 2026-11-30 | 1 | a85f9d1a | Step 1 table, Node v24.15.0 | **PASS**: relay typecheck OK + 20 pass / 2 skipped (live); bridge-api typecheck+build OK; portal build OK; auditor 13/13; contracts 76 passing / 1 failing | The 1 failure is the known pre-existing `Not owner` (deploy script 27). PR #39 adds 7 more relay tests once merged |
