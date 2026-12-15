import { describe, expect, it } from "vitest";
import { hasExactKeys, isReasonCode, isRecord } from "./contract";
import { nextRequestId } from "./requestId";

describe("ipc/contract", () => {
  it("isRecord：只认普通对象，不认 null、数组和基本类型", () => {
    expect(isRecord({})).toBe(true);
    expect(isRecord({ a: 1 })).toBe(true);
    for (const value of [null, undefined, [], [1], "x", 1, true]) {
      expect(isRecord(value), String(value)).toBe(false);
    }
  });

  it("hasExactKeys：键必须恰好一样，多一个少一个都不行，与顺序无关", () => {
    expect(hasExactKeys({ a: 1, b: 2 }, ["b", "a"])).toBe(true);
    expect(hasExactKeys({ a: 1 }, ["a", "b"])).toBe(false);
    expect(hasExactKeys({ a: 1, b: 2, c: 3 }, ["a", "b"])).toBe(false);
    // 数量对但名字不对：原生侧是 deny_unknown_fields，这边也不能放过。
    expect(hasExactKeys({ a: 1, c: 2 }, ["a", "b"])).toBe(false);
    // 值是 undefined 也算有这个键；继承来的键不算。
    expect(hasExactKeys({ a: undefined }, ["a"])).toBe(true);
    expect(
      hasExactKeys(Object.create({ a: 1 }) as object as never, ["a"]),
    ).toBe(false);
  });

  it("isReasonCode：snake_case 的固定词，1 到 80 个字符", () => {
    expect(isReasonCode("ok")).toBe(true);
    expect(isReasonCode("activation_already_running")).toBe(true);
    expect(isReasonCode("a".repeat(80))).toBe(true);
    for (const value of [
      "",
      "a".repeat(81),
      "Has-Dash",
      "UPPER",
      "with space",
      "line\nbreak",
      null,
      42,
      { toString: () => "ok" },
    ]) {
      expect(isReasonCode(value), String(value)).toBe(false);
    }
  });
});

describe("ipc/requestId", () => {
  it("原生侧只收 [A-Za-z0-9_-]、最长 64 个字符：本前端用到的最长前缀也合格", () => {
    for (const prefix of [
      "account",
      "announcement-action",
      "update-install",
      "target-scan",
      "connections",
    ]) {
      expect(nextRequestId(prefix)).toMatch(/^[A-Za-z0-9_-]{1,64}$/);
    }
  });

  it("带着前缀，连着取两次也不同（同一毫秒里序号会不同）", () => {
    const first = nextRequestId("install");
    const second = nextRequestId("install");
    expect(first.startsWith("install-")).toBe(true);
    expect(second).not.toBe(first);
  });
});
