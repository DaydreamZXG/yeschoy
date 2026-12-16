import { catalogLineFromSnapshot } from "../account/accountLinePreference";
import { characterOfModel, type RosterId } from "../roster/roster";
import type { ToolConnection } from "./connections";

/** 真的接好了、能用的。设置被别的工具改过、或者上次没做完的，不算。 */
export const isConnected = (state: ToolConnection["state"] | undefined) =>
  state === "connected" || state === "legacy";

const sameStation = (line: string) => catalogLineFromSnapshot(line) ?? line;

/**
 * 这个应用接的是另一个站：换站以后它还指着原来那个，不能算在现在这个站头上。
 * 旧版本接的没记是哪个站，不猜。
 */
export const onOtherStation = (
  connection: Pick<ToolConnection, "lineId"> | undefined,
  lineId: string | undefined,
) =>
  !!connection?.lineId &&
  !!lineId &&
  sameStation(connection.lineId) !== sameStation(lineId);

/** 一个应用现在是谁在干活。没接或者认不出模型时是 null。 */
export function workerOf(
  connection: ToolConnection | undefined,
  lineId?: string,
): RosterId | null {
  if (!connection || !isConnected(connection.state) || !connection.modelId)
    return null;
  if (onOtherStation(connection, lineId)) return null;
  return characterOfModel(connection.modelId);
}

/** 一个应用里已接入的全部型号（首项是默认主用，去重）。 */
export function connectionModels(
  connection: Pick<ToolConnection, "modelId" | "models"> | undefined,
): string[] {
  if (!connection) return [];
  const all = [
    ...(connection.modelId ? [connection.modelId] : []),
    ...(connection.models ?? []).map((item) => item.modelId),
  ];
  return all.filter((id, index) => !!id && all.indexOf(id) === index);
}
