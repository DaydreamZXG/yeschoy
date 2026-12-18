import { describe, expect, it } from "vitest";
import {
  decodeUpdateProjection,
  idleUpdateProjection,
  isMandatoryUpdate,
  updateBusy,
} from "./contract";

const valid = {
  schemaVersion: 1,
  requestId: "update-check-1",
  phase: "available",
  currentVersion: "0.4.14",
  availableVersion: "0.4.15",
  notes: "修复更新测试",
  downloadedBytes: 0,
  totalBytes: 0,
  reasonCode: "update_available",
  mandatory: false,
  minVersion: "",
};

describe("desktop update contract", () => {
  it("accepts the closed native projection", () => {
    expect(decodeUpdateProjection(valid, "update-check-1")).toEqual(valid);
    const forced = { ...valid, mandatory: true, minVersion: "0.4.15" };
    expect(decodeUpdateProjection(forced, "update-check-1")).toEqual(forced);
  });

  it("rejects stale correlations, unknown phases and unbounded notes", () => {
    expect(decodeUpdateProjection(valid, "another-request")).toBeNull();
    expect(
      decodeUpdateProjection({ ...valid, phase: "installing_anything" }),
    ).toBeNull();
    expect(
      decodeUpdateProjection({ ...valid, notes: "x".repeat(601) }),
    ).toBeNull();
    expect(
      decodeUpdateProjection({ ...valid, reasonCode: "raw error /tmp/key" }),
    ).toBeNull();
    expect(decodeUpdateProjection({ ...valid, mandatory: "yes" })).toBeNull();
    expect(
      decodeUpdateProjection({ ...valid, minVersion: "9".repeat(41) }),
    ).toBeNull();
  });

  it("keeps only updater work busy", () => {
    expect(idleUpdateProjection().phase).toBe("idle");
    expect(updateBusy("checking")).toBe(true);
    expect(updateBusy("downloading")).toBe(true);
    expect(updateBusy("restarting")).toBe(true);
    expect(updateBusy("unavailable")).toBe(false);
  });

  it("identifies mandatory updates across active and retryable phases", () => {
    const base = {
      ...idleUpdateProjection(),
      availableVersion: "0.6.0",
      mandatory: true,
      minVersion: "0.6.0",
    };
    expect(isMandatoryUpdate({ ...base, phase: "available" })).toBe(true);
    expect(isMandatoryUpdate({ ...base, phase: "downloading" })).toBe(true);
    expect(isMandatoryUpdate({ ...base, phase: "restarting" })).toBe(true);
    expect(isMandatoryUpdate({ ...base, phase: "failed" })).toBe(true);
    expect(isMandatoryUpdate({ ...base, phase: "unavailable" })).toBe(true);
    expect(isMandatoryUpdate({ ...base, phase: "checking" })).toBe(true);
    expect(isMandatoryUpdate({ ...base, phase: "current" })).toBe(false);
    expect(isMandatoryUpdate({ ...base, phase: "idle" })).toBe(false);
    expect(
      isMandatoryUpdate({ ...base, phase: "available", mandatory: false }),
    ).toBe(false);
  });
});
