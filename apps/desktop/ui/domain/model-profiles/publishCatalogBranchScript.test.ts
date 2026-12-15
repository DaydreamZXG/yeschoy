import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { expect, it } from "vitest";

it("publishes an isolated branch and only advances it to a newer catalog", () => {
  const dir = mkdtempSync(path.join(tmpdir(), "publish-catalog-"));
  const cwd = path.join(dir, "checkout");
  const remote = path.join(dir, "origin.git");
  const env = { ...process.env, GITHUB_OUTPUT: path.join(dir, "output") };
  const git = (...args: string[]) =>
    execFileSync("git", args, { cwd, encoding: "utf8", stdio: "pipe" }).trim();
  const ref = "refs/heads/model-catalog";
  const published = (...args: string[]) => git("--git-dir", remote, ...args);
  const script = "scripts/ci/publish-model-catalog-branch.sh";
  const publish = () =>
    spawnSync("bash", [script], { cwd, env, encoding: "utf8" });
  const catalog = "contracts/model-catalog.json";
  const revision = (verifiedAt: string, displayName: string) => {
    writeFileSync(
      path.join(cwd, catalog),
      JSON.stringify({
        schemaVersion: 1,
        verifiedAt,
        models: [{ id: "fixture", displayName }],
      }),
    );
    git("add", catalog);
    git(
      "-c",
      "user.name=Test",
      "-c",
      "user.email=test@example.com",
      "commit",
      "-m",
      "fixture",
    );
  };

  try {
    mkdirSync(cwd);
    git("init", "-b", "main");
    git("init", "--bare", remote);
    git("remote", "add", "origin", remote);
    for (const file of [script, "scripts/ops/publish-model-catalog.mjs"]) {
      mkdirSync(path.dirname(path.join(cwd, file)), { recursive: true });
      copyFileSync(
        path.resolve(__dirname, "../../../../..", file),
        path.join(cwd, file),
      );
    }
    mkdirSync(path.dirname(path.join(cwd, catalog)), { recursive: true });
    git("add", script, "scripts/ops/publish-model-catalog.mjs");
    revision("2099-31-12", "Invalid month");
    const invalidFirst = publish();
    expect(invalidFirst.status).not.toBe(0);
    expect(invalidFirst.stderr).toContain("Invalid catalog verifiedAt");
    revision("2099-01-01", "Initial");

    expect(publish().status).toBe(0);
    const first = published("rev-parse", ref);
    expect(published("ls-tree", "--name-only", ref).split("\n")).toEqual([
      "model-catalog.json",
      "model-catalog.json.sha256",
    ]);
    const body = execFileSync(
      "git",
      ["--git-dir", remote, "show", `${ref}:model-catalog.json`],
      { cwd },
    );
    const digest = createHash("sha256").update(body).digest("hex");
    expect(published("show", `${ref}:model-catalog.json.sha256`)).toBe(
      `${digest}  model-catalog.json`,
    );
    git("switch", "main");
    expect(publish().status).toBe(0);
    expect(published("rev-parse", ref)).toBe(first);

    revision("2099-02-29", "Invalid leap day");
    const invalidUpdate = publish();
    expect(invalidUpdate.status).not.toBe(0);
    expect(invalidUpdate.stderr).toContain("Invalid catalog verifiedAt");
    expect(published("rev-parse", ref)).toBe(first);

    revision("2099-01-01", "Changed without a version bump");
    const refused = publish();
    expect(refused.status).not.toBe(0);
    expect(refused.stderr).toContain("Catalog verifiedAt must increase");
    expect(published("rev-parse", ref)).toBe(first);

    revision("2099-01-02", "Newer");
    expect(publish().status).toBe(0);
    expect(published("rev-parse", `${ref}^`)).toBe(first);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
