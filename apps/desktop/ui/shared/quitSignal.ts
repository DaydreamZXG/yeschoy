/**
 * 界面内触发「关闭 / 退出」确认框的窗口自定义事件。
 * 标题栏与设置页只发事件，询问与退出状态机留在 features/shutdown。
 */
export const OPEN_EXIT_CHOICE_EVENT = "kaifan:open-exit-choice";

/** 设置页或自绘标题栏点「退出」：把关闭确认框叫出来。 */
export function askToQuit() {
  window.dispatchEvent(new CustomEvent(OPEN_EXIT_CHOICE_EVENT));
}
