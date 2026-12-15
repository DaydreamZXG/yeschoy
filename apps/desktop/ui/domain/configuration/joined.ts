import type { RosterId } from "../roster/roster";
import type { ActivationToolId } from "./activation";

export interface Joined {
  toolId: ActivationToolId;
  who: RosterId;
  modelId: string;
  /** 应用有没有替用户打开。没打开时照实说，不说成「已经在用了」。 */
  opened: boolean;
  /** 打开的是终端窗口，不是应用窗口。 */
  terminal: boolean;
  /** 没能替用户打开时，后端说得出的具体原因。 */
  why?: string;
  /** 名单里这次没接上的型号（站点没让用）。有就要告诉用户，不能当作全成了。 */
  skipped: string[];
}
