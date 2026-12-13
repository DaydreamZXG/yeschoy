import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * 原生命令清单（contracts/ipc-commands.golden.json）和前端对齐：
 * 界面实际调用的命令、mockIpc 的假实现、清单里的状态三者一致。
 * 原生那一侧（generate_handler!）由 apps/desktop/src-tauri/src/ipc_contract.rs 对照。
 */

interface Entry {
  name: string;
  status: "active" | "exempted";
}

const ROOT = process.cwd();
const golden = JSON.parse(
  readFileSync(resolve(ROOT, "contracts/ipc-commands.golden.json"), "utf8"),
) as { schemaVersion: number; commands: Entry[] };
const listed = new Set(golden.commands.map((entry) => entry.name));
const active = golden.commands
  .filter((entry) => entry.status === "active")
  .map((entry) => entry.name)
  .sort();

/**
 * 命令名经变量传进 invoke 的文件。这些文件里的命令名以字面量联合类型出现，
 * 下面的引用扫描照样看得到；新增这种写法要先登记到这里，免得调用藏起来。
 */
const VARIABLE_INVOKE_FILES = [
  "apps/desktop/ui/domain/account/session.ts",
  "apps/desktop/ui/domain/installation/manualLocationApi.ts",
];

function walk(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = join(dir, name);
    return statSync(full).isDirectory() ? walk(full) : [full];
  });
}

/** 界面代码：src 下非测试的 ts/tsx，不含 src/dev（浏览器预览用的假后端）。 */
const sources = walk(resolve(ROOT, "apps/desktop/ui"))
  .map((full) => relative(ROOT, full).split("\\").join("/"))
  .filter(
    (file) =>
      /\.tsx?$/.test(file) &&
      !/\.test\.tsx?$/.test(file) &&
      !file.startsWith("apps/desktop/ui/dev/"),
  )
  .map((file) => ({ file, text: readFileSync(resolve(ROOT, file), "utf8") }));

const LITERAL_INVOKE = /\binvoke(?:<[^()]*>)?\(\s*(["'`])([^"'`]+)\1/g;
const VARIABLE_INVOKE = /\binvoke(?:<[^()]*>)?\(\s*([A-Za-z_$][\w$]*)\s*[,)]/g;

describe("contracts/ipc-commands.golden.json", () => {
  it("每个字面量 invoke 都是清单里的命令", () => {
    const unknown = sources.flatMap(({ file, text }) =>
      [...text.matchAll(LITERAL_INVOKE)]
        .map((match) => match[2])
        .filter((name) => !listed.has(name))
        .map((name) => `${file}: ${name}`),
    );
    expect(unknown).toEqual([]);
  });

  it("经变量调用 invoke 的文件都已登记", () => {
    const files = sources
      .filter(({ text }) => [...text.matchAll(VARIABLE_INVOKE)].length > 0)
      .map(({ file }) => file)
      .sort();
    expect(files).toEqual([...VARIABLE_INVOKE_FILES].sort());
  });

  it("界面引用的命令正好是清单里的 active 项", () => {
    const referenced = [...listed]
      .filter((name) =>
        sources.some(({ text }) =>
          new RegExp(`["'\`]${name}["'\`]`).test(text),
        ),
      )
      .sort();
    expect(referenced).toEqual(active);
  });

  it("mockIpc 正好为 active 项提供假实现", () => {
    const mock = readFileSync(
      resolve(ROOT, "apps/desktop/ui/dev/mockIpc.ts"),
      "utf8",
    );
    const start = mock.search(/const handlers\b[^\n]*=\s*\{\n/);
    expect(start, "handlers table not found in mockIpc.ts").toBeGreaterThan(-1);
    const end = mock.indexOf("\n};\n", start);
    const keys = [...mock.slice(start, end).matchAll(/^ {2}([a-z0-9_]+)\s*:/gm)]
      .map((match) => match[1])
      .sort();
    expect(keys.length).toBeGreaterThan(0);
    expect(keys).toEqual(active);
  });
});
