#!/usr/bin/env bash
# Compare built WASM sha256 digests against the committed wasm-hashes.txt.
#
# Clients instantiate TrustlineOracleVE by WASM hash, so the hash published in
# deployments.json must be reproducible from this repository at a given commit.
set -euo pipefail

# sha256 of a file: sha256sum (Linux), or shasum, which is the one macOS ships
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | awk '{print $1}'
}

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
EXPECTED="$ROOT/wasm-hashes.txt"
DIR="$ROOT/target/wasm32v1-none/release"
failed=0

if [[ ! -f "$EXPECTED" ]]; then
  echo "ERROR: missing $EXPECTED" >&2
  exit 1
fi

# The testnet engine (cargo feature `testnet`), built in its own target dir so that it does not
# overwrite the default (mainnet) build, then copied next to the other release WASM.
TESTNET_TARGET="$ROOT/target/testnet"
(cd "$ROOT" && CARGO_TARGET_DIR="$TESTNET_TARGET" stellar contract build --package trustline-oracle-ve --features testnet >/dev/null)
cp "$TESTNET_TARGET/wasm32v1-none/release/trustline_oracle_ve.wasm" "$ROOT/target/wasm32v1-none/release/trustline_oracle_ve.testnet.wasm"

while read -r name want; do
  [[ -z "${name:-}" || "$name" == \#* ]] && continue
  path="$DIR/$name"
  if [[ ! -f "$path" ]]; then
    echo "MISSING $name (expected at $path)"
    failed=1
    continue
  fi
  got="$(sha256_of "$path")"
  if [[ "$got" == "$want" ]]; then
    echo "OK $name"
  else
    echo "MISMATCH $name"
    echo "  expected $want"
    echo "  got      $got"
    failed=1
  fi
done < <(grep -vE '^\s*(#|$)' "$EXPECTED")

if [[ "$failed" -ne 0 ]]; then
  echo >&2
  echo "WASM hashes do not match wasm-hashes.txt." >&2
  echo "If the change is intentional, rebuild without .cargo/config.toml and run:" >&2
  echo "  ./scripts/record-wasm-hashes.sh" >&2
  exit 1
fi

echo "All WASM hashes match wasm-hashes.txt."
