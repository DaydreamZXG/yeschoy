import claudeIcon from "../../assets/icons/official-claude.png";
import clineIcon from "../../assets/icons/official-cline.png";
import hermesIcon from "../../assets/icons/official-hermes.png";
import openclawIcon from "../../assets/icons/official-openclaw.png";
import codexIcon from "../../assets/icons/official-codex.png";
import piIcon from "../../assets/icons/official-pi.svg";
import dshIcon from "../../assets/icons/official-dsh.svg";
import opencodeIcon from "../../assets/icons/official-opencode.svg";
import workbuddyIcon from "../../assets/icons/official-workbuddy.svg";
import cursorppIcon from "../../assets/icons/cursorpp.svg";
import zcodeIcon from "../../assets/icons/official-zcode.png";
import type { ActivationToolId } from "../configuration/activation";
import { TOOL_REGISTRY } from "../configuration/toolRegistry.generated";

export interface WorkbenchApp {
  id: ActivationToolId;
  name: string;
  icon?: string;
  mark?: string;
  /** 常用的默认露在外面；不常用的收在「还有几个」里。 */
  common: boolean;
}

/** 图标与工具 ID 穷尽映射：新增应用时 TypeScript 会要求补齐这里。 */
const TOOL_ICONS: Record<ActivationToolId, string> = {
  claude_code: claudeIcon,
  claude_desktop: claudeIcon,
  codex_desktop: codexIcon,
  pi: piIcon,
  opencode: opencodeIcon,
  dsh_web: dshIcon,
  workbuddy: workbuddyIcon,
  dsh_desktop: dshIcon,
  cline: clineIcon,
  hermes: hermesIcon,
  openclaw: openclawIcon,
  cursorpp: cursorppIcon,
  zcode: zcodeIcon,
};

/** 常用应用的界面展示顺序；其余应用按注册表顺序排在后面并收进「还有几个」。 */
const COMMON_ORDER: readonly ActivationToolId[] = [
  "claude_desktop",
  "codex_desktop",
  "dsh_desktop",
  "pi",
  "claude_code",
  "cursorpp",
  "workbuddy",
  "opencode",
];

function entryToApp(
  entry: (typeof TOOL_REGISTRY)[number],
): WorkbenchApp & { icon: string } {
  return {
    id: entry.id,
    name: entry.displayName,
    icon: TOOL_ICONS[entry.id],
    common: COMMON_ORDER.includes(entry.id),
  };
}

/**
 * 工具清单唯一展示源（PRD §3.2 定案），ID、展示名与退役状态全部派生自
 * `TOOL_REGISTRY`（`pnpm gen:registry`）。
 */
export const WORKBENCH_APPS: WorkbenchApp[] = TOOL_REGISTRY.filter(
  (entry) => entry.acceptsNew,
)
  .map(entryToApp)
  .sort((a, b) => {
    const ai = COMMON_ORDER.indexOf(a.id);
    const bi = COMMON_ORDER.indexOf(b.id);
    if (ai >= 0 && bi >= 0) return ai - bi;
    if (ai >= 0) return -1;
    if (bi >= 0) return 1;
    return 0;
  });

/** 「即将支持」的应用：仅展示，无适配器、无接入入口（PRD §3.2）。 */
export const COMING_SOON_APPS: {
  id: string;
  name: string;
  icon?: string;
  mark?: string;
}[] = [];

/** 界面上的应用名。少数名字要带小白话说明，走 i18n，避免源码里写死中文。 */
export function appDisplayName(
  appId: string,
  fallback: string,
  t: (key: string) => string,
): string {
  if (appId === "codex_desktop") return t("workbench.appNameCodex");
  return fallback;
}

/**
 * 不再让人新接的应用（由注册表的 `acceptsNew: false` 派生）：
 * 名单里不列它，也不能新接；以前接过的照样露在首页，能「放回去」。
 */
export const RETIRED_APPS: readonly (WorkbenchApp & { icon: string })[] =
  TOOL_REGISTRY.filter((entry) => !entry.acceptsNew).map(entryToApp);

export function isRetiredApp(appId: string): boolean {
  return RETIRED_APPS.some((app) => app.id === appId);
}

/** 按 id 找应用，退役的也找得到：已经接过的还要显示名字。 */
export function findApp(appId: string) {
  return [...WORKBENCH_APPS, ...RETIRED_APPS].find((app) => app.id === appId);
}

/** 首页放得下的那几个：接过的排前面，然后是常用的，同一档里保持名单顺序。 */
export function appsForHome(linked: readonly string[], limit: number) {
  const apps = [
    ...WORKBENCH_APPS,
    ...RETIRED_APPS.filter((app) => linked.includes(app.id)),
  ];
  const rank = (app: (typeof apps)[number]) =>
    (linked.includes(app.id) ? 2 : 0) + (app.common ? 1 : 0);
  return apps.sort((a, b) => rank(b) - rank(a)).slice(0, limit);
}
