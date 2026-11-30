#!/usr/bin/env bash
# Step 4 of docs/plsbtc-test-plan.md in one command: local Bitcoin regtest + local EVM SPV end-to-end.
#
#   bash scripts/step4-regtest-e2e.sh
#
# What it does (all local, no real coins, no real keys):
#   1. Downloads Bitcoin Core (default 27.0) if missing. Verifies SHA256 against the release manifest, and if gpg is
#      present, requires >= 3 good builder signatures (bitcoin-core/guix.sigs builder keys).
#   2. Checks out the e2e harness (default: PR #39's branch) in a separate git worktree. Your branches are untouched.
#   3. Starts bitcoind regtest + a local hardhat node, deploys LightRelay + the SPV verifier.
#   4. Runs the genesis + inclusion-proof driver: a real regtest proof must be ACCEPTED on-chain, and a one-bit
#      tampered proof must be REJECTED.
#   5. Always cleans up (stops bitcoind and hardhat, deletes regtest data). Logs stay in $WORK/logs.
#
# Env overrides: REF (git ref, default origin/fix/e2e-harness; use origin/main after #39 merges),
#                BTC_VERSION (default 27.0), WORK (default ~/.cache/plsbtc-step4)
set -euo pipefail

REF="${REF:-origin/fix/e2e-harness}"
BTC_VERSION="${BTC_VERSION:-27.0}"
WORK="${WORK:-$HOME/.cache/plsbtc-step4}"
REPO="$(git -C "$(dirname "$0")/.." rev-parse --show-toplevel)"
LOG="$WORK/logs"
BIN="$WORK/bitcoin-$BTC_VERSION/bin"
WT="$WORK/worktree"
DATA="$WORK/regtest-data"
# Hardhat's well-known account #1: public, local-only test key (never a real key). It is the LightRelay owner on localhost.
HARDHAT_ACCOUNT_1_KEY="0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
RPC_USER=pbtc RPC_PASS=pbtc
HH_PID=""

mkdir -p "$LOG"
say() { printf '\n==> %s\n' "$*"; }
fail() { printf '\nSTEP 4: FAIL - %s\n(logs: %s)\n' "$*" "$LOG" >&2; exit 1; }

cleanup() {
  set +e
  [ -n "$HH_PID" ] && kill "$HH_PID" 2>/dev/null
  if [ -x "$BIN/bitcoin-cli" ] && [ -d "$DATA" ]; then
    "$BIN/bitcoin-cli" -regtest -datadir="$DATA" -rpcuser=$RPC_USER -rpcpassword=$RPC_PASS -rpcport=18443 stop >/dev/null 2>&1
    sleep 2
  fi
  rm -rf "$DATA"
}
trap cleanup EXIT

wait_for() { # wait_for <seconds> <description> <command...>
  local secs=$1 what=$2; shift 2
  for _ in $(seq 1 "$secs"); do "$@" >/dev/null 2>&1 && { echo "$what ready"; return 0; }; sleep 1; done
  fail "$what did not become ready within ${secs}s"
}

# ---------------------------------------------------------------- 0. preflight
say "Preflight"
for tool in git curl sha256sum tar node npm yarn npx; do command -v "$tool" >/dev/null || fail "'$tool' not found"; done
for port in 18443 8545; do
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then fail "port $port is already in use (stop the other process first)"; fi
done
echo "node $(node -v), yarn $(yarn -v), repo $REPO, ref $REF"

# ---------------------------------------------------------------- 1. Bitcoin Core
if [ ! -x "$BIN/bitcoind" ]; then
  say "Downloading and verifying Bitcoin Core $BTC_VERSION"
  DL="$WORK/dl"; rm -rf "$DL"; mkdir -p "$DL"; cd "$DL"
  base="https://bitcoincore.org/bin/bitcoin-core-$BTC_VERSION"
  tarball="bitcoin-$BTC_VERSION-x86_64-linux-gnu.tar.gz"
  for f in "$tarball" SHA256SUMS SHA256SUMS.asc; do curl -fsSLO "$base/$f" || fail "download failed: $base/$f"; done
  grep " $tarball\$" SHA256SUMS | sha256sum -c - || fail "CHECKSUM MISMATCH - do not use this download"
  if command -v gpg >/dev/null; then
    export GNUPGHOME="$DL/gnupg"; mkdir -p "$GNUPGHOME"; chmod 700 "$GNUPGHOME"
    keys=$(curl -fsSL https://api.github.com/repos/bitcoin-core/guix.sigs/contents/builder-keys \
      | grep -oE '"download_url": "[^"]+\.gpg"' | cut -d'"' -f4) || fail "could not list builder keys"
    for k in $keys; do curl -fsSL "$k" | gpg --quiet --import 2>/dev/null || true; done
    good=$(gpg --verify SHA256SUMS.asc SHA256SUMS 2>&1 | grep -c 'Good signature' || true)
    [ "$good" -ge 3 ] || fail "only $good good builder signatures on SHA256SUMS (need >= 3)"
    echo "builder signatures on SHA256SUMS: $good good"
    unset GNUPGHOME
  else
    echo "WARNING: gpg not found - checksum verified, builder-signature check skipped"
  fi
  tar -xzf "$tarball" -C "$WORK"
fi
"$BIN/bitcoind" -version | head -1

# ---------------------------------------------------------------- 2. isolated checkout
say "Checking out $REF in an isolated worktree"
git -C "$REPO" fetch -q origin
git -C "$REPO" worktree remove --force "$WT" >/dev/null 2>&1 || rm -rf "$WT"
git -C "$REPO" worktree prune
git -C "$REPO" worktree add -q --detach "$WT" "$REF"
RELAY_DIR=$(ls -d "$WT"/apps/*relay-maintainer 2>/dev/null | head -1)
[ -n "$RELAY_DIR" ] || fail "relay-maintainer app not found in $REF"
echo "worktree $WT ($(git -C "$WT" rev-parse --short HEAD)), relay app $(basename "$RELAY_DIR")"

# git:// -> https:// for dependency fetches, scoped to this script only (no change to your global git config)
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0='url.https://.insteadOf' GIT_CONFIG_VALUE_0='git://'

# ---------------------------------------------------------------- 3. bitcoind regtest
say "Starting bitcoind regtest"
rm -rf "$DATA"; mkdir -p "$DATA"
"$BIN/bitcoind" -regtest -daemon -server -txindex -datadir="$DATA" \
  -rpcuser=$RPC_USER -rpcpassword=$RPC_PASS -rpcport=18443 -rpcbind=127.0.0.1 -rpcallowip=127.0.0.1 \
  -fallbackfee=0.0002 > "$LOG/bitcoind.out" 2>&1 || fail "bitcoind failed to start"
wait_for 60 "bitcoind RPC" "$BIN/bitcoin-cli" -regtest -datadir="$DATA" -rpcuser=$RPC_USER -rpcpassword=$RPC_PASS -rpcport=18443 getblockchaininfo

# ---------------------------------------------------------------- 4. local EVM + contracts
say "Installing contract dependencies (first run can take several minutes)"
cd "$WT/solidity"
yarn install --frozen-lockfile --ignore-engines > "$LOG/yarn-install.log" 2>&1 || fail "yarn install failed (see yarn-install.log)"
say "Compiling contracts"
npx hardhat compile > "$LOG/hardhat-compile.log" 2>&1 || fail "hardhat compile failed"
say "Starting hardhat node and deploying LightRelay + SPV verifier"
npx hardhat node --no-deploy > "$LOG/hardhat-node.log" 2>&1 &
HH_PID=$!
wait_for 120 "hardhat node" curl -sf -X POST -H 'content-type: application/json' \
  --data '{"jsonrpc":"2.0","id":1,"method":"eth_blockNumber","params":[]}' http://127.0.0.1:8545
npx hardhat deploy --network localhost --tags LightRelay > "$LOG/deploy-relay.log" 2>&1 || fail "LightRelay deploy failed"
RELAY_ADDRESS=$(node -e "console.log(require('./deployments/localhost/LightRelay.json').address)")
SPV_VERIFIER_ADDRESS=$(npx hardhat run --no-compile scripts/deploy-e2e-spv-verifier.ts --network localhost 2>"$LOG/deploy-verifier.err" \
  | grep '^SPV_VERIFIER_ADDRESS=0x' | cut -d= -f2) || true
[ -n "$SPV_VERIFIER_ADDRESS" ] || fail "SPV verifier deploy failed (see deploy-verifier.err)"
echo "LightRelay $RELAY_ADDRESS, SPV verifier $SPV_VERIFIER_ADDRESS"

# ---------------------------------------------------------------- 5. the e2e
say "Installing relay-maintainer dependencies"
cd "$RELAY_DIR"
npm ci > "$LOG/npm-ci.log" 2>&1 || fail "npm ci failed (see npm-ci.log)"
say "Running genesis + SPV inclusion-proof e2e"
set +e
BITCOIND_RPC_URL=http://127.0.0.1:18443 BITCOIND_RPC_USER=$RPC_USER BITCOIND_RPC_PASS=$RPC_PASS \
EVM_RPC_URL=http://127.0.0.1:8545 MAINTAINER_PRIVATE_KEY="$HARDHAT_ACCOUNT_1_KEY" PROOF_LENGTH=4 \
RELAY_ADDRESS="$RELAY_ADDRESS" SPV_VERIFIER_ADDRESS="$SPV_VERIFIER_ADDRESS" \
  npm run -s e2e:regtest 2>&1 | tee "$LOG/e2e.log"
set -e

accepted=$(grep -c "on-chain BitcoinTx.validateProof accepted the proof" "$LOG/e2e.log" || true)
rejected=$(grep -c "tampered merkle proof rejected on-chain" "$LOG/e2e.log" || true)
passed=$(grep -c "e2e PASSED" "$LOG/e2e.log" || true)

printf '\n----------------------------------------------------------------\n'
printf 'Bitcoin Core      : %s\n' "$("$BIN/bitcoind" -version | head -1)"
printf 'Harness ref       : %s (%s)\n' "$REF" "$(git -C "$WT" rev-parse --short HEAD)"
printf 'Real proof        : %s\n' "$([ "$accepted" -ge 1 ] && echo 'ACCEPTED on-chain (expected)' || echo 'NOT accepted')"
printf 'Tampered proof    : %s\n' "$([ "$rejected" -ge 1 ] && echo 'REJECTED on-chain (expected)' || echo 'NOT rejected')"
printf 'Logs              : %s\n' "$LOG"
if [ "$passed" -ge 1 ] && [ "$accepted" -ge 1 ] && [ "$rejected" -ge 1 ]; then
  printf '\nSTEP 4: PASS\n'
else
  fail "e2e did not pass (see e2e.log)"
fi
