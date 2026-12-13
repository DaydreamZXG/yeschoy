/**
 * 给一次原生调用起 requestId。原生侧只收 `[A-Za-z0-9_-]`、最长 64 个字符，
 * 并要求回显同一个值；前缀写清是哪类调用，排查日志时一眼能认出来。
 *
 * 序号全前端共用一个，不再各模块各数各的：同一毫秒里两类调用也不会撞号。
 */
let sequence = 0;

export function nextRequestId(prefix: string): string {
  sequence += 1;
  return `${prefix}-${Date.now().toString(36)}-${sequence.toString(36)}`;
}
