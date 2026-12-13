import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import catalog from "../../../../../contracts/model-catalog.json";
import {
  hasReviewedCapabilities,
  modelCapabilities,
  modelDisplayName,
} from "./profile";

/**
 * 查型号能力的共享向量（contracts/model-lookup.vectors.json）。Rust 侧
 * tool_model_profile 的 capability_lookup_follows_the_shared_vectors 跑同一份：
 * 两边查到的必须是同一个目录条目，已知不一致的条目在文件里分别写了答案和原因。
 */
interface Case {
  id: string;
  expect?: string | null;
  rust?: string | null;
  ts?: string | null;
  why?: string;
}

const vectors = JSON.parse(
  readFileSync(
    resolve(process.cwd(), "contracts/model-lookup.vectors.json"),
    "utf8",
  ),
) as { schemaVersion: number; cases: Case[] };

/** 档位改变不了答案的那几项：拆了后缀查到的，也该和基础型号一样。 */
function invariant(id: string) {
  const { contextWindow, maxOutputTokens, input, toolUse } =
    modelCapabilities(id);
  return { contextWindow, maxOutputTokens, input, toolUse };
}

describe("contracts/model-lookup.vectors.json", () => {
  it("向量文件是这份测试认得的版本", () => {
    expect(vectors.schemaVersion).toBe(1);
    expect(vectors.cases.length).toBeGreaterThan(0);
  });

  it.each(vectors.cases.map((c) => [JSON.stringify(c.id), c] as const))(
    "%s",
    (_, c) => {
      const split = !("expect" in c);
      const expected = split ? c.ts : c.expect;
      expect(expected, "give either expect, or rust + ts + why").not.toBe(
        undefined,
      );
      if (split) {
        expect(c.why?.length).toBeGreaterThan(0);
        // 写成两边不同的，就真得不同：对齐以后要改回一条 expect。
        expect(c.ts).not.toEqual(c.rust);
      }
      expect(hasReviewedCapabilities(c.id)).toBe(expected !== null);
      if (!expected) return;
      const entry = catalog.models.find((model) => model.id === expected);
      expect(entry, `${expected} is not in catalog.json`).toBeDefined();
      expect(modelDisplayName(c.id).startsWith(entry!.displayName)).toBe(true);
      expect(invariant(c.id)).toEqual(invariant(expected));
    },
  );
});
