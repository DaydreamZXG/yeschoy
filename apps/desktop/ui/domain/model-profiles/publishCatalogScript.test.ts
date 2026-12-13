import { describe, expect, it } from "vitest";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const script = path.resolve(
  __dirname,
  "../../../../../scripts/ops/publish-model-catalog.mjs",
);
const catalogSource = path.resolve(
  __dirname,
  "../../../../../contracts/model-catalog.json",
);
const PUBKEY = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";

// A stand-in for the minisign binary. It cannot prove the signature format
// (the Rust side checks genuine minisign output), only how the script drives
// minisign and what it does with the result. Its "signature" is a digest of
// the file it was asked to sign, so it verifies only against the same bytes.
const STUB = String.raw`#!/usr/bin/env node
const fs = require("node:fs");
const crypto = require("node:crypto");
const args = process.argv.slice(2);
const value = (name) => args[args.indexOf(name) + 1];
fs.appendFileSync(process.env.STUB_LOG, JSON.stringify(args) + "\n");
const bound = (file) =>
  "stub-signature-of-" +
  crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
if (args[0] === "-S") {
  if (process.env.STUB_SIGN_FAILS) process.exit(1);
  fs.writeFileSync(value("-x"), bound(value("-m")));
} else if (args[0] === "-V") {
  const ok = fs.readFileSync(value("-x"), "utf8") === bound(value("-m"));
  process.exit(ok && !process.env.STUB_VERIFY_FAILS ? 0 : 1);
}
`;

function workspace() {
  const dir = mkdtempSync(path.join(tmpdir(), "publish-catalog-"));
  const stub = path.join(dir, "minisign-stub.js");
  writeFileSync(stub, STUB);
  chmodSync(stub, 0o755);
  const out = path.join(dir, "out");
  mkdirSync(out);
  return { stub, out, log: path.join(dir, "stub.log") };
}

type Workspace = ReturnType<typeof workspace>;

const signingFlags = (ws: Workspace) => [
  "--sign-key",
  "/keys/model-catalog.key",
  "--pubkey",
  PUBKEY,
  "--minisign",
  ws.stub,
];

function publish(
  ws: Workspace,
  flags: string[],
  env: Record<string, string> = {},
) {
  const result = spawnSync(
    process.execPath,
    [script, "--to", ws.out, ...flags],
    {
      encoding: "utf8",
      env: { ...process.env, STUB_LOG: ws.log, ...env },
    },
  );
  const calls: string[][] = existsSync(ws.log)
    ? readFileSync(ws.log, "utf8")
        .trim()
        .split("\n")
        .map((l) => JSON.parse(l))
    : [];
  return { result, calls, files: readdirSync(ws.out).sort() };
}

describe("publish-model-catalog", () => {
  it("publishes the catalog and its sha256, and clears a stale signature", () => {
    const ws = workspace();
    writeFileSync(path.join(ws.out, "model-catalog.json.minisig"), "stale");
    const { result, files } = publish(ws, []);
    expect(result.status).toBe(0);
    expect(files).toEqual(["model-catalog.json", "model-catalog.json.sha256"]);
    expect(readFileSync(path.join(ws.out, "model-catalog.json"), "utf8")).toBe(
      readFileSync(catalogSource, "utf8"),
    );
    expect(result.stderr).toContain("published without a signature");
  });

  it("signs the exact bytes it publishes, and checks the signature first", () => {
    const ws = workspace();
    const { result, files, calls } = publish(ws, signingFlags(ws));
    expect(result.status).toBe(0);
    expect(files).toEqual([
      "model-catalog.json",
      "model-catalog.json.minisig",
      "model-catalog.json.sha256",
    ]);
    const [sign, verify] = calls;
    expect(sign.slice(0, 3)).toEqual(["-S", "-s", "/keys/model-catalog.key"]);
    expect(verify).toEqual(expect.arrayContaining(["-V", "-P", PUBKEY]));
    // Holds only if the published body is the body that was signed.
    const body = readFileSync(path.join(ws.out, "model-catalog.json"));
    expect(
      readFileSync(path.join(ws.out, "model-catalog.json.minisig"), "utf8"),
    ).toBe(
      "stub-signature-of-" + createHash("sha256").update(body).digest("hex"),
    );
  });

  it("publishes nothing, and leaves the old files alone, when the signature does not verify", () => {
    const ws = workspace();
    writeFileSync(path.join(ws.out, "model-catalog.json"), "old");
    const { result, files } = publish(ws, signingFlags(ws), {
      STUB_VERIFY_FAILS: "1",
    });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("does not verify with --pubkey");
    expect(files).toEqual(["model-catalog.json"]);
    expect(readFileSync(path.join(ws.out, "model-catalog.json"), "utf8")).toBe(
      "old",
    );
  });

  it("publishes nothing when minisign fails to sign", () => {
    const ws = workspace();
    const { result, files } = publish(ws, signingFlags(ws), {
      STUB_SIGN_FAILS: "1",
    });
    expect(result.status).not.toBe(0);
    expect(files).toEqual([]);
  });

  it("refuses --sign-key without --pubkey, and the reverse", () => {
    for (const flags of [
      ["--sign-key", "/keys/k"],
      ["--pubkey", PUBKEY],
    ]) {
      const ws = workspace();
      const { result, files, calls } = publish(ws, flags);
      expect(result.status).toBe(1);
      expect(result.stderr).toContain("usage:");
      expect(files).toEqual([]);
      expect(calls).toEqual([]);
    }
  });

  it("a dry run neither signs nor writes", () => {
    const ws = workspace();
    const { result, files, calls } = publish(ws, [
      "--dry-run",
      ...signingFlags(ws),
    ]);
    expect(result.status).toBe(0);
    expect(result.stdout).toContain("model-catalog.json.minisig");
    expect(files).toEqual([]);
    expect(calls).toEqual([]);
  });
});
