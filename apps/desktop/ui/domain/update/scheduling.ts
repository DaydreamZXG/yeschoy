import type { UpdatePhase } from "./contract";

const FOREGROUND_CHECK_MIN_INTERVAL_MS = 5 * 60_000;
export const PERIODIC_CHECK_INTERVAL_MS = 4 * 60 * 60_000;

const RECHECK_BEFORE_INSTALL_REASONS = new Set([
  "update_not_checked",
  "stale_version",
  "install_failed_restarted",
]);

export function canStartInstall(phase: UpdatePhase, availableVersion: string) {
  return phase === "available" && availableVersion.length > 0;
}

export function canRetryInstall(
  phase: UpdatePhase,
  availableVersion: string,
  reasonCode: string,
) {
  if (availableVersion.length === 0) return false;
  if (phase === "available") return true;
  return phase === "failed" && !RECHECK_BEFORE_INSTALL_REASONS.has(reasonCode);
}

export function shouldCheckAfterReturning(
  visibility: DocumentVisibilityState,
  now: number,
  lastCheckStartedAt: number,
) {
  return (
    visibility === "visible" &&
    now - lastCheckStartedAt >= FOREGROUND_CHECK_MIN_INTERVAL_MS
  );
}
