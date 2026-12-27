import type { TFunction } from "i18next";
import type {
  AccountModel,
  BillingGroup,
  PlanPricing,
} from "../account/session";
import {
  DEFAULT_BILLING_GROUP,
  FOREIGN_MODEL_USD_CNY_RATE,
  billingTiers,
  isForeignModel,
} from "./billing";
import type { ToolConnection } from "./connections";
import { hasReviewedCapabilities } from "../model-profiles/profile";
import type { RosterId } from "../roster/roster";
import {
  TOOL_BY_ID,
  type ActivationToolId,
  type ToolModelRoom,
} from "./toolRegistry.generated";

/**
 * 名片上的数：几折、哪个方案最省、每百万 tokens 多少钱。
 *
 * 只用站点自己报出来的东西（方案的倍率、它标的官方价）。站点怎么卖额度、
 * 充值有没有优惠，客户端看不到，所以这里不去猜「你实际省了多少」。
 */

export type Discount =
  | { kind: "free" }
  | { kind: "off"; tenths: number }
  | { kind: "full" }
  | { kind: "over"; times: number };

/** 倍率写成人话。站点没给、或者给的不是个正常的数，就是 null：不写。 */
export function discountOf(ratio: number | null | undefined): Discount | null {
  if (ratio === null || ratio === undefined) return null;
  if (!Number.isFinite(ratio) || ratio < 0) return null;
  if (ratio === 0) return { kind: "free" };
  // 只贵一点点的（1.03、1.04）写到两位小数：取一位会写成「1 倍」，等于说原价。
  if (ratio > 1.025)
    return {
      kind: "over",
      times:
        Math.round(ratio * (ratio < 1.095 ? 100 : 10)) /
        (ratio < 1.095 ? 100 : 10),
    };
  // 取到半折；不到一折的写到小数点后一位，免得写成「0 折」。
  const half = Math.round(ratio * 20) / 2;
  if (half >= 10) return { kind: "full" };
  if (half < 1)
    return { kind: "off", tenths: Math.max(0.1, Math.round(ratio * 100) / 10) };
  return { kind: "off", tenths: half };
}

/**
 * 倍率写成「省百分之几」：用户挑型号、挑方案时一眼看出便宜多少。
 * 按站点报的倍率算（倍率是相对这个型号的基础价打的），充值优惠不算在内。
 */
export type Saving =
  | { kind: "free" }
  | { kind: "save"; percent: number }
  | { kind: "full" }
  | { kind: "over"; percent: number };

export function effectiveRatioOf(
  ratio: number | null | undefined,
  modelId?: string,
  hasPlanPricing = false,
): number | null {
  if (ratio === null || ratio === undefined) return null;
  if (!Number.isFinite(ratio) || ratio < 0) return null;
  if (!hasPlanPricing && modelId && isForeignModel(modelId)) {
    return ratio / FOREIGN_MODEL_USD_CNY_RATE;
  }
  return ratio;
}

export function savingOf(
  ratio: number | null | undefined,
  modelId?: string,
  hasPlanPricing = false,
): Saving | null {
  const effective = effectiveRatioOf(ratio, modelId, hasPlanPricing);
  if (effective === null) return null;
  if (effective === 0) return { kind: "free" };
  if (effective > 1) {
    const percent = Math.round((effective - 1) * 100);
    return percent > 0 ? { kind: "over", percent } : { kind: "full" };
  }
  // 收钱的方案不写成「省 100%」，那会被读成不要钱。
  const percent = Math.min(99, Math.round((1 - effective) * 100));
  return percent > 0 ? { kind: "save", percent } : { kind: "full" };
}

export function savingLabel(t: TFunction, saving: Saving | null): string {
  if (!saving) return "";
  if (saving.kind === "save")
    return t("screens.card.save", { n: saving.percent });
  if (saving.kind === "over")
    return t("screens.card.overPercent", { n: saving.percent });
  return t(`screens.card.${saving.kind}`);
}

/** 这个型号在给定方案里最低的倍率；一个都不知道时是 null。 */
export function lowestRatio(
  groups: readonly Pick<BillingGroup, "ratio">[] | undefined,
): number | null {
  const known = (groups ?? [])
    .map((group) => group.ratio)
    .filter(
      (ratio): ratio is number =>
        ratio !== null && Number.isFinite(ratio) && ratio >= 0,
    );
  return known.length ? Math.min(...known) : null;
}

/** 型号旁边的「最多省 X%」：最便宜的方案真比基础价便宜时才写。 */
export function bestSavingLabel(
  t: TFunction,
  groups: readonly Pick<BillingGroup, "ratio" | "plan">[] | undefined,
  modelId?: string,
): string {
  const known = (groups ?? [])
    .map((group) => effectiveRatioOf(group.ratio, modelId, !!group.plan))
    .filter((ratio): ratio is number => ratio !== null);
  const saving = savingOf(known.length ? Math.min(...known) : null);
  if (saving?.kind === "save")
    return t("screens.card.saveUpTo", { n: saving.percent });
  if (saving?.kind === "free") return t("screens.card.free");
  return "";
}

/** 选路策略：低价优先（最低价）、性价比优先（中间档）或质量优先（最高价）。 */
export type PricingStrategy = "cheap" | "value" | "quality";

/** 没点过策略时用的那一个。 */
export const DEFAULT_PRICING_STRATEGY: PricingStrategy = "quality";

/**
 * 按策略在一串（分组，有效倍率）里挑一档。有效倍率相同的算同一档，同档取排在前面的分组：
 * - `cheap`（低价优先）：最便宜的那一档；
 * - `value`（性价比优先）：中间那一档；档数是偶数、中间有两档时取偏贵的那档；
 *   一共只有两档时没有中间档，取便宜的那档；
 * - `quality`（质量优先）：最贵的那一档。
 *
 * 默认分组（标准分组）不参与挑档：几乎每个型号都有它，算进来会把站点专门开的
 * 那些分组的高低次序搅乱。只有它一个有倍率时才退回用它。
 */
export function pickTierByStrategy(
  candidates: readonly { id: string; ratio: number }[],
  strategy: PricingStrategy,
): string | undefined {
  const others = candidates.filter(
    (entry) => entry.id !== DEFAULT_BILLING_GROUP,
  );
  const rated = others.length > 0 ? others : candidates;
  const tiers = [...new Set(rated.map((entry) => entry.ratio))].sort(
    (a, b) => a - b,
  );
  const tier =
    tiers[
      strategy === "cheap"
        ? 0
        : strategy === "quality"
          ? tiers.length - 1
          : tiers.length === 2
            ? 0
            : Math.floor(tiers.length / 2)
    ];
  return rated.find((entry) => entry.ratio === tier)?.id;
}

/**
 * 按策略在可用计费分组里挑一档（规则见 `pickTierByStrategy`）。
 * 没有任何有效倍率数据时返回 undefined，由调用方按默认分组兜底。
 */
export function pickPlanByStrategy(
  groups: readonly Pick<BillingGroup, "id" | "ratio" | "plan">[],
  strategy: PricingStrategy,
  modelId?: string,
): string | undefined {
  const rated: { id: string; ratio: number }[] = [];
  for (const group of groups) {
    const ratio = effectiveRatioOf(group.ratio, modelId, !!group.plan);
    if (ratio !== null) rated.push({ id: group.id, ratio });
  }
  return pickTierByStrategy(rated, strategy);
}

/** 站点给方案起的名字；只有按中立约定接入的站才有，别的站方案名就是 id。 */
export function planLabelOf(
  models: readonly AccountModel[],
  id: string,
): string | null {
  for (const model of models)
    for (const group of model.billing?.groups ?? [])
      if (group.id === id && group.plan?.label) return group.plan.label;
  return null;
}

export interface Plan {
  id: string;
  /** 月卡方案。 */
  subscription: boolean;
  /** 只有经过这个客户端才是这个价。 */
  appOnly: boolean;
  /** 站点直接给的这个方案的价；有它就不用官方价乘倍率去推。 */
  pricing?: PlanPricing;
  ratio: number | null;
  discount: Discount | null;
  /** 几个方案里明确最便宜的那个。只有一个、或者分不出高低时都不标。 */
  cheapest: boolean;
}

export function plansOf(model: AccountModel | undefined): Plan[] {
  const groups: BillingGroup[] = model?.billing?.groups ?? [];
  const known = groups
    .map((group) => group.ratio)
    .filter(
      (ratio): ratio is number =>
        ratio !== null && Number.isFinite(ratio) && ratio >= 0,
    );
  const lowest = known.length ? Math.min(...known) : null;
  const clear =
    groups.length > 1 &&
    known.length === groups.length &&
    known.filter((ratio) => ratio === lowest).length === 1;
  return groups.map((group) => ({
    id: group.id,
    subscription: group.plan?.subscription === true,
    appOnly: group.plan?.appOnly === true,
    ...(group.plan ? { pricing: group.plan } : {}),
    ratio: group.ratio,
    discount: discountOf(
      effectiveRatioOf(group.ratio, model?.id, !!group.plan),
    ),
    cheapest: clear && group.ratio === lowest,
  }));
}

export interface Prices {
  /** 官方价；站点直接给了方案的价、却没给官方价时是 null。 */
  officialInput: number | null;
  officialOutput: number | null;
  /** 选中的方案下的价；这个方案的倍率站点没给时是 null。 */
  planInput: number | null;
  planOutput: number | null;
}

const price = (value: number | null | undefined): number | null =>
  typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : null;

/**
 * 每百万 tokens 的价。站点没给就是 null，界面照实说没有。
 *
 * 按中立约定接入的站，每个方案的价是站点直接给的，官方价可给可不给：
 * 方案的价照写，官方价没给就说没给。别的站只给官方价和倍率，方案的价是乘出来的。
 */
export function pricesOf(
  model: AccountModel | undefined,
  ratio: number | null | undefined,
  pricing?: PlanPricing,
): Prices | null {
  if (!model) return null;
  if (pricing) {
    const planInput = price(pricing.inputPerMillion);
    const planOutput = price(pricing.outputPerMillion);
    if (planInput === null || planOutput === null) return null;
    const officialInput = price(model.billing?.baseInputUsd);
    const officialOutput = price(model.billing?.baseOutputUsd);
    const official = officialInput !== null && officialOutput !== null;
    return {
      officialInput: official ? officialInput : null,
      officialOutput: official ? officialOutput : null,
      planInput,
      planOutput,
    };
  }
  if (!model.pricingAvailable) return null;
  const input = model.officialInputCnyPerMillion.trim();
  const output = model.officialOutputCnyPerMillion.trim();
  // 空串是「没给」，不是 0。
  if (!input || !output) return null;
  const officialInput = Number(input);
  const officialOutput = Number(output);
  if (
    !Number.isFinite(officialInput) ||
    officialInput < 0 ||
    !Number.isFinite(officialOutput) ||
    officialOutput < 0
  )
    return null;
  const usable =
    ratio !== null &&
    ratio !== undefined &&
    Number.isFinite(ratio) &&
    ratio >= 0;
  return {
    officialInput,
    officialOutput,
    planInput: usable ? officialInput * ratio : null,
    planOutput: usable ? officialOutput * ratio : null,
  };
}

/** 分档收费的型号：一档一个价。按 tokens 算和按次算的不会混在一个型号里。 */
export type TieredPrices =
  | {
      unit: "tokens";
      tiers: ({ name: string } & Prices & {
          officialInput: number;
          officialOutput: number;
        })[];
    }
  | {
      unit: "request";
      tiers: { name: string; official: number; plan: number | null }[];
    };

/**
 * 站点按档收费（高峰和平时、长对话和短对话）或者按次收费的型号的价（元）。
 *
 * 这种型号站点不给一个单一的官方价，给的是一条算式。算式读得懂就一档一档列出来；
 * 读不懂、或者汇率没给，就是 null，界面照实说没有。档位的名字是站点起的，原样写。
 */
export function tieredPricesOf(
  model: AccountModel | undefined,
  ratio: number | null | undefined,
  fx: string,
): TieredPrices | null {
  const billing = model?.billing;
  const rate = Number(fx);
  if (!billing || !fx.trim() || !Number.isFinite(rate) || rate <= 0)
    return null;
  const rows =
    model.billingMode === "tiered_expr"
      ? billingTiers(billing.expression)
      : model.billingMode === "per_request" && billing.requestUsd !== null
        ? [{ name: "", rates: { request: billing.requestUsd } }]
        : [];
  if (!rows.length) return null;
  const usable =
    ratio !== null &&
    ratio !== undefined &&
    Number.isFinite(ratio) &&
    ratio >= 0;
  const plan = (official: number) => (usable ? official * ratio : null);
  // 只有一档就不用写名字。
  const name = (row: { name: string }) => (rows.length > 1 ? row.name : "");
  const priced = (value: number | undefined): value is number =>
    value !== undefined && Number.isFinite(value) && value >= 0;
  if (rows.every((row) => priced(row.rates.request)))
    return {
      unit: "request",
      tiers: rows.map((row) => ({
        name: name(row),
        official: row.rates.request * rate,
        plan: plan(row.rates.request * rate),
      })),
    };
  if (rows.every((row) => priced(row.rates.p) && priced(row.rates.c)))
    return {
      unit: "tokens",
      tiers: rows.map((row) => ({
        name: name(row),
        officialInput: row.rates.p * rate,
        officialOutput: row.rates.c * rate,
        planInput: plan(row.rates.p * rate),
        planOutput: plan(row.rates.c * rate),
      })),
    };
  return null;
}

/** 名片上的价是什么货币：按中立约定接入的站自己说，别的站都换算成了人民币。 */
export function currencyOf(model: AccountModel | undefined): "CNY" | "USD" {
  return model?.billing?.groups.find((group) => group.plan)?.plan?.currency ===
    "USD"
    ? "USD"
    : "CNY";
}

export function yuan(amount: number, currency: "CNY" | "USD" = "CNY"): string {
  return `${currency === "USD" ? "$" : "¥"}${new Intl.NumberFormat("zh-CN", {
    minimumFractionDigits: 2,
    maximumFractionDigits: amount > 0 && amount < 0.1 ? 4 : 2,
  }).format(amount)}`;
}

/** 在名片上挑过的：每个人用哪个型号、每个型号走哪个方案。 */
export interface CardPicks {
  model: Partial<Record<RosterId, string>>;
  plan: Record<string, string>;
}

const KEY = "kaifan-card-picks";
const text = (value: unknown) =>
  !!value &&
  typeof value === "object" &&
  !Array.isArray(value) &&
  Object.values(value).every(
    (item) => typeof item === "string" && item.length <= 200,
  );

/** 最多记这么多个站点的选择，再多就丢最早的。 */
const STATIONS = 20;

function stored(): Record<string, unknown> {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "null");
    if (raw && typeof raw === "object" && !Array.isArray(raw)) return raw;
  } catch {
    // 读不了就当没挑过。
  }
  return {};
}

/**
 * 在这个站点上挑过的型号和方案。
 *
 * 按站点分开记：两个站可以有同名的型号，方案和价格却不是一回事，
 * 在甲站挑的方案不能带到乙站去。`station` 是站点的主机名，内置站点是空串。
 */
export function readCardPicks(station: string): CardPicks {
  const raw = stored()[station] as Partial<CardPicks> | undefined;
  return raw && text(raw.model) && text(raw.plan)
    ? { model: raw.model!, plan: raw.plan! }
    : { model: {}, plan: {} };
}

export function storeCardPicks(station: string, picks: CardPicks) {
  try {
    const all = stored();
    // 重新放进去，让最近用的站点排在后面，超了先丢最早的。
    delete all[station];
    all[station] = picks;
    localStorage.setItem(
      KEY,
      JSON.stringify(Object.fromEntries(Object.entries(all).slice(-STATIONS))),
    );
  } catch {
    // 存不了只是下次要重新挑。
  }
}

/** 在名片上给她挑过、而且站上还有的型号；没挑过就是 undefined。 */
export function chosenModel(
  who: RosterId,
  ids: string[] | undefined,
  picks: CardPicks,
): string | undefined {
  const picked = picks.model[who];
  return picked && ids?.includes(picked) ? picked : undefined;
}

/**
 * 站上有就先选的型号（新出的旗舰），排在前面的先选。只是没挑过时的默认：挑过的、接过的照旧。
 */
const PREFERRED_MODELS: readonly string[] = [
  "claude-opus-5-6",
  "claude-opus-5.6",
  "gpt-6.3-astra",
];

/**
 * 她现在用哪个型号：挑过的；没挑过先看有没有优先的型号，再用资料齐的那个，再不行是站点列的第一个。
 * `inGroup` 是这一家现在用的分组里有没有这个型号：给了就只在分组里有的型号里挑（一个都没有才放开），
 * 优先的型号不在分组里也不硬塞进来、不为它换分组。
 */
export function pickedModel(
  who: RosterId,
  ids: string[] | undefined,
  picks: CardPicks,
  inGroup?: (id: string) => boolean,
): string {
  if (!ids?.length) return "";
  const pool = inGroup && ids.some(inGroup) ? ids.filter(inGroup) : ids;
  return (
    chosenModel(who, ids, picks) ??
    PREFERRED_MODELS.find((id) => pool.includes(id)) ??
    pool.find((id) => hasReviewedCapabilities(id)) ??
    pool[0]
  );
}

/**
 * 她去接入这个应用时会用哪个型号：名片上给她挑过的优先；没挑过，接过的沿用；
 * 都没有就挑一个资料齐的。名片和接入屏都问这里，两边说的才是同一个。
 */
export function joinModel(
  who: RosterId,
  ids: string[] | undefined,
  saved: Pick<ToolConnection, "state" | "modelId"> | undefined,
  picks: CardPicks,
  inGroup?: (id: string) => boolean,
): string {
  if (!ids?.length) return "";
  const chosen = chosenModel(who, ids, picks);
  if (chosen) return chosen;
  if (saved && saved.state !== "not_connected" && ids.includes(saved.modelId))
    return saved.modelId;
  return pickedModel(who, ids, picks, inGroup);
}

function registryEntry(app: string) {
  return TOOL_BY_ID[app as ActivationToolId];
}

/**
 * 一个应用里能放几个型号：规则由注册表的 `modelRoom` 派生。
 */
export function modelRoom(app: string): ToolModelRoom {
  return registryEntry(app)?.modelRoom ?? "many";
}

/**
 * 这个应用接这个型号时能用的方案。直连站点、不经过本机转发的应用（`direct: true`）
 * 带不上客户端专属价要的设备凭证，专属价方案不给它们用。
 */
export function plansForApp(
  app: string,
  model: AccountModel | undefined,
): BillingGroup[] {
  const groups = model?.billing?.groups ?? [];
  return registryEntry(app)?.direct
    ? groups.filter((group) => group.plan?.appOnly !== true)
    : groups;
}

/** 这个型号挑过的方案；站点已经不提供了就不算。 */
export function pickedPlan(
  model: AccountModel | undefined,
  picks: CardPicks,
): string | undefined {
  if (!model) return undefined;
  const picked = picks.plan[model.id];
  return picked && model.billing?.groups.some((group) => group.id === picked)
    ? picked
    : undefined;
}
