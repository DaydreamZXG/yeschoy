/**
 * 设置里「复制诊断信息」拷走的全文：用户说不清哪里不对时，开发一眼看全。
 *
 * 每一行回答一个排查时会问的问题——什么版本、什么系统、开没开代理；连的哪种站、
 * 通不通、余额够不够；体检怎么说；每个接入的应用装的是哪一份、怎么接的、接好以后
 * 请求到没到站点；最近报过什么错；日志里本次启动以来的警告。
 * 不带密钥、余额金额、网址和账户：站点只说是哪一种，路径里的家目录原生侧已换成 `~`。
 */
import type { AccountProjection } from "../account/session";
import { balanceAlert } from "../account/finance";
import { isStationKeyLineId } from "../account/lineId";
import {
  scanActivationTargets,
  type ActivationTarget,
} from "../configuration/activation";
import type { ToolConnection } from "../configuration/connections";
import { onOtherStation } from "../configuration/connectionState";
import { TOOL_BY_ID } from "../configuration/toolRegistry.generated";
import type { ProviderPreset } from "../station/providers";
import { hostOf, lookAtStation, type ProbeOutcome } from "../station/station";
import { BUILTIN_STATION_ORIGINS } from "../station/stationProbe";
import type { UpdateProjection } from "../update/contract";
import { originOfLine, reportOf } from "./checkup";
import {
  readDiagnostics,
  type Diagnostics,
  type Fault,
} from "../../platform/diagnostics/faults";
import {
  codesOf,
  day,
  stamp,
  systemOf,
  warningLine,
} from "../../platform/diagnostics/format";

const MAX_ERROR_KINDS = 10;

/**
 * 诊断和错误里怎么称呼连着的站：内置线路写线路名，云厂商写厂商 id；别的站只说是
 * 浏览器登录还是粘贴密钥、是不是我们自己的站，不写网址。
 */
export function stationKind(
  lineId: string,
  preset?: ProviderPreset | null,
): string {
  if (preset) return `provider:${preset.id}`;
  if (!lineId.includes(":")) return lineId && `builtin:${lineId}`;
  const origin = originOfLine(lineId);
  const own = origin && BUILTIN_STATION_ORIGINS.includes(origin);
  return `${isStationKeyLineId(lineId) ? "key" : "login"}:${own ? hostOf(origin) : "custom"}`;
}

export interface ReportInput {
  lineId: string;
  preset: ProviderPreset | null;
  language: string;
  update: Pick<UpdateProjection, "phase" | "availableVersion" | "reasonCode">;
  account: AccountProjection | null;
  connections: ToolConnection[];
  connectionsFailed: boolean;
}

interface Collected extends ReportInput {
  now: number;
  online: boolean;
  /** 当场探了一次站点，以及花了多久；没有站点可探时是 `null`。 */
  probe: { outcome: ProbeOutcome; ms: number } | null;
  /** 当场读的各应用版本；没读到是 `null`。 */
  targets: ActivationTarget[] | null;
  diagnostics: Diagnostics | null;
}

/** 当场探站点、读各应用的版本、读原生侧的诊断数据，然后写成全文。几秒内回来。 */
export async function collectDiagnostics(input: ReportInput): Promise<string> {
  const origin = originOfLine(input.lineId);
  const started = Date.now();
  const [probe, targets, diagnostics] = await Promise.all([
    origin
      ? lookAtStation(origin).then((outcome) => ({
          outcome,
          ms: Date.now() - started,
        }))
      : null,
    scanActivationTargets().then(
      (scan) => scan.targets,
      () => null,
    ),
    readDiagnostics(),
  ]);
  return diagnosticsReport({
    ...input,
    now: Date.now(),
    online: navigator.onLine,
    probe,
    targets,
    diagnostics,
  });
}

const row = (label: string, ...parts: (string | false | null | undefined)[]) =>
  `${label.padEnd(9)}${parts.filter(Boolean).join(" · ")}`;

export function diagnosticsReport(input: Collected): string {
  const { account, diagnostics } = input;
  const client = diagnostics?.client;
  const signedIn = account?.status === "signed_in" ? account : null;
  const check =
    input.probe &&
    reportOf({
      online: input.online,
      probe: input.probe.outcome,
      status: account?.status,
      connections: input.connections,
      connectionsFailed: input.connectionsFailed,
      lineId: input.lineId,
      models: signedIn?.models,
    });
  const named =
    check?.verdict === "repair"
      ? check.repair
      : check?.verdict === "model"
        ? check.gone
        : [];
  return [
    `YesChoy diagnostics · ${stamp(input.now)}`,
    row(
      "client",
      client ? `${client.version} ${client.distribution}` : "unknown",
      updateNote(input.update, client?.updateChannel),
    ),
    row(
      "system",
      client ? systemOf(client) : "unknown",
      input.language,
      client && `proxy ${client.proxy ? "on" : "off"}`,
    ),
    row(
      "station",
      stationKind(input.lineId, input.preset) || "none",
      statusOf(account),
      probeNote(input),
    ),
    (signedIn || account?.status === "secure_storage_unavailable") &&
      row(
        "account",
        signedIn && balanceNote(signedIn),
        signedIn && `${signedIn.models.length} models`,
        `keychain ${signedIn ? "ok" : "locked"}`,
      ),
    check &&
      row(
        "check",
        named.length
          ? `${check.verdict}: ${named.join(", ")}`
          : check.verdict === "none"
            ? "no apps joined"
            : check.verdict,
      ),
    "",
    ...appLines(input),
    "",
    ...errorLines(diagnostics),
    "",
    ...logLines(diagnostics),
  ]
    .filter((line): line is string => typeof line === "string")
    .join("\n");
}

function updateNote(
  update: ReportInput["update"],
  channel: string | undefined,
): string {
  switch (update.phase) {
    case "available":
      return `update ${update.availableVersion} available`;
    case "current":
      return "up to date";
    case "failed":
    case "unavailable":
      return `update ${update.reasonCode || channel || update.phase}`;
    default:
      return "";
  }
}

function statusOf(account: AccountProjection | null): string {
  if (!account) return "account unread";
  const reason = account.reasonCode;
  return account.status !== "signed_in" &&
    reason &&
    reason !== "none" &&
    reason !== account.status
    ? `${account.status}/${reason}`
    : account.status;
}

function probeNote({ online, probe }: Collected): string {
  if (!online) return "offline";
  if (!probe) return "";
  return `probe ${probe.outcome.ok ? "ok" : probe.outcome.reason} ${probe.ms}ms`;
}

function balanceNote(account: AccountProjection): string {
  if (!account.money?.currency) return "balance unknown";
  return `balance ${balanceAlert(account.money)?.level ?? "ok"}`;
}

const INDENT = " ".repeat(17);

/**
 * 接入了的应用，加上最近报过错的应用，每个至多三行：装的是哪一份；怎么接的；
 * 接好以后请求到没到站点（站点的用量记录里有没有它）。第三行最要紧：一次都没有，
 * 毛病多半在这台电脑上（设置没生效、应用没重开、代理拦了）；有，就看站点和型号。
 */
function appLines(input: Collected): string[] {
  const live = input.connections.filter((c) => c.state !== "not_connected");
  const tools = [
    ...new Set([
      ...live.map((c) => c.toolId as string),
      ...(input.diagnostics?.faults ?? [])
        .map((fault) => fault.tool)
        .filter((tool) => tool in TOOL_BY_ID),
    ]),
  ];
  if (!tools.length) return [row("apps", "none")];
  return [
    "apps",
    ...tools.flatMap((tool) => {
      const connection = live.find((c) => c.toolId === tool);
      return [
        `  ${tool.padEnd(15)}${installsOf(input.targets, tool)}`,
        `${INDENT}${connection ? joinedNote(connection, input.lineId) : "not connected"}`,
        ...(connection
          ? [`${INDENT}${requestNote(connection, input.account)}`]
          : []),
      ];
    }),
  ];
}

function installsOf(targets: ActivationTarget[] | null, tool: string): string {
  if (!targets) return "versions unread";
  const target = targets.find((item) => item.toolId === tool);
  if (!target) return "not scanned";
  const several = target.installations.length > 1;
  return target.installations.length
    ? target.installations
        .map(
          (item) =>
            `${item.version || "version?"} ${item.label}${several && item.recommended ? " *" : ""}`,
        )
        .join(", ")
    : target.status;
}

function joinedNote(connection: ToolConnection, lineId: string): string {
  const state =
    connection.state !== "connected" && connection.reasonCode
      ? `${connection.state}(${connection.reasonCode})`
      : connection.state;
  return [
    state,
    connection.requiresBackground ? "bridge" : "direct",
    `${connection.modelId || "model?"}${connection.billingGroup ? ` @${connection.billingGroup}` : ""}`,
    connection.updatedAtEpochMs > 0 &&
      `joined ${day(connection.updatedAtEpochMs)}`,
    onOtherStation(connection, lineId) && "other station",
  ]
    .filter(Boolean)
    .join(" · ");
}

function requestNote(
  connection: ToolConnection,
  account: AccountProjection | null,
): string {
  const log = account?.usageLog;
  if (!log || log.status === "unavailable")
    return `requests unread${log?.reasonCode ? ` (${log.reasonCode})` : ""}`;
  // 接入时客户端自己发的探测站点也记了一笔，不算应用发的。
  const mine = log.records.filter(
    (record) => record.toolId === connection.toolId && !record.probe,
  );
  const latest = mine.reduce<(typeof mine)[number] | null>(
    (newest, record) =>
      !newest || record.observedAtEpochMs > newest.observedAtEpochMs
        ? record
        : newest,
    null,
  );
  if (!latest) return `no request in ${log.windowDays}d`;
  const since = mine.filter(
    (record) => record.observedAtEpochMs >= connection.updatedAtEpochMs,
  ).length;
  return `last request ${day(latest.observedAtEpochMs)} ${latest.modelId} · ${since ? `${since} since join` : "none since join"}`;
}

/** 同一种错误（哪一步、哪个应用、什么原因）合成一行，新的在前。 */
function errorLines(diagnostics: Diagnostics | null): string[] {
  if (!diagnostics) return [row("errors", "unread")];
  const groups: { last: Fault; first: Fault; count: number }[] = [];
  for (const fault of diagnostics.faults) {
    const same = groups.find(
      ({ last }) =>
        last.area === fault.area &&
        last.tool === fault.tool &&
        codesOf(last) === codesOf(fault),
    );
    if (same) {
      same.last = fault;
      same.count += 1;
    } else groups.push({ last: fault, first: fault, count: 1 });
  }
  if (!groups.length) return [row("errors", "none")];
  groups.sort((a, b) => b.last.atEpochMs - a.last.atEpochMs);
  return [
    `errors (${diagnostics.faults.length} recent → ${groups.length} kinds)`,
    ...groups
      .slice(0, MAX_ERROR_KINDS)
      .map(
        ({ last, first, count }) =>
          `  ${day(last.atEpochMs)} ${last.area} ${last.tool || "-"} ${codesOf(last)}${
            count > 1 ? ` ×${count} (since ${day(first.atEpochMs)})` : ""
          }`,
      ),
    ...(groups.length > MAX_ERROR_KINDS
      ? [`  … +${groups.length - MAX_ERROR_KINDS} older kinds`]
      : []),
  ];
}

function logLines(diagnostics: Diagnostics | null): string[] {
  if (!diagnostics) return [row("log", "unread")];
  const { warnings, previousSession } = diagnostics;
  if (!warnings.length) return [row("log", "no warnings this session")];
  const total = (level: string) =>
    warnings
      .filter((warning) => warning.level === level)
      .reduce((sum, warning) => sum + warning.count, 0);
  return [
    `log (${previousSession ? "previous session" : "this session"}: ${total("warn")} warn, ${total("error")} error → ${warnings.length} kinds)`,
    ...warnings.map(warningLine),
  ];
}
