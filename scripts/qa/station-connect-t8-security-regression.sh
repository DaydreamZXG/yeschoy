#!/usr/bin/env bash
# T8 security & regression: connect code replay/expiry/origin/http downgrade + attribution/updater invariants.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

fail() {
  echo "T8 regression FAILED: $*" >&2
  exit 1
}

echo "== Rust: station connect security tests =="
cargo test station_connect_exchange --manifest-path "$ROOT/apps/desktop/src-tauri/Cargo.toml"
cargo test station_connect --manifest-path "$ROOT/apps/desktop/src-tauri/Cargo.toml"
cargo test variants_use_disjoint_fixed_feeds_and_keys --manifest-path "$ROOT/apps/desktop/src-tauri/Cargo.toml"
cargo test origins_redirects_and_authorization_inputs_are_closed --manifest-path "$ROOT/apps/desktop/src-tauri/Cargo.toml"

echo "== Frontend: connect.js contract tests =="
pnpm exec vitest run connect/yeschoy-connect.test.ts

echo "== Invariants: upstream attribution (LICENSE + README one-liner + THIRD_PARTY_NOTICES -> VENDOR.md) =="
grep -q "Jason Young" "$ROOT/LICENSE" || fail "LICENSE missing Jason Young / CC Switch copyright line"
grep -q "CC Switch" "$ROOT/README.md" || fail "README missing lightweight CC Switch attribution"
# README keeps a one-line thanks; the file-level detail lives one hop away.
grep -q "THIRD_PARTY_NOTICES.md" "$ROOT/README.md" || fail "README must link THIRD_PARTY_NOTICES.md"
test -f "$ROOT/THIRD_PARTY_NOTICES.md" || fail "THIRD_PARTY_NOTICES.md missing"
grep -q "crates/yeschoy-bridges/src/proxy/VENDOR.md" "$ROOT/THIRD_PARTY_NOTICES.md" || fail "THIRD_PARTY_NOTICES.md must point to VENDOR.md"
test -f "$ROOT/crates/yeschoy-bridges/src/proxy/VENDOR.md" || fail "VENDOR.md missing"
grep -qi "cc-switch" "$ROOT/crates/yeschoy-bridges/src/proxy/VENDOR.md" || fail "VENDOR.md missing upstream reference"

echo "== Invariants: official updater channels (ergou) unchanged =="
grep -q '"endpoint": "https://ergou.qzz.io/updates/official/stable.json"' \
  "$ROOT/apps/desktop/src-tauri/update-channels.json" || fail "official ergou endpoint missing"
grep -q '"endpoint": "https://ergou.qzz.io/updates/partner/stable.json"' \
  "$ROOT/apps/desktop/src-tauri/update-channels.json" || fail "partner ergou endpoint missing"

echo "== Invariants: third-party connect assets must not use ergou =="
if grep -q "ergou" "$ROOT/web/site/connect.js"; then
  fail "web/site/connect.js must not reference ergou update CDN"
fi
if grep -q "ergou.qzz.io" "$ROOT/docs/station-connect-embed.md" && \
  ! grep -qF -e "Do not" -e "never" -e "禁止" "$ROOT/docs/station-connect-embed.md"; then
  fail "embed doc mentions ergou without prohibition context"
fi

echo "T8 security regression checks passed."
