import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { decodeDiagnostics, reportFault, type Diagnostics } from "./faults";
import { faultText, stamp, warningLine } from "./format";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const at = (h: number, m: number, s: number) =>
  new Date(2026, 11, 14, h, m, s).getTime();

const native = {
  schemaVersion: 1,
  client: {
    version: "0.5.8",
    distribution: "official",
    updateChannel: "official",
    os: "macos",
    osVersion: "15.6",
    arch: "aarch64",
    proxy: true,
  },
  faults: [
    {
      area: "join",
      code: "configuration_write_failed",
      status: "configuration_failed",
      tool: "codex_desktop",
      version: "26.1203.1",
      model: "gpt-5.5",
      group: "default",
      line: "builtin:mainland_optimized",
      atEpochMs: 1,
    },
  ],
  warnings: [
    {
      firstAtEpochMs: at(3, 2, 0),
      lastAtEpochMs: at(3, 7, 9),
      count: 8,
      level: "warn",
      text: "connection_inspection code=connection_operation_busy",
    },
  ],
  previousSession: false,
};

beforeEach(() => {
  vi.mocked(invoke).mockReset();
});

describe("reportFault", () => {
  it("只把填了的几项交给原生侧；不像原因码的记成 unknown_error", async () => {
    vi.mocked(invoke).mockResolvedValue([
      { atEpochMs: 5, level: "info", text: "activation stage=prepare" },
      { atEpochMs: 6, level: "loud", text: "not a level" },
      { atEpochMs: 7, level: "warn", text: "bad\u0007bell" },
    ]);
    const fault = reportFault({
      area: "connect",
      code: "Error: socket hang up",
      tool: "",
      line: "key:custom",
    });
    expect(fault).toMatchObject({
      area: "connect",
      code: "unknown_error",
      status: "",
      line: "key:custom",
    });
    // 日志里前面那几行：不像样的丢掉，像样的留下。
    expect(await fault.context).toEqual([
      { atEpochMs: 5, level: "info", text: "activation stage=prepare" },
    ]);
    expect(invoke).toHaveBeenCalledWith("diagnostics_fault_record", {
      fault: { area: "connect", code: "unknown_error", line: "key:custom" },
    });
  });

  it("原生侧够不着也不耽误界面：错误码照常有，只是没带回日志", async () => {
    vi.mocked(invoke).mockRejectedValue(new Error("offline"));
    const fault = reportFault({ area: "update", code: "native_unavailable" });
    expect(fault.code).toBe("native_unavailable");
    expect(await fault.context).toEqual([]);
  });
});

describe("decodeDiagnostics", () => {
  it("认得原生侧的形状", () => {
    const decoded = decodeDiagnostics(native);
    expect(decoded?.client.proxy).toBe(true);
    expect(decoded?.faults).toHaveLength(1);
    expect(decoded?.warnings).toHaveLength(1);
  });

  it("一条不像样只丢那一条；整体不对才整份不要", () => {
    const decoded = decodeDiagnostics({
      ...native,
      faults: [...native.faults, { ...native.faults[0], code: "Bad Code" }],
      warnings: [...native.warnings, { ...native.warnings[0], extra: 1 }],
    });
    expect(decoded?.faults).toHaveLength(1);
    expect(decoded?.warnings).toHaveLength(1);
    expect(decodeDiagnostics({ ...native, schemaVersion: 2 })).toBeNull();
    expect(
      decodeDiagnostics({ ...native, client: { os: "macos" } }),
    ).toBeNull();
    expect(decodeDiagnostics({ ...native, secret: "x" })).toBeNull();
  });
});

describe("faultText", () => {
  it("只带这一个错误：谁、哪个应用出了什么错、什么时候，再加它前面那几步", async () => {
    vi.mocked(invoke).mockImplementation(async (command: string) =>
      command === "diagnostics_report_read"
        ? native
        : [
            {
              atEpochMs: at(14, 32, 4),
              level: "warn",
              text: "activation stage=rollback tool=codex_desktop reason=Io(PermissionDenied)",
            },
          ],
    );
    const fault = reportFault({
      area: "join",
      status: "configuration_failed",
      code: "configuration_write_failed",
      tool: "codex_desktop",
      version: "26.1203.1",
      model: "gpt-5.5",
      group: "default",
      line: "builtin:mainland_optimized",
    });
    const text = await faultText({ ...fault, atEpochMs: at(14, 32, 5) });
    expect(text.split("\n")).toEqual([
      "YesChoy 0.5.8 official · macOS 15.6 aarch64 · proxy on",
      "join codex_desktop 26.1203.1 → gpt-5.5 @default · builtin:mainland_optimized",
      `configuration_failed/configuration_write_failed · ${stamp(at(14, 32, 5))}`,
      "  14:32:04 WARN activation stage=rollback tool=codex_desktop reason=Io(PermissionDenied)",
    ]);
    expect(stamp(at(14, 32, 5))).toMatch(/^2026-12-14 14:32:05 [+-]\d\d:\d\d$/);
  });

  it("读不到诊断数据时照样拷得走这个错误", async () => {
    vi.mocked(invoke).mockRejectedValue(new Error("offline"));
    const text = await faultText(
      reportFault({ area: "connect", code: "station_unreachable" }),
    );
    expect(text.split("\n").slice(0, 2)).toEqual([
      "YesChoy (diagnostics unavailable)",
      "connect",
    ]);
  });

  it("合过的警告写出次数和第一次的时间", () => {
    const warning = (decodeDiagnostics(native) as Diagnostics).warnings[0];
    expect(warningLine(warning)).toBe(
      "  03:07:09 WARN connection_inspection code=connection_operation_busy ×8 (since 03:02:00)",
    );
  });
});
