import { useRef, type MouseEvent } from "react";

/** 窗口回到前台之后这么久以内的点击，算作「把窗口点回来的那一下」。 */
const ACTIVATION_MS = 500;

let regainedAt = Number.NEGATIVE_INFINITY;
if (typeof window !== "undefined")
  window.addEventListener("focus", () => {
    regainedAt = performance.now();
  });

const justRegained = () => performance.now() - regainedAt < ACTIVATION_MS;

/**
 * 点弹层外面的空白处收起弹层。有两种点击落在空白处却不是想关：
 *
 * 1. 在面板里按下、拖到外面才松手（比如拖选输入框里的字）。Chromium 会把这次
 *    click 记在外层上。所以要按下和松开都在空白处才算。
 * 2. 把窗口从别的程序后面点回来的那一下。Windows 会把它原样交给页面，macOS 不会。
 *    人去浏览器复制了密钥再点回来，只是想回到窗口：这一下把弹层关了，
 *    填到一半的东西就没了。
 *
 * 把返回的两个处理函数展开到弹层最外层那个元素上。
 */
export function useBackdropDismiss(onDismiss: () => void, enabled = true) {
  const pressed = useRef(false);
  return {
    onMouseDown: (event: MouseEvent) => {
      pressed.current = event.target === event.currentTarget && !justRegained();
    },
    onClick: (event: MouseEvent) => {
      const deliberate = pressed.current;
      pressed.current = false;
      if (
        enabled &&
        deliberate &&
        event.target === event.currentTarget &&
        !justRegained()
      )
        onDismiss();
    },
  };
}

/**
 * 是不是「想关掉弹层」的那一下 Esc。输入法正在组字时按的 Esc 是取消候选词，不算。
 */
export function isDismissKey(event: {
  key: string;
  isComposing?: boolean;
  keyCode?: number;
}): boolean {
  return event.key === "Escape" && !event.isComposing && event.keyCode !== 229;
}
