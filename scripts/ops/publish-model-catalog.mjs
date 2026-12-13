#!/usr/bin/env node
/**
 * Publish the reviewed model catalog to the download origin.
 *
 * The desktop app fetches this at startup and applies it only when the
 * sha256 matches, the schema validates, and `verifiedAt` is strictly newer
 * than the copy compiled into the running build. So publishing the same
 * content the app already ships is a no-op by design, and bumping
 * `verifiedAt` in apps/desktop/ui/model-profiles/catalog.json is what makes a new
 * revision take effect without shipping a release.
 *
 * The sha256 file sits on the same host as the catalog, so it only catches
 * truncation. Builds that embed YESCHOY_MODEL_CATALOG_PUBKEY additionally
 * require `model-catalog.json.minisig`, a minisign signature made with a
 * private key that stays off the download host. Pass --sign-key and --pubkey
 * to produce it; without them the catalog is published unsigned and such
 * builds will refuse it (and keep their bundled catalog).
 *
 * This writes up to three files and nothing else. It never touches the relay,
 * the update channels, or any published installer.
 *
 *   node scripts/ops/publish-model-catalog.mjs --to /srv/yeschoy-download/public/apps
 *   node scripts/ops/publish-model-catalog.mjs --to <dir> --dry-run
 *   node scripts/ops/publish-model-catalog.mjs --to <dir> \
 *        --sign-key ~/.minisign/model-catalog.key --pubkey RWQ...
 *
 * --pubkey is the base64 line of the .pub file, the same value the build
 * embeds. The signature is checked against it before anything is published,
 * so a wrong key file cannot ship a signature the clients would reject.
 * --minisign <path> overrides the minisign binary (default: minisign on PATH).
 */
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import {
  readFileSync,
  writeFileSync,
  renameSync,
  mkdtempSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const source = path.resolve(here, "../../apps/desktop/ui/model-profiles/catalog.json");

const argv = process.argv.slice(2);
const flag = (name) => {
  const at = argv.indexOf(name);
  return at >= 0 ? argv[at + 1] : undefined;
};
const target = flag("--to");
const dryRun = argv.includes("--dry-run");
const signKey = flag("--sign-key");
const pubkey = flag("--pubkey");
const minisign = flag("--minisign") ?? "minisign";
const usage =
  "usage: publish-model-catalog.mjs --to <directory> [--dry-run] [--sign-key <minisign secret key> --pubkey <base64 public key>] [--minisign <binary>]";
const signing = argv.includes("--sign-key") || argv.includes("--pubkey");
if (!target || (signing && !(signKey && pubkey))) {
  console.error(usage);
  process.exit(1);
}

const text = readFileSync(source, "utf8");

// Fail loudly here rather than serving something the app will silently
// reject: a bad publish is invisible from the client side.
const parsed = JSON.parse(text);
if (parsed.schemaVersion !== 1) throw new Error("unexpected schemaVersion");
if (!/^\d{4}-\d{2}-\d{2}$/.test(parsed.verifiedAt))
  throw new Error("bad verifiedAt");
if (!Array.isArray(parsed.models) || !parsed.models.length)
  throw new Error("no models");
const ids = new Set(parsed.models.map((m) => m.id));
if (ids.size !== parsed.models.length) throw new Error("duplicate model id");

const digest = createHash("sha256").update(text, "utf8").digest("hex");
const catalogPath = path.join(target, "model-catalog.json");
const digestPath = `${catalogPath}.sha256`;
const signaturePath = `${catalogPath}.minisig`;

console.log(
  `catalog     ${parsed.models.length} models, verifiedAt ${parsed.verifiedAt}`,
);
console.log(`sha256      ${digest}`);
console.log(`-> ${catalogPath}`);
console.log(`-> ${digestPath}`);
console.log(signing ? `-> ${signaturePath}` : "signature   none (not signed)");
if (dryRun) {
  console.log("dry run, nothing written");
  process.exit(0);
}
if (!signing) {
  console.error(
    "warning: published without a signature; builds that embed YESCHOY_MODEL_CATALOG_PUBKEY will refuse this catalog",
  );
}

// Write through a temp file and rename, so a reader never sees a half file
// and the digest never disagrees with the body that is being served.
const staging = mkdtempSync(path.join(tmpdir(), "model-catalog-"));
try {
  const stagedCatalog = path.join(staging, "model-catalog.json");
  const stagedDigest = path.join(staging, "model-catalog.json.sha256");
  const stagedSignature = path.join(staging, "model-catalog.json.minisig");
  writeFileSync(stagedCatalog, text, { mode: 0o644 });
  writeFileSync(stagedDigest, `${digest}  model-catalog.json\n`, {
    mode: 0o644,
  });
  if (signing) {
    // stdio is inherited so minisign can ask for the key's password on the
    // terminal. The signature covers the staged file, which is byte for byte
    // what gets renamed into place below.
    const signed = spawnSync(
      minisign,
      [
        "-S",
        "-s",
        signKey,
        "-m",
        stagedCatalog,
        "-x",
        stagedSignature,
        "-t",
        `model-catalog verifiedAt:${parsed.verifiedAt}`,
      ],
      { stdio: "inherit" },
    );
    if (signed.status !== 0) throw new Error("minisign failed to sign");
    const checked = spawnSync(
      minisign,
      ["-V", "-m", stagedCatalog, "-x", stagedSignature, "-P", pubkey],
      { stdio: "pipe" },
    );
    if (checked.status !== 0)
      throw new Error(
        "the signature does not verify with --pubkey; nothing was published",
      );
  }
  // Any order leaves a short window in which a client sees a new file beside
  // an old one. That fails its check and the client keeps its bundled
  // catalog until the next refresh, so the window costs nothing.
  renameSync(stagedCatalog, catalogPath);
  renameSync(stagedDigest, digestPath);
  if (signing) renameSync(stagedSignature, signaturePath);
  // A signature left from an earlier signed publish would sit beside a body
  // it no longer matches.
  else rmSync(signaturePath, { force: true });
} finally {
  rmSync(staging, { recursive: true, force: true });
}
console.log("published");
