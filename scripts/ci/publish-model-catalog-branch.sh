#!/usr/bin/env bash
set -euo pipefail

ref=refs/heads/model-catalog
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
node scripts/ops/publish-model-catalog.mjs --to "$staging"

catalog=model-catalog.json
checksum="$catalog.sha256"
catalogs=("$staging/$catalog")
identical=false
if git ls-remote --exit-code origin "$ref" > /dev/null; then
  git fetch --no-tags origin "$ref"
  git show "FETCH_HEAD:$catalog" > "$staging/previous.json"
  git show "FETCH_HEAD:$checksum" > "$staging/previous.sha256"
  catalogs+=("$staging/previous.json")
  if cmp -s "$staging/$catalog" "$staging/previous.json" &&
     cmp -s "$staging/$checksum" "$staging/previous.sha256"; then
    identical=true
  fi
else
  status=$?
  if [[ "$status" -ne 2 ]]; then
    exit "$status"
  fi
fi

node --input-type=module -e '
  import { readFileSync } from "node:fs";
  const [identical, ...files] = process.argv.slice(1);
  const [next, previous] = files.map((file) => {
    const date = JSON.parse(readFileSync(file, "utf8")).verifiedAt;
    const timestamp = Date.parse(date);
    if (typeof date !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(date) ||
        !Number.isFinite(timestamp) || new Date(timestamp).toISOString().slice(0, 10) !== date) {
      throw new Error("Invalid catalog verifiedAt in " + file + ": " + date);
    }
    return date;
  });
  if (previous && next <= previous && identical !== "true") {
    throw new Error("Catalog verifiedAt must increase (published: " + previous + ", proposed: " + next + ")");
  }
' "$identical" "${catalogs[@]}"

if [[ "$identical" == true ]]; then
  echo "Catalog already published; reusing the GitHub commit."
  echo "commit=$(git rev-parse FETCH_HEAD)" >> "${GITHUB_OUTPUT:?}"
  exit 0
fi

if [[ -f "$staging/previous.json" ]]; then
  git switch --detach FETCH_HEAD
else
  git switch --orphan model-catalog
fi

cp "$staging/$catalog" "$staging/$checksum" .
git add -- "$catalog" "$checksum"
git -c user.name='github-actions[bot]' \
    -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
    commit -m 'chore(models): publish model catalog'
git push origin "HEAD:$ref"
echo "commit=$(git rev-parse HEAD)" >> "${GITHUB_OUTPUT:?}"
