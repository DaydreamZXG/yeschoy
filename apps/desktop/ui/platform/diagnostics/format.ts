/**
 * 诊断文字的写法：给开发看的，所以一律是固定的英文代号，一行一件事，不翻译。
 * 报错处的「复制」只带这一个错误；完整的诊断在 `domain/diagnostics/report.ts`。
 */
import {
  readDiagnostics,
  type Client,
  type Fault,
  type LogLine,
  type ReportedFault,
  type Warning,
} from "./faults";

const two = (value: number) => String(value).padStart(2, "0");

/** `14:32:05` */
export const clock = (ms: number) => {
  const at = new Date(ms);
  return `${two(at.getHours())}:${two(at.getMinutes())}:${two(at.getSeconds())}`;
};

/** `12-14 14:32:05` */
export const day = (ms: number) => {
  const at = new Date(ms);
  return `${two(at.getMonth() + 1)}-${two(at.getDate())} ${clock(ms)}`;
};

/** `2026-12-14 14:32:05 +08:00` */
export const stamp = (ms: number) => {
  const offset = -new Date(ms).getTimezoneOffset();
  const sign = offset < 0 ? "-" : "+";
  const hours = two(Math.floor(Math.abs(offset) / 60));
  return `${new Date(ms).getFullYear()}-${day(ms)} ${sign}${hours}:${two(Math.abs(offset) % 60)}`;
};

const OS_NAME: Record<string, string> = {
  macos: "macOS",
  windows: "Windows",
  linux: "Linux",
};

/** `macOS 15.6 arm64` */
export const systemOf = (client: Client) =>
  [OS_NAME[client.os] ?? client.os, client.osVersion, client.arch]
    .filter(Boolean)
    .join(" ");

/** `configuration_failed/configuration_write_failed`：状态和原因码一样时只写一个。 */
export const codesOf = (fault: Pick<Fault, "status" | "code">) =>
  fault.status && fault.status !== fault.code
    ? `${fault.status}/${fault.code}`
    : fault.code;

/** `  14:32:03 INFO activation stage=prepare tool=codex_desktop` */
export const logLine = (line: LogLine) =>
  `  ${clock(line.atEpochMs)} ${line.level.toUpperCase()} ${line.text}`;

/** 合过的那一种写出次数和第一次的时间。 */
export const warningLine = (warning: Warning) =>
  `${logLine({ atEpochMs: warning.lastAtEpochMs, level: warning.level, text: warning.text })}${
    warning.count > 1
      ? ` ×${warning.count} (since ${clock(warning.firstAtEpochMs)})`
      : ""
  }`;

/**
 * 报错处「复制」拷走的那几行：谁、哪个应用出了什么错、什么时候，再加上日志里
 * 它前面同一个应用走过的几步。
 *
 *     YesChoy 0.5.8 official · macOS 15.6 arm64 · proxy on
 *     join codex_desktop 26.1203.1 → gpt-5.5 @default · builtin:mainland_optimized
 *     configuration_failed/configuration_write_failed · 2026-12-14 14:32:05 +08:00
 *       14:32:04 WARN activation stage=rollback tool=codex_desktop reason=…
 */
export async function faultText(fault: ReportedFault): Promise<string> {
  const [diagnostics, context] = await Promise.all([
    readDiagnostics(),
    fault.context,
  ]);
  const client = diagnostics?.client;
  const where = [
    fault.area,
    fault.tool,
    fault.version,
    fault.model && `→ ${fault.model}${fault.group ? ` @${fault.group}` : ""}`,
  ]
    .filter(Boolean)
    .join(" ");
  return [
    client
      ? `YesChoy ${client.version} ${client.distribution} · ${systemOf(client)} · proxy ${client.proxy ? "on" : "off"}`
      : "YesChoy (diagnostics unavailable)",
    fault.line ? `${where} · ${fault.line}` : where,
    `${codesOf(fault)} · ${stamp(fault.atEpochMs)}`,
    ...context.map(logLine),
  ].join("\n");
}
