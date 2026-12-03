/**
 * 「改回原样」做完之后该说哪一句。设置里和接入里说的是同一件事，用同一套话。
 */
import type {
  ConnectionResponse,
  ToolConnection,
} from "../configuration/connections";

export type UndoKey =
  | "restored"
  | "restoredKept"
  | "restoredLive"
  | "restoredKeptLive"
  | "restoredKeyPending"
  | "removed"
  | "restoreFailed"
  | "restoreError";

/** 这些应用自己会重读设置文件，改回去马上生效，不用叫人重开。 */
const LIVE = new Set(["zcode"]);

export function undoKey(
  result: Pick<ConnectionResponse, "status" | "reasonCode">,
  restoreMode: ToolConnection["restoreMode"],
  toolId?: string,
): UndoKey {
  const live = toolId !== undefined && LIVE.has(toolId);
  if (result.status === "recovery_failed") return "restoreFailed";
  if (result.reasonCode === "local_settings_restored_token_cleanup_pending")
    return "restoredKeyPending";
  if (result.status === "restored_with_changes")
    return live ? "restoredKeptLive" : "restoredKept";
  if (restoreMode !== "original") return "removed";
  return live ? "restoredLive" : "restored";
}

/** 没改成的那两种：角色要着急，按钮给「再试一次」。 */
export const undoFailed = (key: UndoKey) =>
  key === "restoreFailed" || key === "restoreError";
