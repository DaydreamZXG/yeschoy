/**
 * 线路 ID：内置的两条线路，加上用户自己连的站点（浏览器授权的、粘贴密钥的）。
 * 属于「账户」这一侧：会话、偏好、接入协议都拿它当键，所以放在 account/，
 * configuration/ 可以 import 它，反过来不行（`importDirection.test.ts` 守着）。
 */

/** 内置的两条线路。 */
export type CatalogLineId = "mainland_optimized" | "global_accelerated";

export const STATION_CONNECT_LINE_PREFIX = "station_connect:";

export type StationConnectLineId =
  `${typeof STATION_CONNECT_LINE_PREFIX}${string}`;

/** A station the user connected by pasting its address and an API key. */
export const STATION_KEY_LINE_PREFIX = "station_key:";

export type StationKeyLineId = `${typeof STATION_KEY_LINE_PREFIX}${string}`;

/** Catalog lines plus station sessions (account inspect / activation). */
export type AccountLineId =
  | CatalogLineId
  | StationConnectLineId
  | StationKeyLineId;

export function isStationKeyLineId(lineId: string): lineId is StationKeyLineId {
  return lineId.startsWith(STATION_KEY_LINE_PREFIX);
}

export function isStationConnectLineId(
  lineId: string,
): lineId is StationConnectLineId {
  return lineId.startsWith(STATION_CONNECT_LINE_PREFIX);
}

export function isAccountLineId(lineId: string): lineId is AccountLineId {
  return (
    lineId === "mainland_optimized" ||
    lineId === "global_accelerated" ||
    isStationConnectLineId(lineId) ||
    isStationKeyLineId(lineId)
  );
}
