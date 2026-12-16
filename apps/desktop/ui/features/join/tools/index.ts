import type { ComponentType } from "react";
import type { ActivationToolId } from "../../../domain/configuration/activation";
import { CURSORPP_EXTRAS } from "./cursorpp";
import { WORKBUDDY_EXTRAS } from "./workbuddy";

export interface JoinToolConsentProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  installing?: boolean;
}

/** 少数应用在接入界面里的专属规则；其余应用一律走默认行为。 */
export interface JoinToolExtras {
  absentNeed?: "cursorpp";
  noManualLocation?: boolean;
  noInstallGuide?: boolean;
  appendOnlyCatalog?: boolean;
  requiresConsent?: boolean;
  Consent?: ComponentType<JoinToolConsentProps>;
  /** 没装时接在「没找到」那句后面的说明，比如自己装的步骤。 */
  AbsentGuide?: ComponentType;
}

const DEFAULT_EXTRAS: JoinToolExtras = {};

const BY_TOOL: Partial<Record<ActivationToolId, JoinToolExtras>> = {
  cursorpp: CURSORPP_EXTRAS,
  workbuddy: WORKBUDDY_EXTRAS,
};

export function joinToolExtras(toolId: ActivationToolId): JoinToolExtras {
  return BY_TOOL[toolId] ?? DEFAULT_EXTRAS;
}
