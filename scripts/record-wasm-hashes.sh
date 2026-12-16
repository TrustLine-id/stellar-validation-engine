#!/usr/bin/env bash
# Rebuild contracts and rewrite wasm-hashes.txt with the resulting sha256 digests.
set -euo pipefail

# sha256 of a file: sha256sum (Linux), or shasum, which is the one macOS ships
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | awk '{print $1}'
}

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [[ -f .cargo/config.toml ]]; then
  echo "ERROR: .cargo/config.toml is present; remove it for a reproducible crates.io build." >&2
  exit 1
fi

# shellcheck disable=SC1091
source "$ROOT/versions.env"

echo "Rust (want $RUST_VERSION): $(rustc --version)"
echo "Stellar CLI (want $STELLAR_CLI_VERSION): $(stellar --version | head -n1)"

stellar contract build

# The testnet engine (cargo feature `testnet`), built in its own target dir so that it does not
# overwrite the default (mainnet) build, then copied next to the other release WASM.
TESTNET_TARGET="$ROOT/target/testnet"
(cd "$ROOT" && CARGO_TARGET_DIR="$TESTNET_TARGET" stellar contract build --package trustline-oracle-ve --features testnet >/dev/null)
cp "$TESTNET_TARGET/wasm32v1-none/release/trustline_oracle_ve.wasm" "$ROOT/target/wasm32v1-none/release/trustline_oracle_ve.testnet.wasm"

OUT="$ROOT/wasm-hashes.txt"
{
  cat <<'HEADER'
# Expected sha256 of optimized WASM from `stellar contract build`
# with the pinned Rust + Stellar CLI in versions.env / rust-toolchain.toml,
# Cargo.lock, and no local .cargo/config.toml override.
#
# trustline_oracle_ve.wasm is the engine clients deploy on mainnet, and
# trustline_oracle_ve.testnet.wasm (cargo feature `testnet`) the one they deploy on testnet:
# each embeds its network's VALIDATION_REGISTRY from registry_address.rs (deployments.json).
#
# Regenerate after an intentional contract change:
#   ./scripts/record-wasm-hashes.sh
#
# Verify:
#   ./scripts/check-wasm-hashes.sh

HEADER
  for name in registry_timelock.wasm sanctions_list.wasm trustline_oracle_ve.wasm trustline_oracle_ve.testnet.wasm trustline_registry.wasm validation_engine.wasm; do
    path="$ROOT/target/wasm32v1-none/release/$name"
    hash="$(sha256_of "$path")"
    echo "$name $hash"
  done
} > "$OUT"

echo "Wrote $OUT"
cat "$OUT"
