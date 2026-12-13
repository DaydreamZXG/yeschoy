#!/usr/bin/env bash
set -euo pipefail

ref=refs/heads/model-catalog
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
node scripts/ops/publish-model-catalog.mjs --to "$staging"

catalog=model-catalog.json
checksum="$catalog.sha256"
if git ls-remote --exit-code origin "$ref" > /dev/null; then
  git fetch --no-tags origin "$ref"
  git show "FETCH_HEAD:$catalog" > "$staging/previous.json"
  git show "FETCH_HEAD:$checksum" > "$staging/previous.sha256"
  if cmp -s "$staging/$catalog" "$staging/previous.json" &&
     cmp -s "$staging/$checksum" "$staging/previous.sha256"; then
    echo "Catalog already published; reusing the GitHub commit."
    echo "commit=$(git rev-parse FETCH_HEAD)" >> "${GITHUB_OUTPUT:?}"
    exit 0
  fi
  node --input-type=module -e '
    import { readFileSync } from "node:fs";
    const [next, previous] = process.argv.slice(1).map(
      (file) => JSON.parse(readFileSync(file, "utf8")).verifiedAt,
    );
    if (!/^\d{4}-\d{2}-\d{2}$/.test(previous ?? "") || next <= previous) {
      throw new Error("Catalog verifiedAt must increase (published: " + previous + ", proposed: " + next + ")");
    }
  ' "$staging/$catalog" "$staging/previous.json"
  git switch --detach FETCH_HEAD
else
  status=$?
  if [[ "$status" -ne 2 ]]; then
    exit "$status"
  fi
  git switch --orphan model-catalog
fi

cp "$staging/$catalog" "$staging/$checksum" .
git add -- "$catalog" "$checksum"
git -c user.name='github-actions[bot]' \
    -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
    commit -m 'chore(models): publish model catalog'
git push origin "HEAD:$ref"
echo "commit=$(git rev-parse HEAD)" >> "${GITHUB_OUTPUT:?}"
