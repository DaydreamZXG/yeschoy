import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * 前端和原生命令之间的边界，靠这几条扫描守着（和 i18n/noInlineChinese.test.ts
 * 同一个做法：扫非测试源码、先剥注释）。每条都对应 `src/ipc/` 里的一份实现：
 * 有人在别处再抄一份，这里就红，而不是等它和原来那份慢慢漂开。
 *
 * 剩下的内联判断（比如 `!Array.isArray(x)` 夹在一长串条件里）不在守卫范围：
 * 它们不是「一份可以抽出来的实现」，抽了反而更难读。
 */
const SRC = resolve(process.cwd(), "apps/desktop/ui");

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

/** 非测试、去掉注释之后命中 `pattern` 的文件（相对 src/，正斜杠）。 */
function filesMatching(pattern: RegExp, except: string[] = []): string[] {
  return sources(SRC)
    .map((file) => ({
      name: relative(SRC, file).split("\\").join("/"),
      code: strip(readFileSync(file, "utf8")),
    }))
    .filter(({ name, code }) => !except.includes(name) && pattern.test(code))
    .map(({ name }) => name);
}

describe("前端到原生命令的边界", () => {
  it("只有 platform/ipc/invoke.ts 认得 @tauri-apps/api/core", () => {
    // platform/i18n/language.ts 也是经 `import("../ipc/invoke")` 懒加载，不直接碰原生包。
    expect(
      filesMatching(/@tauri-apps\/api\/core/, ["platform/ipc/invoke.ts"]),
    ).toEqual([]);
  });

  it("界面组件（app/、features/、shared/）不直接 import 原生 core，也不写命令名", () => {
    const isUi = (name: string) =>
      name.startsWith("app/") ||
      name.startsWith("features/") ||
      name.startsWith("shared/");
    const direct = filesMatching(/@tauri-apps\/api\/core/).filter(isUi);
    expect(direct).toEqual([]);
    // 命令名只在 platform/ipc/desktop.ts 和领域模块的 api 文件里；组件里出现 `invoke(`
    // 说明有人绕过了具名函数。
    expect(filesMatching(/\binvoke\s*[<(]/).filter(isUi)).toEqual([]);
  });

  it("requestId 只由 platform/ipc/requestId.ts 生成", () => {
    expect(
      filesMatching(/Date\.now\(\)\.toString\(36\)/, [
        "platform/ipc/requestId.ts",
      ]),
    ).toEqual([]);
  });

  it("reasonCode 的格式只在 platform/ipc/contract.ts 里写一遍", () => {
    expect(
      filesMatching(/a-z0-9_\]\{1,80\}/, ["platform/ipc/contract.ts"]),
    ).toEqual([]);
  });

  it("「是不是对象」的谓词只在 platform/ipc/contract.ts 里声明", () => {
    const declared =
      /(?:function\s+\w+\s*\([^)]*\)|const\s+\w+\s*=\s*\([^)]*\))\s*:\s*\w+\s+is\s+Record<string,\s*unknown>/;
    expect(filesMatching(declared, ["platform/ipc/contract.ts"])).toEqual([]);
  });

  it("这些扫描自己抓得到该抓的东西", () => {
    expect(strip('// import "@tauri-apps/api/core"\nconst a = 1;')).not.toMatch(
      /api\/core/,
    );
    expect(
      /Date\.now\(\)\.toString\(36\)/.test("`x-${Date.now().toString(36)}`"),
    ).toBe(true);
    const declared =
      /(?:function\s+\w+\s*\([^)]*\)|const\s+\w+\s*=\s*\([^)]*\))\s*:\s*\w+\s+is\s+Record<string,\s*unknown>/;
    for (const source of [
      "function object(value: unknown): value is Record<string, unknown> {",
      "const isRecord = (v: unknown): v is Record<string, unknown> =>",
    ]) {
      expect(declared.test(source), source).toBe(true);
    }
    expect(
      declared.test("(line): line is Record<string, unknown> => line !== null"),
    ).toBe(false);
  });
});
