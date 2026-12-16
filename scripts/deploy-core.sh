#!/usr/bin/env bash
# Deploy Trustline core on a Stellar network:
#   1) The registry's timelock (registry-timelock: OpenZeppelin's timelock controller), administering itself
#   2) TrustlineRegistry, administered by the timelock from the start, with its oracles and guardians
#   3) Patch this network's VALIDATION_REGISTRY, build & upload the TrustlineOracleVE WASM (no deploy)
#   4) Append an entry to deployments.json (committed reference for clients)
#
# The deployer key never holds the registry: every change to it goes through the timelock, where a multisig
# proposes, cancellers can veto and anyone executes once the delay has passed. Guardians remove an oracle
# at once. Client Validation Engines are not deployed here: clients deploy their own with VE_WASM_HASH.
#
# Env:
#   STELLAR_ACCOUNT      CLI identity (funded) that pays for the deployment (required). It gets no right.
#   STELLAR_NETWORK      default: testnet
#   BACKEND_ORACLES      Comma-separated G… addresses allowed to add_tx (required).
#   GUARDIANS            Comma-separated accounts that remove an oracle, or cancel a pending admin transfer,
#                        at once (registry guardians). Required on mainnet.
#   TIMELOCK_PROPOSERS   Comma-separated proposers, a multisig account in production. Default on testnet: the
#                        deployer. Required on mainnet, without the deployer.
#   TIMELOCK_CANCELLERS  Comma-separated accounts that can only cancel (veto), e.g. one account per team
#                        member. Required on mainnet. Proposers can cancel too.
#   TIMELOCK_EXECUTORS   Comma-separated executors. Default: none, so anyone can execute a ready operation.
#   TIMELOCK_DELAY       Delay of every operation, in ledgers (default: 34560, about 2 days at 5 s a ledger;
#                        at least that on mainnet)
#
# Writes (commit & push):
#   contracts/trustline-oracle-ve/src/registry_address.rs  (this network's VALIDATION_REGISTRY)
#   deployments.json                                       (append ve_uploads entry)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
NETWORK="${STELLAR_NETWORK:-testnet}"
SOURCE="${STELLAR_ACCOUNT:?Set STELLAR_ACCOUNT to a funded stellar CLI identity}"

REGISTRY_RS="$ROOT/contracts/trustline-oracle-ve/src/registry_address.rs"
DEPLOYMENTS_JSON="$ROOT/deployments.json"

# Timelock delay, in ledgers (about 5 s each).
LEDGER_SECS=5
DELAY="${TIMELOCK_DELAY:-34560}"

# Trustline backend chain ids: 1=mainnet, 2=testnet, 3=futurenet
# The engine is built for mainnet by default, with a cargo feature for the other networks.
case "$NETWORK" in
  mainnet) CHAIN_ID=1; VE_FEATURES=() ;;
  testnet) CHAIN_ID=2; VE_FEATURES=(--features testnet) ;;
  futurenet) CHAIN_ID=3; VE_FEATURES=(--features futurenet) ;;
  *)
    echo "ERROR: unsupported STELLAR_NETWORK='$NETWORK' (expected mainnet|testnet|futurenet)" >&2
    exit 1
    ;;
esac

ADDR="$(stellar keys address "$SOURCE")"
ORACLES="${BACKEND_ORACLES:?Set BACKEND_ORACLES to the backend publisher address(es), G…,G…}"
GUARDIANS="${GUARDIANS:-}"
CANCELLERS="${TIMELOCK_CANCELLERS:-}"
EXECUTORS="${TIMELOCK_EXECUTORS:-}"
if [[ "$NETWORK" == mainnet ]]; then
  PROPOSERS="${TIMELOCK_PROPOSERS:?On mainnet, set TIMELOCK_PROPOSERS (a multisig account, not the deployer)}"
else
  PROPOSERS="${TIMELOCK_PROPOSERS:-$ADDR}"
fi

echo "Deployer (pays, gets no right): $ADDR"
echo "Backend oracles: $ORACLES"
echo "Network: $NETWORK (chain_id=$CHAIN_ID)"

strip_quotes() {
  tr -d '"'
}

# Comma-separated list -> one item per line.
each() {
  tr ',' '\n' <<<"$1" | sed 's/^ *//; s/ *$//' | grep -v '^$' || true
}

# "a,b" -> ["a","b"] (empty -> [])
json_addresses() {
  python3 - "$1" <<'PY'
import json, sys
print(json.dumps([a.strip() for a in sys.argv[1].split(",") if a.strip()]))
PY
}

invoke() {
  local id="$1"
  shift
  stellar contract invoke --id "$id" --network "$NETWORK" --source-account "$SOURCE" -- "$@"
}

view() {
  local id="$1"
  shift
  stellar contract invoke --id "$id" --network "$NETWORK" --source-account "$SOURCE" --send=no -- "$@" | strip_quotes
}

# Rewrite (or add) this network's VALIDATION_REGISTRY line, keeping the other networks' lines.
patch_registry_const() {
  python3 - "$REGISTRY_RS" "$NETWORK" "$1" <<'PY'
import sys
path, network, registry = sys.argv[1:4]
cfg = {
    "mainnet": 'not(any(feature = "testnet", feature = "futurenet"))',
    "testnet": 'feature = "testnet"',
    "futurenet": 'feature = "futurenet"',
}[network]
attr = f"#[cfg({cfg})]"
line = f'pub const VALIDATION_REGISTRY: &str = "{registry}";'
lines = open(path, encoding="utf-8").read().splitlines()
if attr in lines:
    lines[lines.index(attr) + 1] = line
else:
    lines += [attr, line]
open(path, "w", encoding="utf-8").write("\n".join(lines) + "\n")
PY
}

# On-chain contract version() constants (baked into WASM / deployed registry).
read_src_version() {
  local file="$1"
  python3 - "$file" <<'PY'
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
m = re.search(r"pub fn version\([^)]*\)\s*->\s*u32\s*\{\s*(\d+)", text)
if not m:
    sys.exit(f"could not parse version() in {sys.argv[1]}")
print(m.group(1))
PY
}

append_ve_upload() {
  python3 - "$DEPLOYMENTS_JSON" "$NETWORK" "$CHAIN_ID" "$@" <<'PY'
import json, sys
path, network, chain_id, wasm_hash, ve_ver, reg_id, reg_ver, timelock, timelock_hash = sys.argv[1:10]
try:
    data = json.load(open(path, encoding="utf-8"))
except FileNotFoundError:
    data = {}
net = data.setdefault(network, {})
uploads = net.setdefault("ve_uploads", [])
uploads.append({
    "wasm_hash": wasm_hash,
    "version": int(ve_ver),
    "chain_id": int(chain_id),
    "registry_contract_id": reg_id,
    "registry_version": int(reg_ver),
    # Registry admin
    "registry_timelock": timelock,
    "registry_timelock_wasm_hash": timelock_hash,
})
json.dump(data, open(path, "w", encoding="utf-8"), indent=2)
open(path, "a", encoding="utf-8").write("\n")
PY
}

VE_VERSION="$(read_src_version "$ROOT/contracts/ve-core/src/lib.rs")"
REG_VERSION_SRC="$(read_src_version "$ROOT/contracts/trustline-registry/src/lib.rs")"

# ---- Step 0: checks, before any transaction ----
# A mistyped address would otherwise fail halfway, after the registry is deployed.
for a in $(each "$ORACLES") $(each "$GUARDIANS") $(each "$PROPOSERS") $(each "$CANCELLERS") $(each "$EXECUTORS"); do
  [[ "$a" =~ ^[GC][A-Z2-7]{55}$ ]] || { echo "ERROR: not a Stellar address: '$a'" >&2; exit 1; }
done
[[ -n "$(each "$ORACLES")" ]] || { echo "ERROR: no backend oracle" >&2; exit 1; }
[[ -n "$(each "$PROPOSERS")" ]] || { echo "ERROR: no proposer" >&2; exit 1; }
[[ "$DELAY" =~ ^[0-9]+$ ]] || { echo "ERROR: TIMELOCK_DELAY must be a number of ledgers" >&2; exit 1; }
if [[ "$NETWORK" == mainnet ]]; then
  ! grep -qx "$ADDR" <<<"$(each "$PROPOSERS")" || { echo "ERROR: on mainnet the deployer cannot be a proposer" >&2; exit 1; }
  [[ -n "$(each "$CANCELLERS")" ]] || { echo "ERROR: on mainnet, set TIMELOCK_CANCELLERS" >&2; exit 1; }
  [[ -n "$(each "$GUARDIANS")" ]] || { echo "ERROR: on mainnet, set GUARDIANS: nobody could remove an oracle at once" >&2; exit 1; }
  [[ "$DELAY" -ge 34560 ]] || { echo "ERROR: on mainnet, TIMELOCK_DELAY must be at least 34560 ledgers (about 48 hours)" >&2; exit 1; }
fi
[[ -n "$(each "$GUARDIANS")" ]] || echo "WARNING: no guardian: removing an oracle will wait for the timelock" >&2

# ---- Step 1: the registry's timelock ----
# Proposers also become cancellers. No external admin (--admin omitted): the timelock administers itself,
# so its own roles and delay also go through its delay.
echo "==> Building TrustlineRegistry and the registry's timelock"
(cd "$ROOT" && stellar contract build --package trustline-registry >/dev/null)
(cd "$ROOT" && stellar contract build --package registry-timelock >/dev/null)

REG_WASM="$ROOT/target/wasm32v1-none/release/trustline_registry.wasm"
TL_WASM="$ROOT/target/wasm32v1-none/release/registry_timelock.wasm"

echo "==> Uploading & deploying the registry's timelock"
TL_HASH="$(stellar contract upload --wasm "$TL_WASM" --network "$NETWORK" --source-account "$SOURCE" | strip_quotes)"
TL_ID="$(stellar contract deploy \
  --wasm-hash "$TL_HASH" \
  --network "$NETWORK" \
  --source-account "$SOURCE" \
  -- \
  --min_delay "$DELAY" \
  --proposers "$(json_addresses "$PROPOSERS")" \
  --executors "$(json_addresses "$EXECUTORS")" \
  --cancellers "$(json_addresses "$CANCELLERS")" | strip_quotes)"
echo "TIMELOCK=$TL_ID"

# ---- Step 2: the registry, administered by the timelock from the start ----
echo "==> Uploading & deploying TrustlineRegistry"
REG_HASH="$(stellar contract upload --wasm "$REG_WASM" --network "$NETWORK" --source-account "$SOURCE" | strip_quotes)"
REG_ID="$(stellar contract deploy \
  --wasm-hash "$REG_HASH" \
  --network "$NETWORK" \
  --source-account "$SOURCE" \
  -- \
  --admin "$TL_ID" \
  --oracles "$(json_addresses "$ORACLES")" \
  --guardians "$(json_addresses "$GUARDIANS")" | strip_quotes)"
echo "REGISTRY=$REG_ID"

[[ "$(view "$REG_ID" admin)" == "$TL_ID" ]] || { echo "ERROR: the registry's admin is not the timelock" >&2; exit 1; }
REG_VERSION="$(view "$REG_ID" version)"
# Prefer on-chain value; fall back to source if invoke output is unexpected.
if [[ ! "$REG_VERSION" =~ ^[0-9]+$ ]]; then
  REG_VERSION="$REG_VERSION_SRC"
fi
echo "REGISTRY_VERSION=$REG_VERSION"

# ---- Step 3: engine WASM, bound to this registry ----
echo "==> Patching trustline-oracle-ve VALIDATION_REGISTRY"
patch_registry_const "$REG_ID"

echo "==> Building & uploading TrustlineOracleVE"
# ${X[@]+…}: with set -u, bash 3.2 (the one macOS ships) rejects an empty array, as on mainnet
(cd "$ROOT" && stellar contract build --package trustline-oracle-ve ${VE_FEATURES[@]+"${VE_FEATURES[@]}"} >/dev/null)
VE_WASM="$ROOT/target/wasm32v1-none/release/trustline_oracle_ve.wasm"
VE_WASM_HASH="$(stellar contract upload --wasm "$VE_WASM" --network "$NETWORK" --source-account "$SOURCE" | strip_quotes)"
echo "VE_WASM_HASH=$VE_WASM_HASH"
echo "VE_VERSION=$VE_VERSION"

# ---- Step 4: record the deployment ----
echo "==> Updating deployments.json"
append_ve_upload "$VE_WASM_HASH" "$VE_VERSION" "$REG_ID" "$REG_VERSION" "$TL_ID" "$TL_HASH"

echo ""
echo "Trustline core ready; the registry is administered by its timelock."
echo "  TIMELOCK=$TL_ID (wasm $TL_HASH)"
echo "  REGISTRY=$REG_ID (v$REG_VERSION)"
echo "  VE_WASM_HASH=$VE_WASM_HASH (v$VE_VERSION)"
echo "  Patched:  $REGISTRY_RS"
echo "  Recorded: $DEPLOYMENTS_JSON"
echo ""
echo "Next steps:"
echo "1. Check: admin() of the registry is the timelock; oracles() and guardians() are as expected."
echo "2. Add the registry and the VE WASM hash to the backend's trusted lists."
echo ""
echo "Client deploy (no VE checkout needed):"
echo "  export VE_WASM_HASH=$VE_WASM_HASH"
echo "  export REGISTRY_ID=$REG_ID"
echo "  # then run the client repo deploy script"
echo ""
echo "Commit & push registry_address.rs + deployments.json when you want this release in git."
