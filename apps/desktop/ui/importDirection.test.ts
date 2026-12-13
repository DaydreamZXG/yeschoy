import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * 前端目录之间的依赖方向，靠扫描守着（做法同 ipc/boundary.test.ts）：
 *
 * - 领域文件夹不 import 界面（kaifan/）。界面可以随便换，领域逻辑不该跟着动。
 * - account/ 不 import configuration/。接入协议（configuration/）要消费会话
 *   （account/），反过来会绕成环；两边共用的线路 ID 放在 account/lineId.ts。
 */
const SRC = resolve(process.cwd(), "apps/desktop/ui");

const DOMAINS = [
  "account",
  "configuration",
  "installation",
  "update",
  "workbench",
  "station",
  "model-profiles",
  "diagnostics",
  "distribution",
  "lib",
  "ipc",
];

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

/** 一个文件 import 的相对路径，各落在 src/ 下哪个顶层目录（根目录下的文件按它自己的名字算）。 */
function importedFolders(file: string, code: string): string[] {
  const specifiers = [
    ...code.matchAll(/(?:from|import)\s*\(?\s*["'](\.[^"']*)["']/g),
  ].map((match) => match[1]);
  return specifiers.map((specifier) => {
    const target = relative(SRC, resolve(dirname(file), specifier));
    const [top] = target.split("\\").join("/").split("/");
    return top;
  });
}

/** `from` 目录下的非测试文件里，import 了 `to` 目录的那些（相对 src/）。 */
function importing(from: string, to: string): string[] {
  return sources(join(SRC, from))
    .filter((file) =>
      importedFolders(file, strip(readFileSync(file, "utf8"))).includes(to),
    )
    .map((file) => relative(SRC, file).split("\\").join("/"));
}

describe("前端目录之间的依赖方向", () => {
  it("领域文件夹不 import 界面（kaifan/）", () => {
    for (const domain of DOMAINS)
      expect(importing(domain, "kaifan"), domain).toEqual([]);
  });

  it("account/ 不 import configuration/（反过来可以）", () => {
    expect(importing("account", "configuration")).toEqual([]);
  });

  it("这个扫描自己抓得到该抓的东西", () => {
    const file = join(SRC, "account", "a.ts");
    expect(
      importedFolders(file, 'import { x } from "../configuration/preview";'),
    ).toEqual(["configuration"]);
    expect(importedFolders(file, 'import type { y } from "./lineId";')).toEqual(
      ["account"],
    );
    expect(
      importedFolders(file, 'const m = await import("../kaifan/Join");'),
    ).toEqual(["kaifan"]);
    expect(importedFolders(file, 'import { z } from "react";')).toEqual([]);
  });
});
