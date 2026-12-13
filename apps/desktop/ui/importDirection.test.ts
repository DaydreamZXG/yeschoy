import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * 前端分层之间的依赖方向（docs/architecture/12-open-source-restructure.md §12.6），
 * 靠扫描守着（做法同 platform/ipc/boundary.test.ts）：
 *
 * - 层级：`app → features → domain → platform`；`shared` 谁都能用但只依赖 `platform`。
 * - `features/<f>` 之间不许互相 import，要共用就上移到 `shared` 或 `domain`。
 * - `domain/account/` 不 import `domain/configuration/`（反过来可以）。
 */
const SRC = resolve(process.cwd(), "apps/desktop/ui");

type Layer = "app" | "features" | "domain" | "shared" | "platform";

const ALLOWED: Record<Layer, ReadonlySet<string>> = {
  app: new Set([
    "app",
    "features",
    "domain",
    "shared",
    "platform",
    "styles",
    "assets",
  ]),
  features: new Set(["features", "domain", "shared", "platform", "assets"]),
  domain: new Set(["domain", "platform", "assets"]),
  shared: new Set(["shared", "platform", "assets"]),
  platform: new Set(["platform", "assets"]),
};

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((entry) => {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) return sources(full);
    return /\.tsx?$/.test(full) && !full.includes(".test.") ? [full] : [];
  });
}

function strip(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(?<!:)\/\/[^\n]*/g, "");
}

/** 一个文件 import 的相对路径，解析到相对 `apps/desktop/ui` 的路径段（跳出 ui 根的如 `contracts/` 忽略）。 */
function importedSegments(file: string, code: string): string[][] {
  const specifiers = [
    ...code.matchAll(/(?:from|import)\s*\(?\s*["'](\.[^"']*)["']/g),
  ].map((match) => match[1]);
  return specifiers
    .map((specifier) =>
      relative(SRC, resolve(dirname(file), specifier))
        .split("\\")
        .join("/"),
    )
    .filter((target) => !target.startsWith(".."))
    .map((target) => target.split("/"));
}

function rel(file: string): string {
  return relative(SRC, file).split("\\").join("/");
}

describe("前端目录之间的依赖方向", () => {
  for (const layer of Object.keys(ALLOWED) as Layer[]) {
    it(`${layer}/ 只依赖允许的下层目录`, () => {
      const violations: string[] = [];
      for (const file of sources(join(SRC, layer))) {
        const targets = importedSegments(
          file,
          strip(readFileSync(file, "utf8")),
        );
        for (const [top] of targets) {
          if (!ALLOWED[layer].has(top)) {
            violations.push(`${rel(file)} -> ${top}`);
          }
        }
      }
      expect(violations).toEqual([]);
    });
  }

  it("features/ 下的各屏之间不许互相 import", () => {
    const violations: string[] = [];
    for (const file of sources(join(SRC, "features"))) {
      const own = rel(file).split("/")[1];
      const targets = importedSegments(file, strip(readFileSync(file, "utf8")));
      for (const [top, sub] of targets) {
        if (top === "features" && sub && sub !== own) {
          violations.push(`${rel(file)} -> features/${sub}`);
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("domain/account/ 不 import domain/configuration/（反过来可以）", () => {
    const violations = sources(join(SRC, "domain", "account"))
      .filter((file) =>
        importedSegments(file, strip(readFileSync(file, "utf8"))).some(
          ([top, sub]) => top === "domain" && sub === "configuration",
        ),
      )
      .map(rel);
    expect(violations).toEqual([]);
  });

  it("这个扫描自己抓得到该抓的东西", () => {
    const file = join(SRC, "domain", "account", "a.ts");
    expect(
      importedSegments(
        file,
        'import { x } from "../configuration/activation";',
      ),
    ).toEqual([["domain", "configuration", "activation"]]);
    expect(
      importedSegments(file, 'import type { y } from "./lineId";'),
    ).toEqual([["domain", "account", "lineId"]]);
    expect(
      importedSegments(
        file,
        'const m = await import("../../features/join/Join");',
      ),
    ).toEqual([["features", "join", "Join"]]);
    expect(importedSegments(file, 'import { z } from "react";')).toEqual([]);
    expect(
      importedSegments(
        file,
        'import catalog from "../../../../../contracts/model-catalog.json";',
      ),
    ).toEqual([]);
  });
});
