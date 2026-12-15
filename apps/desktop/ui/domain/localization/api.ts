import {
  hasExactKeys,
  isReasonCode,
  isRecord,
} from "../../platform/ipc/contract";
import { invoke } from "../../platform/ipc/invoke";
import { nextRequestId } from "../../platform/ipc/requestId";

export const LOCALIZATION_EVENT = "yeschoy://l10n-progress";

export const LOCALIZATION_TOOL_IDS = [
  "claude_desktop",
  "codex_desktop",
] as const;
export type LocalizationToolId = (typeof LOCALIZATION_TOOL_IDS)[number];

export const LOCALIZATION_PHASES = [
  "idle",
  "checking",
  "downloading",
  "verifying",
  "patching",
  "restoring",
  "done",
  "cancelled",
  "failed",
] as const;
export type LocalizationPhase = (typeof LOCALIZATION_PHASES)[number];

export const LOCALIZATION_TOOL_STATES = [
  "not_installed",
  "unsupported",
  "not_localized",
  "localized",
  "needs_reapply",
] as const;
export type LocalizationToolState = (typeof LOCALIZATION_TOOL_STATES)[number];

export type LocalizationAppliedMode = "none" | "full" | "locale_only";
export type LocalizationSource = "none" | "gitee" | "github" | "cache";
export type LocalizationAction =
  | "inspect"
  | "check_updates"
  | "apply"
  | "restore"
  | "cancel";

export interface ToolLocalizationStatus {
  toolId: LocalizationToolId;
  installed: boolean;
  supported: boolean;
  appVersion: string;
  state: LocalizationToolState;
  appliedMode: LocalizationAppliedMode;
  appliedPackVersion: string;
  availablePackVersion: string;
  canRestore: boolean;
}

export interface LocalizationProjection {
  schemaVersion: 1;
  requestId: string;
  phase: LocalizationPhase;
  activeToolId: "" | LocalizationToolId;
  downloadedBytes: number;
  totalBytes: number;
  canCancel: boolean;
  source: LocalizationSource;
  reasonCode: string;
  tools: ToolLocalizationStatus[];
}

const PROJECTION_KEYS = [
  "schemaVersion",
  "requestId",
  "phase",
  "activeToolId",
  "downloadedBytes",
  "totalBytes",
  "canCancel",
  "source",
  "reasonCode",
  "tools",
] as const;

const TOOL_KEYS = [
  "toolId",
  "installed",
  "supported",
  "appVersion",
  "state",
  "appliedMode",
  "appliedPackVersion",
  "availablePackVersion",
  "canRestore",
] as const;

const MAX_PACK_BYTES = 64 * 1024 * 1024;
const VERSION_RE = /^[A-Za-z0-9._-]{0,40}$/;

const oneOf = (value: unknown, choices: readonly string[]) =>
  typeof value === "string" && choices.includes(value);

function decodeToolStatus(value: unknown): ToolLocalizationStatus | null {
  if (!isRecord(value) || !hasExactKeys(value, TOOL_KEYS)) return null;
  if (
    !oneOf(value.toolId, LOCALIZATION_TOOL_IDS) ||
    typeof value.installed !== "boolean" ||
    typeof value.supported !== "boolean" ||
    typeof value.appVersion !== "string" ||
    !VERSION_RE.test(value.appVersion) ||
    !oneOf(value.state, LOCALIZATION_TOOL_STATES) ||
    !oneOf(value.appliedMode, ["none", "full", "locale_only"]) ||
    typeof value.appliedPackVersion !== "string" ||
    !VERSION_RE.test(value.appliedPackVersion) ||
    typeof value.availablePackVersion !== "string" ||
    !VERSION_RE.test(value.availablePackVersion) ||
    typeof value.canRestore !== "boolean"
  ) {
    return null;
  }
  return value as unknown as ToolLocalizationStatus;
}

export function decodeLocalization(
  value: unknown,
  expectedRequestId?: string,
): LocalizationProjection | null {
  if (!isRecord(value) || !hasExactKeys(value, PROJECTION_KEYS)) return null;
  if (
    value.schemaVersion !== 1 ||
    typeof value.requestId !== "string" ||
    value.requestId.length === 0 ||
    value.requestId.length > 80 ||
    (expectedRequestId !== undefined &&
      value.requestId !== expectedRequestId) ||
    !oneOf(value.phase, LOCALIZATION_PHASES) ||
    !(
      value.activeToolId === "" ||
      oneOf(value.activeToolId, LOCALIZATION_TOOL_IDS)
    ) ||
    !oneOf(value.source, ["none", "gitee", "github", "cache"]) ||
    !isReasonCode(value.reasonCode) ||
    typeof value.canCancel !== "boolean" ||
    !Array.isArray(value.tools) ||
    value.tools.length > 8
  ) {
    return null;
  }
  const downloaded = value.downloadedBytes;
  const total = value.totalBytes;
  if (
    typeof downloaded !== "number" ||
    typeof total !== "number" ||
    !Number.isSafeInteger(downloaded) ||
    !Number.isSafeInteger(total) ||
    downloaded < 0 ||
    total < 0 ||
    downloaded > MAX_PACK_BYTES ||
    total > MAX_PACK_BYTES ||
    (total > 0 && downloaded > total)
  ) {
    return null;
  }
  const tools: ToolLocalizationStatus[] = [];
  for (const item of value.tools) {
    const decoded = decodeToolStatus(item);
    if (!decoded) return null;
    tools.push(decoded);
  }
  return {
    ...(value as unknown as Omit<LocalizationProjection, "tools">),
    tools,
  };
}

export function isLocalizationToolId(
  toolId: string,
): toolId is LocalizationToolId {
  return (LOCALIZATION_TOOL_IDS as readonly string[]).includes(toolId);
}

export function localizationBusy(
  projection: LocalizationProjection | null,
): boolean {
  return (
    !!projection &&
    ["checking", "downloading", "verifying", "patching", "restoring"].includes(
      projection.phase,
    )
  );
}

export async function localizationAction(
  action: LocalizationAction,
  toolId: "" | LocalizationToolId = "",
  locale = "zh-CN",
): Promise<LocalizationProjection> {
  const requestId = nextRequestId("l10n");
  const raw = await invoke<unknown>("localization_manage", {
    request: {
      requestId,
      action,
      toolId,
      locale,
    },
  });
  const decoded = decodeLocalization(raw, requestId);
  if (!decoded) throw new Error("invalid_localization_projection");
  return decoded;
}
