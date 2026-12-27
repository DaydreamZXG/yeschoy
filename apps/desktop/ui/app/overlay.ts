import type { ActivationToolId } from "../domain/configuration/activation";
import type { Joined } from "../domain/configuration/joined";

/** 右边滑出的那一格。 */
export type Panel = "image" | "ledger" | "news" | "settings" | "feedback";

/**
 * 首页上叠着的东西：连接站点、接入、登场是整屏的纸，名片和三个面板是同一格抽屉。
 * 叠放的规矩写在 `reduce` 里，不再靠每个按钮自己记着先收谁：
 *
 * - 抽屉只有一格：名片和面板互相顶掉，不会两个同时开着。
 * - 连接站点、接入一打开，抽屉就收起；连接站点打开时接入收起。
 * - 登场是接入的结果：接好之后接入收起、换成登场；返回首页只收登场。
 */
export interface Overlay {
  connect: boolean;
  card: boolean;
  panel: Panel | null;
  join: { app?: ActivationToolId } | null;
  joined: Joined | null;
  /** 登场那一屏「帮你打开」没打开成。下一次接好会清掉。 */
  openFailed: boolean;
}

export const CLOSED: Overlay = {
  connect: false,
  card: false,
  panel: null,
  join: null,
  joined: null,
  openFailed: false,
};

export type OverlayAction =
  | { type: "connect" }
  | { type: "connectClosed" }
  | { type: "card"; open: boolean }
  | { type: "panel"; panel: Panel }
  /** 收起抽屉（名片和面板）。 */
  | { type: "home" }
  | { type: "setup"; app?: ActivationToolId }
  | { type: "joinClosed" }
  | { type: "joined"; joined: Joined }
  /** 登场那一屏试着打开应用之后：换上带结果的那份。 */
  | { type: "opened"; joined: Joined; failed: boolean }
  | { type: "revealLeft" };

export function reduce(state: Overlay, action: OverlayAction): Overlay {
  switch (action.type) {
    case "connect":
      return { ...state, connect: true, join: null, card: false, panel: null };
    case "connectClosed":
      return { ...state, connect: false };
    case "card":
      return action.open
        ? { ...state, card: true, panel: null }
        : { ...state, card: false };
    case "panel":
      return { ...state, panel: action.panel, card: false };
    case "home":
      return { ...state, card: false, panel: null };
    case "setup":
      return { ...state, join: { app: action.app }, card: false, panel: null };
    case "joinClosed":
      return { ...state, join: null };
    case "joined":
      return { ...state, join: null, joined: action.joined, openFailed: false };
    case "opened":
      return { ...state, joined: action.joined, openFailed: action.failed };
    case "revealLeft":
      return { ...state, joined: null };
  }
}

/**
 * 盖住首页的程度：`covered` 是首页不再接键盘和点击（Stage 的 `quiet`），
 * `drawer` 是只有抽屉开着、首页其余部分让位但抽屉里的人还能点。
 * `card` 是「名片开着而且有型号可看」，由调用方算好传进来；
 * `trusting` 是正在问「信任这个站点吗」。
 */
export function coverage(
  state: Overlay,
  more: {
    booting: boolean;
    card: boolean;
    trusting: boolean;
    mandatoryUpdate?: boolean;
  },
): { covered: boolean; drawer: boolean } {
  const sheet =
    state.connect ||
    !!state.join ||
    !!state.joined ||
    more.trusting ||
    !!more.mandatoryUpdate;
  return {
    covered: more.booting || sheet || more.card || state.panel !== null,
    drawer: (more.card || state.panel !== null) && !more.booting && !sheet,
  };
}
