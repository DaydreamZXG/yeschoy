/**
 * 界面外观：深色、浅色，或者跟着系统走。
 *
 * 和语言偏好（`platform/i18n/language.ts`）一样只记在这台电脑上，存储坏了也不挡界面：
 * 读不到、读到不认识的值，都当深色——深色是一直以来的样子，老用户升级后什么都不变。
 *
 * 算出来的那一种写在 `<html data-theme>` 上，样式表按它换颜色（`styles/light.css`）。
 * 原生侧按同一个答案给窗口涂底色并记下来：拖动窗口边缘、下次启动的第一帧，
 * 才不会先闪一下另一种颜色。
 */
export const THEME_KEY = "kaifan.theme";

export const THEME_CHOICES = ["dark", "light", "system"] as const;
export type ThemeChoice = (typeof THEME_CHOICES)[number];
/** 真正画出来的那一种：「跟随系统」最后也得落到其中之一。 */
export type Palette = Exclude<ThemeChoice, "system">;

const LIGHT_QUERY = "(prefers-color-scheme: light)";

export function readTheme(): ThemeChoice {
  try {
    const value = localStorage.getItem(THEME_KEY);
    if (THEME_CHOICES.includes(value as ThemeChoice))
      return value as ThemeChoice;
  } catch {
    /* 存储是可选的，永远不要因此挡住界面。 */
  }
  return "dark";
}

function storeTheme(choice: ThemeChoice): void {
  try {
    localStorage.setItem(THEME_KEY, choice);
  } catch {
    /* 存不下就只在本次会话生效。 */
  }
}

function lightQuery(): MediaQueryList | null {
  try {
    return window.matchMedia?.(LIGHT_QUERY) ?? null;
  } catch {
    return null;
  }
}

export function resolveTheme(choice: ThemeChoice): Palette {
  if (choice !== "system") return choice;
  return lightQuery()?.matches ? "light" : "dark";
}

let chosen: ThemeChoice | null = null;
let painted: Palette = "dark";
let announced: Palette | null = null;
let watching = false;

/**
 * 告诉原生侧窗口底色该涂哪种（`window_appearance.rs`）。发不出去（浏览器预览、
 * 旧版壳没有这条命令）就当没这回事，界面本身照样换色。
 */
function announce(palette: Palette): void {
  if (announced === palette) return;
  announced = palette;
  void import("../ipc/invoke")
    .then(({ invoke }) => invoke("app_ui_theme_set", { theme: palette }))
    .catch(() => {
      /* 原生侧不在或命令不存在都不是错误。 */
    });
}

function paint(palette: Palette): Palette {
  painted = palette;
  if (typeof document !== "undefined")
    document.documentElement.dataset.theme = palette;
  announce(palette);
  return palette;
}

/**
 * 启动时调一次，要赶在界面画出来之前：读出记下的选择、涂上，
 * 并盯着系统外观——选的是「跟随系统」时，系统一换这里跟着换。
 */
export function startTheme(): Palette {
  chosen = readTheme();
  if (!watching) {
    watching = true;
    lightQuery()?.addEventListener?.("change", () => {
      if (chosen === "system") paint(resolveTheme("system"));
    });
  }
  return paint(resolveTheme(chosen));
}

/** 设置里换外观：先记下再涂，涂的过程出了岔子，下次打开至少是用户选的那个。 */
export function chooseTheme(choice: ThemeChoice): Palette {
  storeTheme(choice);
  chosen = choice;
  return paint(resolveTheme(choice));
}

export function currentTheme(): ThemeChoice {
  return chosen ?? readTheme();
}

/** 现在画的是哪一种。画布这类样式表管不到的地方按它选颜色。 */
export function currentPalette(): Palette {
  return painted;
}
