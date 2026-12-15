import { writeClipboardText } from "./ipc/desktop";

/**
 * 复制文本到剪贴板：
 * 1. Tauri 桌面环境优先走原生 `app_clipboard_write`（macOS `pbcopy` / Windows `Set-Clipboard`），
 *    不受 WKWebView 异步手势过期限制；
 * 2. 浏览器预览与测试环境依次走 Clipboard API 与隐藏 textarea + `document.execCommand("copy")`。
 */
export async function copyText(text: string): Promise<boolean> {
  if (!text) return false;
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    try {
      await writeClipboardText(text);
      return true;
    } catch {
      // 原生通道不可用时继续尝试 WebView 剪贴板。
    }
  }
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // 走下方 DOM 降级，避免 WebView 异步后丢失用户手势导致复制失败。
    }
  }
  return copyTextFallback(text);
}

function copyTextFallback(text: string): boolean {
  if (
    typeof document === "undefined" ||
    typeof document.execCommand !== "function" ||
    !document.body
  )
    return false;
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.top = "-9999px";
  area.style.left = "-9999px";
  area.style.opacity = "0";
  const previous = document.activeElement as HTMLElement | null;
  document.body.appendChild(area);
  try {
    area.focus();
    area.select();
    area.setSelectionRange(0, text.length);
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    document.body.removeChild(area);
    previous?.focus?.();
  }
}
