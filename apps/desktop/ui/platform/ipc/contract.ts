/**
 * 解码原生回复用的几个基本判断。各领域模块的解码器（account、configuration、
 * update 等）各管各的字段，但「是不是对象」「键是不是恰好这几个」「reasonCode
 * 长什么样」这三句不该每处各抄一份。
 */

export type RecordValue = Record<string, unknown>;

export function isRecord(value: unknown): value is RecordValue {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

/** 键恰好是 `names`，一个不多一个不少。原生侧结构体是 `deny_unknown_fields`，这边对称。 */
export function hasExactKeys(
  value: RecordValue,
  names: readonly string[],
): boolean {
  return (
    Object.keys(value).length === names.length &&
    names.every((name) => Object.prototype.hasOwnProperty.call(value, name))
  );
}

/** 原生侧的原因码都是 snake_case 的固定词，界面用它去查文案。 */
const REASON_CODE = /^[a-z0-9_]{1,80}$/;

export function isReasonCode(value: unknown): value is string {
  return typeof value === "string" && REASON_CODE.test(value);
}
