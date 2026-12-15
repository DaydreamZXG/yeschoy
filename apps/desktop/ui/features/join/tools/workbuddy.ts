import type { JoinToolExtras } from "./index";

/** WorkBuddy 的型号目录只加不删：已经接进去的型号不给去掉，免得留下用不了的型号。 */
export const WORKBUDDY_EXTRAS: JoinToolExtras = {
  appendOnlyCatalog: true,
};
