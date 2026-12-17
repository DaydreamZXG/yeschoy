/**
 * 应用内提交 Bug 反馈或体验建议：通过原生命令发给反馈中转，由中转开成 GitHub issue。
 */
import {
  hasExactKeys,
  isReasonCode,
  isRecord,
} from "../../platform/ipc/contract";
import { invoke } from "../../platform/ipc/invoke";
import { nextRequestId } from "../../platform/ipc/requestId";

export const FEEDBACK_KINDS = ["bug", "experience"] as const;
export type FeedbackKind = (typeof FEEDBACK_KINDS)[number];

/** 与反馈中转（deploy/feedback-worker/src/index.js）对齐的字符上限。 */
export const FEEDBACK_LIMITS = {
  title: 120,
  body: 4000,
  contact: 120,
} as const;

export interface FeedbackDraft {
  kind: FeedbackKind;
  title: string;
  body: string;
  contact?: string;
  diagnostics?: string;
}

export interface FeedbackReceipt {
  issueNumber: number;
}

export function decodeFeedbackReceipt(
  value: unknown,
  expectedRequestId: string,
): FeedbackReceipt {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, ["schemaVersion", "requestId", "issueNumber"]) ||
    value.schemaVersion !== 1 ||
    value.requestId !== expectedRequestId ||
    typeof value.issueNumber !== "number" ||
    !Number.isSafeInteger(value.issueNumber) ||
    value.issueNumber <= 0
  ) {
    throw "feedback_bad_response";
  }
  return { issueNumber: value.issueNumber };
}

export async function submitFeedback(
  draft: FeedbackDraft,
): Promise<FeedbackReceipt> {
  const requestId = nextRequestId("feedback");
  const contact = draft.contact?.trim();
  const diagnostics = draft.diagnostics?.trim();
  const request = {
    schemaVersion: 1 as const,
    requestId,
    kind: draft.kind,
    title: draft.title.trim(),
    body: draft.body.trim(),
    ...(diagnostics ? { diagnostics } : {}),
    ...(contact ? { contact } : {}),
  };
  let raw: unknown;
  try {
    raw = await invoke<unknown>("feedback_submit", { request });
  } catch (error) {
    throw isReasonCode(error) ? error : "unknown_error";
  }
  return decodeFeedbackReceipt(raw, requestId);
}
