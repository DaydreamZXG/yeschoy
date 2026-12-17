/**
 * 是不是 macOS。只用在各系统行为确实不一样的地方（比如浏览器授权要不要人点一下）。
 */
export function isMac(): boolean {
  return /Mac/i.test(navigator.userAgent);
}
