import { describe, expect, it } from "vitest";
import { decodeLoginLaunch } from "./loginLaunch";

describe("decodeLoginLaunch", () => {
  it("只认 { enabled: boolean }", () => {
    expect(decodeLoginLaunch({ enabled: true })).toBe(true);
    expect(decodeLoginLaunch({ enabled: false })).toBe(false);
  });

  it("别的形状一律当作不知道，不猜开关", () => {
    for (const value of [
      undefined,
      null,
      true,
      "true",
      [],
      {},
      { enabled: "true" },
      { enabled: 1 },
      { enabled: true, path: "/Applications/YesChoy.app" },
    ]) {
      expect(decodeLoginLaunch(value)).toBeNull();
    }
  });
});
