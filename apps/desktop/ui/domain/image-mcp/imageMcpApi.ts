import { hasExactKeys, isRecord } from "../../platform/ipc/contract";
import { invoke } from "../../platform/ipc/invoke";
import { nextRequestId } from "../../platform/ipc/requestId";
import type { AccountModel } from "../account/session";
import {
  classifyImageModel,
  type ImageDetectionSource,
  type ImageProtocol,
} from "../model-profiles/profile";

export type { ImageProtocol };
export type ImageMatchSource = ImageDetectionSource | "custom";

export const IMAGE_MCP_CLIENTS = [
  "claude_code",
  "codex",
  "cursor",
  "claude_desktop",
  "opencode",
] as const;

export type ImageMcpClientId = (typeof IMAGE_MCP_CLIENTS)[number];

export interface ImageModelStatus {
  modelId: string;
  billingGroup: string;
  protocol: ImageProtocol;
}

export interface ClientMcpStatus {
  client: ImageMcpClientId;
  supported: boolean;
  detected: boolean;
  connected: boolean;
  needsRepair: boolean;
  requiresRestart: boolean;
}

export interface ImageMcpStatus {
  schemaVersion: 1;
  requestId: string;
  configured: boolean;
  lineId: string | null;
  origin: string | null;
  defaultModel: string | null;
  models: ImageModelStatus[];
  clients: ClientMcpStatus[];
}

export interface ImageMcpConfigureResult {
  schemaVersion: 1;
  requestId: string;
  status: ImageMcpStatus;
  appliedClients: ImageMcpClientId[];
  restartRequiredClients: ImageMcpClientId[];
}

export interface ImageMcpDisconnectResult {
  schemaVersion: 1;
  requestId: string;
  status: ImageMcpStatus;
  restoredClients: ImageMcpClientId[];
  preservedClients: ImageMcpClientId[];
}

export interface ImageModelSelectionInput {
  modelId: string;
  billingGroup: string;
  protocol: ImageProtocol;
  supportedEndpointTypes: string[];
}

export interface ImageModelCandidate {
  modelId: string;
  protocol: ImageProtocol;
  defaultGroup: string;
  groups: string[];
  supportedEndpointTypes: string[];
  matchSource: ImageMatchSource;
  custom?: boolean;
}

const IMAGE_PROTOCOL_SET: ReadonlySet<string> = new Set([
  "openai_images",
  "mj_async",
]);

const CLIENT_SET: ReadonlySet<string> = new Set(IMAGE_MCP_CLIENTS);

function isImageProtocol(value: unknown): value is ImageProtocol {
  return typeof value === "string" && IMAGE_PROTOCOL_SET.has(value);
}

function isImageMcpClientId(value: unknown): value is ImageMcpClientId {
  return typeof value === "string" && CLIENT_SET.has(value);
}

function decodeModelStatus(value: unknown): ImageModelStatus {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, ["modelId", "billingGroup", "protocol"]) ||
    typeof value.modelId !== "string" ||
    typeof value.billingGroup !== "string" ||
    !isImageProtocol(value.protocol)
  ) {
    throw new Error("invalid_image_mcp_response");
  }
  return {
    modelId: value.modelId,
    billingGroup: value.billingGroup,
    protocol: value.protocol,
  };
}

function decodeClientStatus(value: unknown): ClientMcpStatus {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "client",
      "supported",
      "detected",
      "connected",
      "needsRepair",
      "requiresRestart",
    ]) ||
    !isImageMcpClientId(value.client) ||
    typeof value.supported !== "boolean" ||
    typeof value.detected !== "boolean" ||
    typeof value.connected !== "boolean" ||
    typeof value.needsRepair !== "boolean" ||
    typeof value.requiresRestart !== "boolean"
  ) {
    throw new Error("invalid_image_mcp_response");
  }
  return {
    client: value.client,
    supported: value.supported,
    detected: value.detected,
    connected: value.connected,
    needsRepair: value.needsRepair,
    requiresRestart: value.requiresRestart,
  };
}

function decodeClientArray(value: unknown): ImageMcpClientId[] {
  if (!Array.isArray(value) || !value.every(isImageMcpClientId)) {
    throw new Error("invalid_image_mcp_response");
  }
  return [...value];
}

export function decodeImageMcpStatus(
  value: unknown,
  expectedRequestId: string,
): ImageMcpStatus {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "schemaVersion",
      "requestId",
      "configured",
      "lineId",
      "origin",
      "defaultModel",
      "models",
      "clients",
    ]) ||
    value.schemaVersion !== 1 ||
    value.requestId !== expectedRequestId ||
    typeof value.configured !== "boolean" ||
    !(value.lineId === null || typeof value.lineId === "string") ||
    !(value.origin === null || typeof value.origin === "string") ||
    !(value.defaultModel === null || typeof value.defaultModel === "string") ||
    !Array.isArray(value.models) ||
    !Array.isArray(value.clients)
  ) {
    throw new Error("invalid_image_mcp_response");
  }
  return {
    schemaVersion: 1,
    requestId: value.requestId,
    configured: value.configured,
    lineId: value.lineId,
    origin: value.origin,
    defaultModel: value.defaultModel,
    models: value.models.map(decodeModelStatus),
    clients: value.clients.map(decodeClientStatus),
  };
}

export function decodeImageMcpConfigureResult(
  value: unknown,
  expectedRequestId: string,
): ImageMcpConfigureResult {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "schemaVersion",
      "requestId",
      "status",
      "appliedClients",
      "restartRequiredClients",
    ]) ||
    value.schemaVersion !== 1 ||
    value.requestId !== expectedRequestId
  ) {
    throw new Error("invalid_image_mcp_response");
  }
  return {
    schemaVersion: 1,
    requestId: value.requestId,
    status: decodeImageMcpStatus(value.status, expectedRequestId),
    appliedClients: decodeClientArray(value.appliedClients),
    restartRequiredClients: decodeClientArray(value.restartRequiredClients),
  };
}

export function decodeImageMcpDisconnectResult(
  value: unknown,
  expectedRequestId: string,
): ImageMcpDisconnectResult {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "schemaVersion",
      "requestId",
      "status",
      "restoredClients",
      "preservedClients",
    ]) ||
    value.schemaVersion !== 1 ||
    value.requestId !== expectedRequestId
  ) {
    throw new Error("invalid_image_mcp_response");
  }
  return {
    schemaVersion: 1,
    requestId: value.requestId,
    status: decodeImageMcpStatus(value.status, expectedRequestId),
    restoredClients: decodeClientArray(value.restoredClients),
    preservedClients: decodeClientArray(value.preservedClients),
  };
}

export async function readImageMcpStatus(): Promise<ImageMcpStatus> {
  const requestId = nextRequestId("img_status");
  const raw = await invoke<unknown>("image_mcp_status_get", {
    request: { requestId },
  });
  return decodeImageMcpStatus(raw, requestId);
}

export async function configureImageMcp(params: {
  lineId: string;
  defaultModel: string;
  models: ImageModelSelectionInput[];
  clients: ImageMcpClientId[];
}): Promise<ImageMcpConfigureResult> {
  const requestId = nextRequestId("img_cfg");
  const raw = await invoke<unknown>("image_mcp_configure", {
    request: {
      requestId,
      lineId: params.lineId,
      defaultModel: params.defaultModel,
      models: params.models,
      clients: params.clients,
    },
  });
  return decodeImageMcpConfigureResult(raw, requestId);
}

export async function disconnectImageMcp(
  client: ImageMcpClientId | null = null,
): Promise<ImageMcpDisconnectResult> {
  const requestId = nextRequestId("img_disc");
  const raw = await invoke<unknown>("image_mcp_disconnect", {
    request: { requestId, client },
  });
  return decodeImageMcpDisconnectResult(raw, requestId);
}

/** 从当前已登录站点的模型列表里筛出全部生图模型，并整理默认计费分组、协议与识别来源。 */
export function buildImageModelCandidates(
  accountModels: readonly AccountModel[],
): ImageModelCandidate[] {
  const seen = new Set<string>();
  const out: ImageModelCandidate[] = [];
  for (const model of accountModels) {
    const classified = classifyImageModel(
      model.id,
      model.supportedEndpointTypes,
    );
    if (!classified.isImage || !classified.source) {
      continue;
    }
    if (seen.has(model.id)) continue;
    seen.add(model.id);
    const nonEmptyGroups =
      model.billing?.groups?.filter((g) => g.id.trim().length > 0) ?? [];
    const nonAppOnly = nonEmptyGroups
      .filter((g) => !g.plan?.appOnly)
      .map((g) => g.id);
    const groups =
      nonAppOnly.length > 0 ? nonAppOnly : nonEmptyGroups.map((g) => g.id);
    const uniqueGroups = groups.length > 0 ? [...new Set(groups)] : ["default"];
    const endpoints = model.supportedEndpointTypes ?? [];
    out.push({
      modelId: model.id,
      protocol: classified.protocol,
      defaultGroup: uniqueGroups[0],
      groups: uniqueGroups,
      supportedEndpointTypes: [...endpoints],
      matchSource: classified.source,
    });
  }
  return out;
}

export interface AutoImageMcpInput {
  defaultModel: string;
  models: ImageModelSelectionInput[];
}

const AUTO_IMAGE_MCP_TOOLS: ReadonlySet<string> = new Set([
  "codex_desktop",
  "claude_code",
]);

/** 仅 Codex 与 Claude Code 在一键接入时默认顺带注入生图 MCP。 */
export function supportsAutoImageMcp(toolId: string): boolean {
  return AUTO_IMAGE_MCP_TOOLS.has(toolId);
}

/**
 * 为一键接入挑选默认生图模型：只采用当前站点确实配了可用计费分组（非空、非仅限
 * 客户端专属）的生图模型。站点没有任何可用生图模型分组时返回 `null`，不注入。
 */
export function buildAutoImageMcpInput(
  accountModels: readonly AccountModel[],
  maxModels = 4,
): AutoImageMcpInput | null {
  const seen = new Set<string>();
  const models: ImageModelSelectionInput[] = [];
  for (const model of accountModels) {
    const classified = classifyImageModel(
      model.id,
      model.supportedEndpointTypes,
    );
    if (!classified.isImage || !classified.source) continue;
    if (seen.has(model.id)) continue;
    const validGroups =
      model.billing?.groups
        ?.filter((g) => g.id.trim().length > 0 && !g.plan?.appOnly)
        .map((g) => g.id) ?? [];
    if (validGroups.length === 0) continue;
    seen.add(model.id);
    models.push({
      modelId: model.id,
      billingGroup: validGroups[0],
      protocol: classified.protocol,
      supportedEndpointTypes: [...(model.supportedEndpointTypes ?? [])],
    });
    if (models.length >= maxModels) break;
  }
  if (models.length === 0) return null;
  return {
    defaultModel: models[0].modelId,
    models,
  };
}
