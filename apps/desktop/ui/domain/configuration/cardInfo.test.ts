import { beforeEach, describe, expect, it } from "vitest";
import type { AccountModel } from "../account/session";
import {
  discountOf,
  effectiveRatioOf,
  lowestRatio,
  pickPlanByStrategy,
  savingOf,
  pickedModel,
  pickedPlan,
  plansOf,
  pricesOf,
  readCardPicks,
  storeCardPicks,
  tieredPricesOf,
  yuan,
} from "./cardInfo";

const model = (
  groups: [string, number | null][],
  prices: [string, string] | null = ["21", "105"],
): AccountModel => ({
  id: "claude-sonnet-4.5",
  description: "",
  billingMode: "ratio",
  pricingAvailable: !!prices,
  officialInputCnyPerMillion: prices?.[0] ?? "",
  officialOutputCnyPerMillion: prices?.[1] ?? "",
  actualInputCnyPerMillion: "",
  actualOutputCnyPerMillion: "",
  billing: {
    groups: groups.map(([id, ratio]) => ({ id, description: "", ratio })),
    baseInputUsd: 3,
    baseOutputUsd: 15,
    requestUsd: null,
    expression: "",
  },
});

describe("discountOf", () => {
  it("writes the station's multiplier the way people say it", () => {
    expect(discountOf(0.3)).toEqual({ kind: "off", tenths: 3 });
    expect(discountOf(0.65)).toEqual({ kind: "off", tenths: 6.5 });
    expect(discountOf(0.33)).toEqual({ kind: "off", tenths: 3.5 });
    expect(discountOf(1)).toEqual({ kind: "full" });
    expect(discountOf(0.98)).toEqual({ kind: "full" });
    expect(discountOf(1.5)).toEqual({ kind: "over", times: 1.5 });
    // 只贵 3%、4% 的不能写成「1 倍」。
    expect(discountOf(1.03)).toEqual({ kind: "over", times: 1.03 });
    expect(discountOf(1.04)).toEqual({ kind: "over", times: 1.04 });
    expect(discountOf(1.09)).toEqual({ kind: "over", times: 1.09 });
    expect(discountOf(1.1)).toEqual({ kind: "over", times: 1.1 });
    expect(discountOf(0)).toEqual({ kind: "free" });
  });

  it("never rounds a small multiplier down to nothing", () => {
    expect(discountOf(0.03)).toEqual({ kind: "off", tenths: 0.3 });
    expect(discountOf(0.001)).toEqual({ kind: "off", tenths: 0.1 });
  });

  it("stays silent when the station gave no usable number", () => {
    expect(discountOf(null)).toBeNull();
    expect(discountOf(undefined)).toBeNull();
    expect(discountOf(Number.NaN)).toBeNull();
    expect(discountOf(-1)).toBeNull();
  });
});

describe("savingOf", () => {
  it("倍率写成省百分之几", () => {
    expect(savingOf(0.35)).toEqual({ kind: "save", percent: 65 });
    expect(savingOf(0.15)).toEqual({ kind: "save", percent: 85 });
    expect(savingOf(1)).toEqual({ kind: "full" });
    expect(savingOf(0.998)).toEqual({ kind: "full" });
    expect(savingOf(1.5)).toEqual({ kind: "over", percent: 50 });
    expect(savingOf(1.004)).toEqual({ kind: "full" });
    expect(savingOf(0)).toEqual({ kind: "free" });
  });

  it("收钱的方案不写成省 100%", () => {
    expect(savingOf(0.001)).toEqual({ kind: "save", percent: 99 });
  });

  it("没给或不正常的倍率不写", () => {
    expect(savingOf(null)).toBeNull();
    expect(savingOf(undefined)).toBeNull();
    expect(savingOf(Number.NaN)).toBeNull();
    expect(savingOf(-1)).toBeNull();
  });

  it("最低倍率只看给了的", () => {
    expect(lowestRatio([{ ratio: 0.5 }, { ratio: null }, { ratio: 0.2 }])).toBe(
      0.2,
    );
    expect(lowestRatio([{ ratio: null }])).toBeNull();
    expect(lowestRatio(undefined)).toBeNull();
  });

  it("外国模型按 6.75 汇率换算折扣，国内模型和中立站保持原倍率", () => {
    expect(effectiveRatioOf(0.3, "gpt-6.3-astra")).toBeCloseTo(0.3 / 6.75);
    for (const id of [
      "gpt-6.3-astra",
      "grok-4.6",
      "claude-sonnet-4-6",
      "gemini-4-argon",
      "o3",
    ]) {
      expect(savingOf(0.3, id)).toEqual({ kind: "save", percent: 96 });
      expect(savingOf(1, id)).toEqual({ kind: "save", percent: 85 });
      expect(savingOf(6.75, id)).toEqual({ kind: "full" });
      expect(savingOf(10, id)).toEqual({ kind: "over", percent: 48 });
      expect(savingOf(0, id)).toEqual({ kind: "free" });
    }
    for (const id of [
      "glm-5.3",
      "deepseek-v4.1-flash",
      "kimi-k2.5",
      "minimax-m4",
      "qwen3.8-max",
      "doubao-seed-2.1-pro",
    ]) {
      expect(savingOf(0.3, id)).toEqual({ kind: "save", percent: 70 });
      expect(savingOf(1, id)).toEqual({ kind: "full" });
    }
    expect(savingOf(0.5, "claude-sonnet-4-6", true)).toEqual({
      kind: "save",
      percent: 50,
    });
  });
});

describe("plansOf", () => {
  it("marks the one plan that is clearly cheapest", () => {
    const plans = plansOf(
      model([
        ["default", 0.3],
        ["特价", 0.15],
        ["官转", 0.8],
      ]),
    );
    expect(plans.map((plan) => plan.cheapest)).toEqual([false, true, false]);
  });

  it("marks nothing when it cannot tell", () => {
    expect(plansOf(model([["default", 0.3]]))[0].cheapest).toBe(false);
    expect(
      plansOf(
        model([
          ["a", 0.3],
          ["b", 0.3],
        ]),
      ).some((plan) => plan.cheapest),
    ).toBe(false);
    expect(
      plansOf(
        model([
          ["a", 0.3],
          ["b", null],
        ]),
      ).some((plan) => plan.cheapest),
    ).toBe(false);
    expect(plansOf(undefined)).toEqual([]);
  });
});

describe("tieredPricesOf", () => {
  const tiered = (
    expression: string,
    patch: Partial<AccountModel> = {},
  ): AccountModel => ({
    ...model([["default", 0.7]], null),
    billingMode: "tiered_expr",
    ...patch,
    billing: {
      groups: [{ id: "default", description: "", ratio: 0.7 }],
      baseInputUsd: null,
      baseOutputUsd: null,
      requestUsd: null,
      expression,
      ...patch.billing,
    },
  });
  // 旧站真的这么报的两条。
  const PEAK =
    '(((weekday("Asia/Shanghai") >= 1 && weekday("Asia/Shanghai") <= 5) && ((hour("Asia/Shanghai") >= 9 && hour("Asia/Shanghai") < 12) || (hour("Asia/Shanghai") >= 14 && hour("Asia/Shanghai") < 18))) ? tier("高峰期", p * 2 + cr * 0.04 + c * 8) : tier("非高峰期", p * 1 + cr * 0.02 + c * 4))';

  it("lists one price per tier, in yuan, with the plan's multiplier applied", () => {
    expect(tieredPricesOf(tiered(PEAK), 0.5, "7")).toEqual({
      unit: "tokens",
      tiers: [
        {
          name: "高峰期",
          officialInput: 14,
          officialOutput: 56,
          planInput: 7,
          planOutput: 28,
        },
        {
          name: "非高峰期",
          officialInput: 7,
          officialOutput: 28,
          planInput: 3.5,
          planOutput: 14,
        },
      ],
    });
  });

  it("leaves a single tier unnamed", () => {
    expect(
      tieredPricesOf(tiered('tier("base", p * 5 + c * 25)'), null, "1"),
    ).toEqual({
      unit: "tokens",
      tiers: [
        {
          name: "",
          officialInput: 5,
          officialOutput: 25,
          planInput: null,
          planOutput: null,
        },
      ],
    });
  });

  it("prices a model that charges per request", () => {
    expect(
      tieredPricesOf(tiered('tier("base", fixed(0.05))'), 0.5, "1"),
    ).toEqual({
      unit: "request",
      tiers: [{ name: "", official: 0.05, plan: 0.025 }],
    });
    expect(
      tieredPricesOf(
        tiered("", {
          billingMode: "per_request",
          billing: { requestUsd: 0.2 } as AccountModel["billing"] & object,
        }),
        1,
        "7",
      ),
    ).toMatchObject({ unit: "request", tiers: [{ official: 0.2 * 7 }] });
  });

  it("says nothing when the rule can't be read or the rate is missing", () => {
    expect(tieredPricesOf(tiered(PEAK), 0.5, "")).toBeNull();
    expect(tieredPricesOf(tiered(PEAK), 0.5, "0")).toBeNull();
    expect(tieredPricesOf(tiered('tier("a", p * 3 + 2)'), 0.5, "1")).toBeNull();
    // 只报了输入价的一档：凑不出一行，整个不写。
    expect(tieredPricesOf(tiered('tier("a", p * 3)'), 0.5, "1")).toBeNull();
    expect(tieredPricesOf(model([["default", 0.3]]), 0.3, "1")).toBeNull();
    expect(tieredPricesOf(undefined, 0.3, "1")).toBeNull();
  });
});

describe("pricesOf", () => {
  it("prices a plan from the station's own list price and multiplier", () => {
    expect(pricesOf(model([["default", 0.3]]), 0.3)).toEqual({
      officialInput: 21,
      officialOutput: 105,
      planInput: 21 * 0.3,
      planOutput: 105 * 0.3,
    });
  });

  it("keeps an unknown price unknown instead of showing zero", () => {
    expect(pricesOf(model([["default", 0.3]], null), 0.3)).toBeNull();
    expect(pricesOf(model([["default", 0.3]], ["", ""]), 0.3)).toBeNull();
    expect(pricesOf(undefined, 0.3)).toBeNull();
    expect(pricesOf(model([["default", null]]), null)).toMatchObject({
      officialInput: 21,
      planInput: null,
      planOutput: null,
    });
  });

  it("formats money without hiding small amounts", () => {
    expect(yuan(21)).toBe("¥21.00");
    expect(yuan(6.3)).toBe("¥6.30");
    expect(yuan(0.014)).toBe("¥0.014");
  });
});

describe("card picks", () => {
  beforeEach(() => localStorage.clear());

  it("remembers what was picked on the card", () => {
    storeCardPicks("", {
      model: { cla: "claude-opus-4.1" },
      plan: { m: "特价" },
    });
    expect(readCardPicks("")).toEqual({
      model: { cla: "claude-opus-4.1" },
      plan: { m: "特价" },
    });
  });

  it("keeps each station's picks apart: same model name, different plans", () => {
    storeCardPicks("a.example", { model: {}, plan: { "gpt-5": "特价" } });
    storeCardPicks("b.example", { model: {}, plan: { "gpt-5": "default" } });
    expect(readCardPicks("a.example").plan).toEqual({ "gpt-5": "特价" });
    expect(readCardPicks("b.example").plan).toEqual({ "gpt-5": "default" });
    expect(readCardPicks("c.example")).toEqual({ model: {}, plan: {} });
    expect(readCardPicks("")).toEqual({ model: {}, plan: {} });
  });

  it("forgets the stations used longest ago, not the latest ones", () => {
    for (let n = 0; n < 25; n += 1)
      storeCardPicks(`s${n}.example`, { model: { gpt: `m${n}` }, plan: {} });
    expect(readCardPicks("s0.example").model).toEqual({});
    expect(readCardPicks("s24.example").model).toEqual({ gpt: "m24" });
    expect(readCardPicks("s5.example").model).toEqual({ gpt: "m5" });
  });

  it("ignores a damaged record", () => {
    localStorage.setItem("kaifan-card-picks", '{"":{"model":[1],"plan":{}}}');
    expect(readCardPicks("")).toEqual({ model: {}, plan: {} });
    localStorage.setItem("kaifan-card-picks", "not json");
    expect(readCardPicks("")).toEqual({ model: {}, plan: {} });
    localStorage.setItem("kaifan-card-picks", "[1]");
    expect(readCardPicks("")).toEqual({ model: {}, plan: {} });
    // 坏掉的记录不挡着新的选择存进去。
    storeCardPicks("", { model: { gpt: "gpt-5" }, plan: {} });
    expect(readCardPicks("").model).toEqual({ gpt: "gpt-5" });
  });

  it("drops a pick the station no longer offers", () => {
    const picks = {
      model: { cla: "gone" } as const,
      plan: { "claude-sonnet-4.5": "停售" },
    };
    expect(pickedModel("cla", ["a", "b"], picks)).toBe("a");
    expect(pickedModel("cla", ["a", "gone"], picks)).toBe("gone");
    expect(pickedModel("cla", undefined, picks)).toBe("");
    const m = model([["default", 0.3]]);
    expect(pickedPlan(m, picks)).toBeUndefined();
    expect(pickedPlan(m, { model: {}, plan: { [m.id]: "default" } })).toBe(
      "default",
    );
  });

  it("prefers Opus 5.6 when nothing is chosen, but only inside the group in use", () => {
    const none = { model: {}, plan: {} };
    const ids = ["claude-fable-5-2", "claude-opus-5-6"];
    expect(pickedModel("cla", ids, none)).toBe("claude-opus-5-6");
    expect(pickedModel("cla", ids, none, () => true)).toBe("claude-opus-5-6");
    // 这一家用的分组里没有它：不为它换分组，照旧挑别的。
    expect(
      pickedModel("cla", ids, none, (id) => id !== "claude-opus-5-6"),
    ).toBe("claude-fable-5-2");
    // 挑过的照旧。
    expect(
      pickedModel("cla", ids, { model: { cla: "claude-fable-5-2" }, plan: {} }),
    ).toBe("claude-fable-5-2");
    expect(pickedModel("cla", ["claude-fable-5-2"], none)).toBe(
      "claude-fable-5-2",
    );
  });

  it("prefers GPT-6.3 Astra when nothing is chosen, but only inside the group in use", () => {
    const none = { model: {}, plan: {} };
    const ids = ["gpt-6-astra", "gpt-6.2-astra", "gpt-6.3-astra"];
    expect(pickedModel("gpt", ids, none)).toBe("gpt-6.3-astra");
    expect(pickedModel("gpt", ids, none, () => true)).toBe("gpt-6.3-astra");
    // 这一家用的分组里没有它：不为它换分组，照旧挑别的。
    expect(pickedModel("gpt", ids, none, (id) => id !== "gpt-6.3-astra")).toBe(
      "gpt-6-astra",
    );
    // 挑过的照旧。
    expect(
      pickedModel("gpt", ids, { model: { gpt: "gpt-6-astra" }, plan: {} }),
    ).toBe("gpt-6-astra");
  });

  it("picks the cheapest tier for cheap, the middle tier for value and the priciest tier for quality", () => {
    const groups = [
      { id: "default", ratio: 0.6 },
      { id: "budget", ratio: 0.25 },
      { id: "mid", ratio: 0.5 },
      { id: "official", ratio: 1.5 },
    ];
    expect(pickPlanByStrategy(groups, "cheap", "deepseek-v4")).toBe("budget");
    expect(pickPlanByStrategy(groups, "value", "deepseek-v4")).toBe("mid");
    expect(pickPlanByStrategy(groups, "quality", "deepseek-v4")).toBe(
      "official",
    );
    expect(
      pickPlanByStrategy(
        [
          { id: "a", ratio: null },
          { id: "b", ratio: null },
        ],
        "value",
      ),
    ).toBeUndefined();
  });

  it("value strategy leans to the pricier one when two tiers sit in the middle", () => {
    const tiers = (...ratios: (number | null)[]) =>
      ratios.map((ratio, index) => ({ id: `g${index}`, ratio }));
    expect(pickPlanByStrategy(tiers(0.2, 0.5, 0.8, 1.5), "value")).toBe("g2");
    expect(pickPlanByStrategy(tiers(1.5, 0.2, 1.2, 0.5, 0.8), "value")).toBe(
      "g4",
    );
    expect(pickPlanByStrategy(tiers(0.5), "value")).toBe("g0");
  });

  it("value strategy takes the cheaper one when there are only two tiers", () => {
    const groups = [
      { id: "regular", ratio: 0.8 },
      { id: "promo", ratio: 0.2 },
    ];
    expect(pickPlanByStrategy(groups, "value")).toBe("promo");
    expect(pickPlanByStrategy(groups, "cheap")).toBe("promo");
    expect(pickPlanByStrategy(groups, "quality")).toBe("regular");
  });

  it("leaves the default group out of every strategy unless it is the only priced one", () => {
    const groups = [
      { id: "default", ratio: 0.1 },
      { id: "budget", ratio: 0.5 },
      { id: "mid", ratio: 0.9 },
      { id: "top", ratio: 1.4 },
    ];
    expect(pickPlanByStrategy(groups, "cheap")).toBe("budget");
    expect(pickPlanByStrategy(groups, "value")).toBe("mid");
    expect(
      pickPlanByStrategy([...groups, { id: "default", ratio: 3 }], "quality"),
    ).toBe("top");
    expect(
      pickPlanByStrategy([{ id: "default", ratio: 3 }, ...groups], "quality"),
    ).toBe("top");
    // 只有标准分组有倍率：三种策略都退回它，不能挑不出方案。
    const onlyDefault = [
      { id: "default", ratio: 0.8 },
      { id: "unpriced", ratio: null },
    ];
    for (const mode of ["cheap", "value", "quality"] as const) {
      expect(pickPlanByStrategy(onlyDefault, mode)).toBe("default");
    }
  });

  it("counts equal ratios as one tier and skips groups with no ratio", () => {
    const groups = [
      { id: "top", ratio: 1.5 },
      { id: "unknown", ratio: null },
      { id: "mid", ratio: 0.6 },
      { id: "top-again", ratio: 1.5 },
      { id: "low", ratio: 0.2 },
      { id: "low-again", ratio: 0.2 },
    ];
    expect(pickPlanByStrategy(groups, "cheap")).toBe("low");
    expect(pickPlanByStrategy(groups, "value")).toBe("mid");
    expect(pickPlanByStrategy(groups, "quality")).toBe("top");
  });
});
