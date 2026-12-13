#!/usr/bin/env bash
# T5 scripted acceptance: station connect activation wiring (no TLS mock required).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

echo "== Rust: station_connect + account line mapping =="
cargo test --manifest-path "$ROOT/Cargo.toml" --workspace station_connect
cargo test --manifest-path "$ROOT/Cargo.toml" --workspace station_connect_line_id_maps

echo "== Frontend: station connect event decoder =="
cd "$ROOT"
pnpm test:unit -- apps/desktop/ui/domain/account/stationConnect.test.ts

echo "T5 acceptance checks passed."
