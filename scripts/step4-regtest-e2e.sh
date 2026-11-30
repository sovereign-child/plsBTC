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
# Security properties:
#   - Bitcoin Core is used only if SHA256SUMS carries >= 3 good signatures from DISTINCT builder keys pinned to a
#     guix.sigs commit, and the tarball matches SHA256SUMS. gpg is mandatory. A temporary keyring is used; yours is untouched.
#   - Downloads use HTTPS with certificate verification. USE_DOH only changes DNS, never TLS verification.
#   - bitcoind RPC and hardhat bind to 127.0.0.1 only; RPC password is random per run; the EVM key is Hardhat's public test key.
#   - Your global git config is not modified; deletions are confined to subdirectories of WORK (unsafe WORK values refused).
#   - Residual risk: `yarn install` / `npm ci` run dependency install scripts from the pinned lockfiles, same as CI.
#     For stronger isolation, run inside a disposable VM/container.
#
# Env overrides: REF (git ref, default origin/fix/e2e-harness; use origin/main after #39 merges),
#                BTC_VERSION (default 27.0), WORK (default ~/.cache/plsbtc-step4),
#                USE_DOH=1 (if your DNS sinkholes bitcoincore.org: resolve via DNS-over-HTTPS, TLS + signatures still enforced),
#                BTC_FILES_DIR=<dir> (use Bitcoin Core files you downloaded yourself; verified strictly)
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
# Builder keys are pinned to a reviewed bitcoin-core/guix.sigs commit (override deliberately with GUIX_SIGS_REF).
GUIX_SIGS_REF="${GUIX_SIGS_REF:-3edb056457ae6ae698caa2e85c8c3ad636372471}"   # main @ 2026-11-25
MIN_BUILDER_SIGS="${MIN_BUILDER_SIGS:-3}"
# Local-only regtest RPC credentials, random per run (RPC is bound to 127.0.0.1 anyway).
RPC_USER=plsbtc
RPC_PASS="$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')"
HH_PID=""

# Refuse dangerous WORK paths: this script deletes subdirectories of WORK.
case "$WORK" in
  ""|/|/home|/home/|"$HOME"|"$HOME/"|/tmp|/tmp/) echo "refusing unsafe WORK='$WORK' (use a dedicated directory)" >&2; exit 1 ;;
esac
case "$WORK" in /*) ;; *) echo "WORK must be an absolute path" >&2; exit 1 ;; esac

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
# Integrity never depends on where the files come from: SHA256SUMS must carry >= 3 good builder signatures
# (strict mode, required on every non-default path) and the tarball must match SHA256SUMS.
verify_and_extract() { # verify_and_extract <dir-with-files>
  local dir=$1 tarball="bitcoin-$BTC_VERSION-x86_64-linux-gnu.tar.gz" names good
  cd "$dir"
  for f in "$tarball" SHA256SUMS SHA256SUMS.asc; do [ -s "$f" ] || fail "missing $dir/$f"; done
  command -v gpg >/dev/null || fail "gpg is required to verify Bitcoin Core (sudo apt install gnupg)"
  # 1) authenticity: SHA256SUMS must be signed by >= MIN_BUILDER_SIGS distinct builder keys from the pinned guix.sigs commit
  export GNUPGHOME="$WORK/gnupg"; rm -rf "$GNUPGHOME"; mkdir -p "$GNUPGHOME"; chmod 700 "$GNUPGHOME"
  names=$(curl -fsSL "https://api.github.com/repos/bitcoin-core/guix.sigs/contents/builder-keys?ref=$GUIX_SIGS_REF" \
    | grep -oE '"name": "[^"]+\.gpg"' | cut -d'"' -f4) || fail "could not list builder keys at guix.sigs@$GUIX_SIGS_REF"
  [ -n "$names" ] || fail "no builder keys found at guix.sigs@$GUIX_SIGS_REF"
  for n in $names; do
    curl -fsSL "https://raw.githubusercontent.com/bitcoin-core/guix.sigs/$GUIX_SIGS_REF/builder-keys/$n" | gpg --batch --quiet --import 2>/dev/null || true
  done
  # Machine-readable status lines (locale-independent). GOODSIG = good signature from a non-expired, non-revoked key.
  good=$(LC_ALL=C gpg --batch --status-fd 1 --verify SHA256SUMS.asc SHA256SUMS 2>/dev/null | awk '$2=="GOODSIG"{print $3}' | sort -u | wc -l)
  [ "$good" -ge "$MIN_BUILDER_SIGS" ] || fail "only $good distinct good builder signatures on SHA256SUMS (need >= $MIN_BUILDER_SIGS)"
  echo "SHA256SUMS signed by $good distinct builder keys (guix.sigs@${GUIX_SIGS_REF:0:12})"
  unset GNUPGHOME
  # 2) integrity: the tarball must match the now-authenticated SHA256SUMS
  grep " $tarball\$" SHA256SUMS | sha256sum -c - || fail "CHECKSUM MISMATCH - do not use these files"
  tar -xzf "$tarball" -C "$WORK"
}

bogus_dns() { # true if bitcoincore.org resolves to a sinkhole / non-routable address
  local addrs; addrs=$(getent ahosts bitcoincore.org | awk '{print $1}' | sort -u)
  [ -z "$addrs" ] && return 0
  ! echo "$addrs" | grep -vqE '^(127\.|0\.0\.0\.0|10\.|192\.168\.|2001:db8:|::1$|fe80:)'
}

if [ ! -x "$BIN/bitcoind" ]; then
  tarball="bitcoin-$BTC_VERSION-x86_64-linux-gnu.tar.gz"
  base="https://bitcoincore.org/bin/bitcoin-core-$BTC_VERSION"
  if [ -n "${BTC_FILES_DIR:-}" ]; then
    # Option B: files you downloaded yourself (any network/device). Verified strictly.
    say "Verifying Bitcoin Core $BTC_VERSION files from $BTC_FILES_DIR"
    verify_and_extract "$BTC_FILES_DIR"
  else
    DL="$WORK/dl"; rm -rf "$DL"; mkdir -p "$DL"; cd "$DL"
    resolve=()
    if bogus_dns; then
      if [ "${USE_DOH:-0}" = 1 ]; then
        # Option A: resolve via Cloudflare DNS-over-HTTPS, but keep TLS verification for bitcoincore.org.
        ip=$(curl -fsSL -H 'accept: application/dns-json' 'https://cloudflare-dns.com/dns-query?name=bitcoincore.org&type=A' \
          | grep -oE '"data":"[0-9.]+"' | head -1 | cut -d'"' -f4) || true
        [ -n "$ip" ] || fail "DNS-over-HTTPS lookup failed"
        echo "local DNS returns a sinkhole for bitcoincore.org; using DoH address $ip (TLS still verified)"
        resolve=(--resolve "bitcoincore.org:443:$ip")
      else
        cat >&2 <<MSG

Your network's DNS sinkholes bitcoincore.org (it resolves to: $(getent ahosts bitcoincore.org | awk '{print $1}' | sort -u | tr '\n' ' '))
That is a filter on your router/ISP/security software, so the download cannot work as-is. Choose one:

  A) Bypass the DNS filter for this download only (TLS certificate still verified, builder signatures still required):
       USE_DOH=1 bash scripts/step4-regtest-e2e.sh

  B) Download these 3 files yourself (other network, phone hotspot, browser), put them in one folder, then:
       BTC_FILES_DIR=/path/to/folder bash scripts/step4-regtest-e2e.sh
     $base/$tarball
     $base/SHA256SUMS
     $base/SHA256SUMS.asc

  C) Enable Docker Desktop's WSL integration and use the repo's regtest container instead.
MSG
        fail "bitcoincore.org is blocked by local DNS"
      fi
    fi
    say "Downloading Bitcoin Core $BTC_VERSION"
    for f in "$tarball" SHA256SUMS SHA256SUMS.asc; do curl -fsSLO "${resolve[@]}" "$base/$f" || fail "download failed: $base/$f"; done
    verify_and_extract "$DL"
  fi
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
npx hardhat node --no-deploy --hostname 127.0.0.1 > "$LOG/hardhat-node.log" 2>&1 &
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
