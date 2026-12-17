/**
 * 界面上没办成的事，以及给开发看的诊断数据。
 *
 * 错误只记在原生日志这一处（`diagnostics_fault_record` 写一行 `ui_fault …`）：重启
 * 以后还在，和后端走到哪一步落在同一条时间线上。这里只传固定的词、版本号和型号名，
 * 不传网址、路径、账户和密钥，原生侧也只认这些。读回来的日志原生侧已经脱敏、合并过。
 */
import { invoke } from "../ipc/invoke";
import { hasExactKeys, isReasonCode, isRecord } from "../ipc/contract";

export const FAULT_AREAS = [
  "join",
  "install",
  "restore",
  "connect",
  "account",
  "update",
  "purge",
  "autostart",
  "feedback",
] as const;
export type FaultArea = (typeof FAULT_AREAS)[number];

export interface FaultInput {
  area: FaultArea;
  /** 最具体的那个原因码；不像原因码的（比如异常的原文）记成 `unknown_error`。 */
  code: string;
  status?: string;
  tool?: string;
  /** 出错时这个应用的版本。 */
  version?: string;
  model?: string;
  group?: string;
  /** 连的是哪种站，见 `domain/diagnostics/station.ts`。 */
  line?: string;
}

export interface Fault extends Required<Omit<FaultInput, "area">> {
  area: string;
  atEpochMs: number;
}

export interface LogLine {
  atEpochMs: number;
  level: "info" | "warn" | "error";
  text: string;
}

/** 刚报的错误：日志里它前面那几行要等原生侧回话，复制时才用得上。 */
export interface ReportedFault extends Fault {
  context: Promise<LogLine[]>;
}

export interface Warning {
  firstAtEpochMs: number;
  lastAtEpochMs: number;
  count: number;
  level: LogLine["level"];
  text: string;
}

export interface Client {
  version: string;
  distribution: string;
  /** community、official、partner，或者没有更新的原因码。 */
  updateChannel: string;
  os: string;
  osVersion: string;
  arch: string;
  proxy: boolean;
}

export interface Diagnostics {
  client: Client;
  faults: Fault[];
  warnings: Warning[];
  previousSession: boolean;
}

const OPTIONAL = [
  "status",
  "tool",
  "version",
  "model",
  "group",
  "line",
] as const;
const LEVELS = ["info", "warn", "error"] as const;

const text = (value: unknown, max: number): value is string =>
  typeof value === "string" &&
  value.length <= max &&
  !/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/u.test(value);

const count = (value: unknown): value is number =>
  Number.isSafeInteger(value) && (value as number) >= 0;

const isLevel = (value: unknown): value is LogLine["level"] =>
  LEVELS.includes(value as LogLine["level"]);

/** 记下一个错误。立刻返回，界面马上能显示错误码；记不进日志也不耽误界面。 */
export function reportFault(input: FaultInput): ReportedFault {
  const fault: Fault = {
    area: input.area,
    code: isReasonCode(input.code) ? input.code : "unknown_error",
    status: input.status ?? "",
    tool: input.tool ?? "",
    version: input.version ?? "",
    model: input.model ?? "",
    group: input.group ?? "",
    line: input.line ?? "",
    atEpochMs: Date.now(),
  };
  // 空的几项不传；时间由原生侧按写日志的那一刻记。
  const sent = Object.fromEntries(
    Object.entries(fault).filter(
      ([key, value]) => key !== "atEpochMs" && value !== "",
    ),
  );
  // 包一层：原生侧同步抛错、或者回的不是 Promise，都只当没带回日志。
  const context = Promise.resolve()
    .then(() => invoke<unknown>("diagnostics_fault_record", { fault: sent }))
    .then((value) =>
      Array.isArray(value) ? value.flatMap((line) => decodeLine(line)) : [],
    )
    .catch(() => []);
  return { ...fault, context };
}

/** 诊断数据；原生侧够不着或者回的不像样时是 `null`。 */
export async function readDiagnostics(): Promise<Diagnostics | null> {
  try {
    return decodeDiagnostics(await invoke<unknown>("diagnostics_report_read"));
  } catch {
    return null;
  }
}

function decodeLine(value: unknown): LogLine[] {
  return isRecord(value) &&
    hasExactKeys(value, ["atEpochMs", "level", "text"]) &&
    count(value.atEpochMs) &&
    isLevel(value.level) &&
    text(value.text, 400)
    ? [value as unknown as LogLine]
    : [];
}

function decodeFault(value: unknown): Fault[] {
  return isRecord(value) &&
    hasExactKeys(value, ["area", "code", ...OPTIONAL, "atEpochMs"]) &&
    isReasonCode(value.area) &&
    isReasonCode(value.code) &&
    OPTIONAL.every((key) => text(value[key], 128)) &&
    count(value.atEpochMs)
    ? [value as unknown as Fault]
    : [];
}

function decodeWarning(value: unknown): Warning[] {
  return isRecord(value) &&
    hasExactKeys(value, [
      "firstAtEpochMs",
      "lastAtEpochMs",
      "count",
      "level",
      "text",
    ]) &&
    count(value.firstAtEpochMs) &&
    count(value.lastAtEpochMs) &&
    count(value.count) &&
    isLevel(value.level) &&
    text(value.text, 400)
    ? [value as unknown as Warning]
    : [];
}

function decodeClient(value: unknown): Client | null {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "version",
      "distribution",
      "updateChannel",
      "os",
      "osVersion",
      "arch",
      "proxy",
    ]) ||
    !["version", "distribution", "updateChannel", "os", "osVersion", "arch"]
      .map((key) => value[key])
      .every((field) => text(field, 80)) ||
    typeof value.proxy !== "boolean"
  )
    return null;
  return value as unknown as Client;
}

/** 一条日志、一个错误不像样只丢那一条：排障时少看一行，好过整份都看不到。 */
export function decodeDiagnostics(value: unknown): Diagnostics | null {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "schemaVersion",
      "client",
      "faults",
      "warnings",
      "previousSession",
    ]) ||
    value.schemaVersion !== 1 ||
    !Array.isArray(value.faults) ||
    !Array.isArray(value.warnings) ||
    typeof value.previousSession !== "boolean"
  )
    return null;
  const client = decodeClient(value.client);
  return client
    ? {
        client,
        faults: value.faults.flatMap(decodeFault),
        warnings: value.warnings.flatMap(decodeWarning),
        previousSession: value.previousSession,
      }
    : null;
}
