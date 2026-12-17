/**
 * 界面组件直接用到的原生命令，各一个具名函数。命令名和参数形状只写在这里；
 * 回复一律按 `unknown` 交还，由调用方的解码器验（`kaifan/Shutdown.tsx`、
 * `kaifan/providers.ts`），这里不替它们猜形状。
 */
import { invoke } from "./invoke";

/** 打开反馈页（浏览器）。`kind` 是界面上的那几类。 */
export function openFeedback(kind: string): Promise<unknown> {
  return invoke("feedback_open", { kind });
}

/** 打开某家云厂商的取 key 页面。`id` 是预设里的 id。 */
export function openProviderKeyPage(id: string): Promise<unknown> {
  return invoke("provider_key_page_open", { id });
}

/** 云厂商预设清单（原样返回，解码在 `kaifan/providers.ts`）。 */
export function readProviderPresets(): Promise<unknown> {
  return invoke<unknown>("provider_presets_read");
}

/** 用户在「信任这个站点吗」的问话上点了接受或拒绝。 */
export function answerStationTrust(
  origin: string,
  accept: boolean,
): Promise<unknown> {
  return invoke("station_origin_confirm", { origin, accept });
}

/**
 * 彻底卸载：原生侧先把各应用改回去，有一个没改回去就什么都不删。
 * 失败时抛出原因码字符串。
 */
export function purgeAllData(): Promise<unknown> {
  return invoke("app_data_purge", { request: { removeApp: true } });
}

/** 「开机自动启动」在系统里现在是开是关（解码在 `features/settings/loginLaunch.ts`）。 */
export function readLoginLaunch(): Promise<unknown> {
  return invoke<unknown>("app_login_launch_read");
}

/**
 * 拨「开机自动启动」的开关，回拨完之后系统里的状态。
 * 没拨成时抛出原因码字符串，系统里什么都没变。
 */
export function setLoginLaunch(enabled: boolean): Promise<unknown> {
  return invoke<unknown>("app_login_launch_set", { enabled });
}

export function readDesktopExitState(): Promise<unknown> {
  return invoke<unknown>("app_exit_state_read");
}

export function dismissDesktopExitPrompt(): Promise<unknown> {
  return invoke("app_exit_prompt_dismiss");
}

export function backgroundDesktopAssistant(): Promise<unknown> {
  return invoke("app_background");
}

/** 写入系统剪贴板（由原生侧执行，不受 WebView 异步点击手势过期限制）。 */
export function writeClipboardText(text: string): Promise<unknown> {
  return invoke("app_clipboard_write", { text });
}

export function quitDesktopAssistant(
  restoreSettings: boolean,
): Promise<unknown> {
  return invoke<unknown>("app_quit", { restoreSettings });
}
