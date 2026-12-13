import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { ACTIVATION_TOOL_IDS } from "./activation";
import { TOOL_REGISTRY, type ToolModelRoom } from "./toolRegistry.generated";
import { RETIRED_APPS, WORKBENCH_APPS } from "../workbench/appCatalog";

/**
 * 原生注册表（crates/yeschoy-registry/src/lib.rs 的 TOOLS）的快照
 * contracts/tool-registry.golden.json 和前端生成清单对齐。快照本身由 Rust 的
 * tool_registry 测试守着：表一改，那边先红，重写快照后跑 `pnpm gen:registry`。
 */
interface Tool {
  id: string;
  displayName: string;
  acceptsNew: boolean;
  direct: boolean;
  terminal: boolean;
  liveReload: boolean;
  modelRoom: ToolModelRoom;
}

const golden = JSON.parse(
  readFileSync(
    resolve(process.cwd(), "contracts/tool-registry.golden.json"),
    "utf8",
  ),
) as { schemaVersion: number; tools: Tool[] };

const ids = (tools: readonly { id: string }[]) =>
  tools.map((tool) => tool.id).sort();

describe("contracts/tool-registry.golden.json", () => {
  it("快照是这份测试认得的版本", () => {
    expect(golden.schemaVersion).toBe(1);
  });

  it("toolRegistry.generated.ts 是最新生成物（忘了跑 pnpm gen:registry 就红）", () => {
    const result = spawnSync(
      process.execPath,
      [resolve(process.cwd(), "scripts/gen-registry.mjs"), "--check"],
      { encoding: "utf8" },
    );
    expect(result.status, result.stderr).toBe(0);
  });

  it("ACTIVATION_TOOL_IDS 和注册表是同一批应用、同一个顺序", () => {
    expect([...ACTIVATION_TOOL_IDS]).toEqual(golden.tools.map((t) => t.id));
  });

  it("前端派生属性和注册表快照一致", () => {
    expect(TOOL_REGISTRY).toEqual(
      golden.tools.map((t) => ({
        id: t.id,
        displayName: t.displayName,
        acceptsNew: t.acceptsNew,
        direct: t.direct,
        terminal: t.terminal,
        liveReload: t.liveReload,
        modelRoom: t.modelRoom,
      })),
    );
  });

  it("名单里是还能新接的应用，退役名单正好是不再接受新接入的", () => {
    expect(ids(WORKBENCH_APPS)).toEqual(
      ids(golden.tools.filter((tool) => tool.acceptsNew)),
    );
    expect(ids(RETIRED_APPS)).toEqual(
      ids(golden.tools.filter((tool) => !tool.acceptsNew)),
    );
  });

  it("界面上的应用名和原生侧（扫描结果、Windows 提示）一致", () => {
    const names = new Map(golden.tools.map((t) => [t.id, t.displayName]));
    for (const app of [...WORKBENCH_APPS, ...RETIRED_APPS])
      expect(app.name, app.id).toBe(names.get(app.id));
  });
});
