#!/usr/bin/env bash
# Deploy Trustline core on a Stellar network, and hand the registry over to its timelock:
#   1) TrustlineRegistry, administered by the deployer for now (also its first guardian)
#   2) Backend oracle and guardians on the registry
#   3) Patch VALIDATION_REGISTRY, build & upload the TrustlineOracleVE WASM (no deploy)
#   4) The registry's timelock (registry-timelock: OpenZeppelin's timelock controller), administering itself
#   5) Start the registry's admin transfer to the timelock
#   6) Schedule, through the timelock, the acceptance of the transfer
#   7) Append an entry to deployments.json (committed reference for clients)
#
# In the registry's timelock, a multisig proposes, cancellers can veto, anyone executes. The hand-over ends
# after the admin transfer delay (3 days): anyone then executes the scheduled operation with the command
# printed at the end. Client Validation Engines are not deployed here: clients deploy their own with
# VE_WASM_HASH.
#
# Env:
#   STELLAR_ACCOUNT      CLI identity (funded): deployer and registry admin until the hand-over (required)
#   STELLAR_NETWORK      default: testnet
#   BACKEND_ORACLE       G… address allowed to add_tx (optional; script default)
#   GUARDIANS            Comma-separated accounts that remove an oracle at once (registry guardians).
#                        Default: none besides the deployer.
#   TIMELOCK_PROPOSERS   Comma-separated proposers, a multisig account in production. Default: the deployer.
#   TIMELOCK_CANCELLERS  Comma-separated accounts that can only cancel (veto), e.g. a second multisig.
#                        Default: none (proposers can cancel too).
#   TIMELOCK_EXECUTORS   Comma-separated executors. Default: none, so anyone can execute a ready operation.
#   TIMELOCK_DELAY       Delay of every operation, in ledgers (default: 34560, about 2 days at 5 s a ledger)
#
# Writes (commit & push):
#   contracts/trustline-oracle-ve/src/registry_address.rs  (patched VALIDATION_REGISTRY)
#   deployments.json                                       (append ve_uploads entry)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
NETWORK="${STELLAR_NETWORK:-testnet}"
SOURCE="${STELLAR_ACCOUNT:?Set STELLAR_ACCOUNT to a funded stellar CLI identity}"

REGISTRY_RS="$ROOT/contracts/trustline-oracle-ve/src/registry_address.rs"
DEPLOYMENTS_JSON="$ROOT/deployments.json"

# Backend publisher (add_tx signer).
BACKEND_ORACLE="${BACKEND_ORACLE:-GADELLMHQRWZIYL5YJ264LDTAV3C3I2AQI6TV46WTLUYM3BFG36PDS2Q}"

# Timelock delay, in ledgers (about 5 s each).
LEDGER_SECS=5
DELAY="${TIMELOCK_DELAY:-34560}"

# Trustline backend chain ids: 1=mainnet, 2=testnet, 3=futurenet
case "$NETWORK" in
  mainnet) CHAIN_ID=1 ;;
  testnet) CHAIN_ID=2 ;;
  futurenet) CHAIN_ID=3 ;;
  *)
    echo "ERROR: unsupported STELLAR_NETWORK='$NETWORK' (expected mainnet|testnet|futurenet)" >&2
    exit 1
    ;;
esac

ADDR="$(stellar keys address "$SOURCE")"
GUARDIANS="${GUARDIANS:-}"
PROPOSERS="${TIMELOCK_PROPOSERS:-$ADDR}"
CANCELLERS="${TIMELOCK_CANCELLERS:-}"
EXECUTORS="${TIMELOCK_EXECUTORS:-}"

echo "Deployer / registry admin until the hand-over: $ADDR"
echo "Backend oracle (add_oracle): $BACKEND_ORACLE"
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

patch_registry_const() {
  local id="$1"
  cat > "$REGISTRY_RS" <<EOF
//! Patched by \`scripts/deploy-testnet.sh\` after TrustlineRegistry deploy.
//! Commit this file with the live registry strkey (C…) used by uploaded VE WASMs.

pub const VALIDATION_REGISTRY: &str = "$id";
EOF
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
    # Registry admin once the hand-over is executed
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
for a in "$BACKEND_ORACLE" $(each "$GUARDIANS") $(each "$PROPOSERS") $(each "$CANCELLERS") $(each "$EXECUTORS"); do
  [[ "$a" =~ ^[GC][A-Z2-7]{55}$ ]] || { echo "ERROR: not a Stellar address: '$a'" >&2; exit 1; }
done
[[ -n "$(each "$PROPOSERS")" ]] || { echo "ERROR: no proposer" >&2; exit 1; }
[[ "$DELAY" =~ ^[0-9]+$ ]] || { echo "ERROR: TIMELOCK_DELAY must be a number of ledgers" >&2; exit 1; }

# ---- Step 1: registry, administered by the deployer (also its first guardian) ----
echo "==> Building TrustlineRegistry and the registry's timelock"
(cd "$ROOT" && stellar contract build --package trustline-registry >/dev/null)
(cd "$ROOT" && stellar contract build --package registry-timelock >/dev/null)

REG_WASM="$ROOT/target/wasm32v1-none/release/trustline_registry.wasm"
TL_WASM="$ROOT/target/wasm32v1-none/release/registry_timelock.wasm"

echo "==> Uploading & deploying TrustlineRegistry"
REG_HASH="$(stellar contract upload --wasm "$REG_WASM" --network "$NETWORK" --source-account "$SOURCE" | strip_quotes)"
REG_ID="$(stellar contract deploy \
  --wasm-hash "$REG_HASH" \
  --network "$NETWORK" \
  --source-account "$SOURCE" \
  -- \
  --admin "$ADDR" | strip_quotes)"
echo "REGISTRY=$REG_ID"

# ---- Step 2: backend oracle, done now: through the timelock it would wait its delay ----
echo "==> Authorizing backend oracle"
invoke "$REG_ID" add_oracle --oracle "$BACKEND_ORACLE"

# Guardians remove an oracle at once, without the timelock (emergency only).
for g in $(each "$GUARDIANS"); do
  echo "==> Registry guardian: $g"
  invoke "$REG_ID" grant_guardian --account "$g"
done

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
(cd "$ROOT" && stellar contract build --package trustline-oracle-ve >/dev/null)
VE_WASM="$ROOT/target/wasm32v1-none/release/trustline_oracle_ve.wasm"
VE_WASM_HASH="$(stellar contract upload --wasm "$VE_WASM" --network "$NETWORK" --source-account "$SOURCE" | strip_quotes)"
echo "VE_WASM_HASH=$VE_WASM_HASH"
echo "VE_VERSION=$VE_VERSION"

# ---- Step 4: the registry's timelock ----
# Proposers also become cancellers. No external admin (--admin omitted): the timelock administers itself,
# so its own roles and delay also go through its delay.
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

# ---- Step 5: start handing the registry over to the timelock ----
# The deployer stays admin during the transfer delay and can still cancel (cancel_admin_transfer).
echo "==> Starting the registry's admin transfer to the timelock"
invoke "$REG_ID" begin_admin_transfer --new_admin "$TL_ID"

# ---- Step 6: schedule the timelock's acceptance ----
# The delay, in ledgers, covers the admin transfer delay (in seconds) plus a margin; if ledgers close faster
# than LEDGER_SECS, execution may have to wait for the transfer to be ready (AdminTransferNotReady): retry
# later. In production the proposer is a multisig: the script then prints the call for it.
TRANSFER_SECS="$(view "$REG_ID" admin_transfer_delay)"
ACCEPT_DELAY=$(( (TRANSFER_SECS + LEDGER_SECS - 1) / LEDGER_SECS + 120 ))
[[ "$DELAY" -gt "$ACCEPT_DELAY" ]] && ACCEPT_DELAY="$DELAY"
ZERO="0000000000000000000000000000000000000000000000000000000000000000"
SALT="$(printf '%s' "trustline.new-chain.accept-admin" | sha256sum | cut -d' ' -f1)"
ACCEPT_ARGS=(--target "$REG_ID" --function accept_admin_transfer --args '[]' --predecessor "$ZERO" --salt "$SALT")
ACCEPT_SHOWN="--target $REG_ID --function accept_admin_transfer --args '[]' --predecessor $ZERO --salt $SALT"

SCHEDULED=no
if grep -qx "$ADDR" <<<"$(each "$PROPOSERS")"; then
  echo "==> Scheduling the acceptance on the timelock (delay $ACCEPT_DELAY ledgers)"
  OP="$(invoke "$TL_ID" schedule "${ACCEPT_ARGS[@]}" --delay "$ACCEPT_DELAY" --proposer "$ADDR" | strip_quotes)"
  SCHEDULED=yes
fi

# ---- Step 7: record the deployment ----
echo "==> Updating deployments.json"
append_ve_upload "$VE_WASM_HASH" "$VE_VERSION" "$REG_ID" "$REG_VERSION" "$TL_ID" "$TL_HASH"

TL_CMD="stellar contract invoke --id $TL_ID --network $NETWORK --source-account <account> --"
echo ""
echo "Trustline core ready; the registry is being handed over to its timelock."
echo "  REGISTRY=$REG_ID (v$REG_VERSION)"
echo "  VE_WASM_HASH=$VE_WASM_HASH (v$VE_VERSION)"
echo "  TIMELOCK=$TL_ID (wasm $TL_HASH)"
echo "  Patched:  $REGISTRY_RS"
echo "  Recorded: $DEPLOYMENTS_JSON"
echo ""
echo "Next steps:"
if [[ "$SCHEDULED" == yes ]]; then
  echo "1. Accepting the transfer is scheduled. Ready ledger:"
  echo "   $TL_CMD get_operation_ledger --operation_id $OP"
else
  echo "1. The deployer is not a proposer: the proposer (multisig) schedules the acceptance:"
  echo "   $TL_CMD schedule $ACCEPT_SHOWN --delay $ACCEPT_DELAY --proposer <proposer>"
fi
echo "   Then, once ready (anyone, if there are no executors; otherwise add --executor <executor>):"
echo "   $TL_CMD execute $ACCEPT_SHOWN"
echo "2. Check: admin() of the registry is the timelock."
echo "3. Then, through the timelock, revoke the deployer's guardian right: revoke_guardian on the registry."
echo "4. Add the registry and the VE WASM hash to the backend's trusted lists."
echo ""
echo "Client deploy (no VE checkout needed):"
echo "  export VE_WASM_HASH=$VE_WASM_HASH"
echo "  export REGISTRY_ID=$REG_ID"
echo "  # then run the client repo deploy script"
echo ""
echo "Commit & push registry_address.rs + deployments.json when you want this release in git."
