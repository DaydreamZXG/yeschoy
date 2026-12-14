import { describe, expect, it } from "vitest";
import type { AccountProjection } from "../account/session";
import type { ActivationTarget } from "../configuration/activation";
import type { ToolConnection } from "../configuration/connections";
import type { ProviderPreset } from "../station/providers";
import { decodeDiagnostics } from "../../platform/diagnostics/faults";
import { diagnosticsReport, stationKind } from "./report";

const at = (d: number, h: number, m: number) =>
  new Date(2026, 11, d, h, m, 0).getTime();

const connection = (
  toolId: ToolConnection["toolId"],
  extra: Partial<ToolConnection> = {},
): ToolConnection => ({
  toolId,
  state: "connected",
  modelId: "claude-sonnet-4-5",
  lineId: "mainland_optimized",
  billingGroup: "default",
  updatedAtEpochMs: at(10, 9, 12),
  restoreMode: "original",
  requiresBackground: false,
  reasonCode: "",
  ...extra,
});

const target = (
  toolId: ActivationTarget["toolId"],
  installations: [string, string, boolean][],
): ActivationTarget => ({
  toolId,
  displayName: toolId,
  surface: "",
  status: installations.length ? "available" : "not_found",
  manualLocation: "none",
  installations: installations.map(([version, label, recommended], i) => ({
    installationId: `i${String(i).padStart(16, "0")}`,
    label,
    version,
    supported: true,
    recommended,
  })),
});

const account = {
  status: "signed_in",
  reasonCode: "none",
  models: [{ id: "claude-sonnet-4-5" }, { id: "gpt-5.5" }],
  money: {
    currency: "CNY",
    balanceAmount: "3.2",
    consumedAmount: "0",
    displayRate: "1",
  },
  usageLog: {
    status: "available",
    reasonCode: "none",
    recordCount: 3,
    scannedCount: 3,
    windowDays: 7,
    truncated: false,
    oldestAtEpochMs: 0,
    newestAtEpochMs: 0,
    records: [
      {
        toolId: "claude_code",
        modelId: "claude-sonnet-4-5",
        observedAtEpochMs: at(14, 14, 20),
        promptTokens: 1,
        completionTokens: 1,
        cacheTokens: 0,
        amount: "",
      },
      {
        toolId: "claude_code",
        modelId: "claude-sonnet-4-5",
        observedAtEpochMs: at(9, 8, 0),
        promptTokens: 1,
        completionTokens: 1,
        cacheTokens: 0,
        amount: "",
      },
      {
        toolId: "codex_desktop",
        modelId: "gpt-5.5",
        observedAtEpochMs: at(13, 18, 3),
        promptTokens: 1,
        completionTokens: 1,
        cacheTokens: 0,
        amount: "",
        probe: true,
      },
    ],
  },
} as unknown as AccountProjection;

const diagnostics = decodeDiagnostics({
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
  faults: [1, 2, 3]
    .map((n) => ({
      area: "join",
      code: "configuration_write_failed",
      status: "configuration_failed",
      tool: "codex_desktop",
      version: "",
      model: "",
      group: "",
      line: "",
      atEpochMs: at(14, 14, 20 + n),
    }))
    .concat({
      area: "connect",
      code: "station_unreachable",
      status: "",
      tool: "",
      version: "",
      model: "",
      group: "",
      line: "",
      atEpochMs: at(14, 14, 30),
    }),
  warnings: [
    {
      firstAtEpochMs: at(14, 3, 2),
      lastAtEpochMs: at(14, 3, 7),
      count: 8,
      level: "warn",
      text: "connection_inspection code=connection_operation_busy",
    },
  ],
  previousSession: false,
});

const input = {
  now: at(14, 14, 35),
  online: true,
  lineId: "mainland_optimized",
  preset: null,
  language: "zh",
  update: {
    phase: "available" as const,
    availableVersion: "0.5.9",
    reasonCode: "",
  },
  account,
  connections: [
    connection("claude_code"),
    connection("codex_desktop", {
      state: "changed",
      reasonCode: "settings_changed",
      requiresBackground: true,
      modelId: "gpt-5.5",
      updatedAtEpochMs: at(13, 18, 2),
    }),
    connection("pi", { state: "not_connected" }),
  ],
  connectionsFailed: false,
  probe: { outcome: { ok: true as const, probe: {} as never }, ms: 182 },
  targets: [
    target("claude_code", [["2.1.30", "~/.local/bin/claude", true]]),
    target("codex_desktop", [
      ["26.1203.1", "/Applications/Codex.app", true],
      ["0.151.0", "/opt/homebrew/bin/codex", false],
    ]),
  ],
  diagnostics,
};

describe("diagnosticsReport", () => {
  it("每一行回答一个排查时会问的问题", () => {
    expect(diagnosticsReport(input).split("\n")).toEqual([
      expect.stringMatching(/^YesChoy diagnostics · 2026-12-14 14:35:00 /),
      "client   0.5.8 official · update 0.5.9 available",
      "system   macOS 15.6 aarch64 · zh · proxy on",
      "station  builtin:mainland_optimized · signed_in · probe ok 182ms",
      "account  balance low · 2 models · keychain ok",
      "check    repair: codex_desktop",
      "",
      "apps",
      "  claude_code    2.1.30 ~/.local/bin/claude",
      "                 connected · direct · claude-sonnet-4-5 @default · joined 12-10 09:12:00",
      "                 last request 12-14 14:20:00 claude-sonnet-4-5 · 1 since join",
      "  codex_desktop  26.1203.1 /Applications/Codex.app *, 0.151.0 /opt/homebrew/bin/codex",
      "                 changed(settings_changed) · bridge · gpt-5.5 @default · joined 12-13 18:02:00",
      // 接入时客户端自己发的探测不算应用发的请求。
      "                 no request in 7d",
      "",
      "errors (4 recent → 2 kinds)",
      "  12-14 14:30:00 connect - station_unreachable",
      "  12-14 14:23:00 join codex_desktop configuration_failed/configuration_write_failed ×3 (since 12-14 14:21:00)",
      "",
      "log (this session: 8 warn, 0 error → 1 kinds)",
      "  03:07:00 WARN connection_inspection code=connection_operation_busy ×8 (since 03:02:00)",
    ]);
  });

  it("什么都读不到时也说清是哪一块没读到", () => {
    const text = diagnosticsReport({
      ...input,
      online: false,
      account: null,
      connections: [],
      probe: null,
      targets: null,
      diagnostics: null,
      update: { phase: "idle", availableVersion: "", reasonCode: "" },
    });
    expect(text.split("\n").slice(1)).toEqual([
      "client   unknown",
      "system   unknown · zh",
      "station  builtin:mainland_optimized · account unread · offline",
      "",
      "apps     none",
      "",
      "errors   unread",
      "",
      "log      unread",
    ]);
  });

  it("不带网址：自己连的站只说是哪一种", () => {
    const text = diagnosticsReport({
      ...input,
      lineId: "station_key:https://secret.example",
    });
    expect(text).toContain("station  key:custom");
    expect(text).not.toContain("secret.example");
  });
});

describe("stationKind", () => {
  it("内置线路、云厂商、我们自己的站和别人的站各有说法", () => {
    expect(stationKind("mainland_optimized")).toBe(
      "builtin:mainland_optimized",
    );
    expect(stationKind("station_connect:https://yeschoy.com")).toBe(
      "login:yeschoy.com",
    );
    expect(stationKind("station_key:https://relay.example")).toBe("key:custom");
    expect(
      stationKind("station_key:https://open.bigmodel.cn", {
        id: "zhipu_coding",
      } as ProviderPreset),
    ).toBe("provider:zhipu_coding");
    expect(stationKind("")).toBe("");
  });
});
