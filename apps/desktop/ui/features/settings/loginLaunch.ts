import { hasExactKeys, isRecord } from "../../platform/ipc/contract";

/**
 * 原生回的「开机自动启动」状态，形状是 `{ enabled: boolean }`。
 * 认不出来就是 `null`：界面当作不知道，开关先不让拨，不猜它是开是关。
 */
export function decodeLoginLaunch(value: unknown): boolean | null {
  return isRecord(value) &&
    hasExactKeys(value, ["enabled"]) &&
    typeof value.enabled === "boolean"
    ? value.enabled
    : null;
}
