import { decodeUpdateProjection, type UpdateProjection } from "./contract";
import { invoke } from "../../platform/ipc/invoke";

type UpdateAction = "check" | "install";

export async function runNativeUpdate(
  requestId: string,
  action: UpdateAction,
  expectedVersion = "",
): Promise<UpdateProjection> {
  const raw = await invoke<unknown>("update_manage", {
    request: { requestId, action, expectedVersion },
  });
  const projection = decodeUpdateProjection(raw, requestId);
  if (!projection) throw new Error("invalid_update_projection");
  return projection;
}
