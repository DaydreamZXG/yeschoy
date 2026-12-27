import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AccountModel } from "../../domain/account/session";
import type {
  ActivationToolId,
  ModelBinding,
} from "../../domain/configuration/activation";
import {
  DEFAULT_BILLING_GROUP,
  chooseBillingGroup,
} from "../../domain/configuration/billing";
import type { ToolConnection } from "../../domain/configuration/connections";
import type { AccountLineId } from "../../domain/account/lineId";
import {
  isImageGenerationModel,
  modelDisplayName,
} from "../../domain/model-profiles/profile";
import {
  DEFAULT_PRICING_STRATEGY,
  bestSavingLabel,
  effectiveRatioOf,
  joinModel,
  modelRoom,
  pickPlanByStrategy,
  pickTierByStrategy,
  pickedPlan,
  planLabelOf,
  plansForApp,
  savingLabel,
  savingOf,
  type CardPicks,
  type PricingStrategy,
} from "../../domain/configuration/cardInfo";
import { brokenOf } from "./joinScan";
import {
  ROSTER_IDS,
  characterOfModel,
  type RosterId,
} from "../../domain/roster/roster";
import {
  onOtherStation,
  workerOf,
} from "../../domain/configuration/connectionState";
import { joinToolExtras } from "./tools";

interface Input {
  open: boolean;
  app: ActivationToolId;
  lineId: AccountLineId;
  /** 这个站上的模型。 */
  models: AccountModel[];
  /** 首页现在陪着用户的人：默认就让她去。 */
  current: RosterId;
  /** 选中的这个应用在站点上现在的接入情况。 */
  saved: ToolConnection | undefined;
  /** 在名片上挑过的型号和方案。 */
  picks: CardPicks;
}

/** 后端每次接入最多接受 200 个型号：1 个默认主用 + 最多 199 个附带。 */
const MAX_EXTRA_MODELS = 199;

/**
 * 谁来干、用哪个型号、走哪个价格方案、还一起带上哪些型号。
 * 全是从站点给的名单和用户的选择算出来的，不碰电脑上的任何东西。
 */
export function useJoinPricing({
  open,
  app,
  lineId,
  models,
  current,
  saved,
  picks,
}: Input) {
  const { t } = useTranslation();
  const usable = useMemo(
    () =>
      models.filter(
        (model) =>
          !isImageGenerationModel(model.id, model.supportedEndpointTypes),
      ),
    [models],
  );
  const cast = useMemo(() => {
    const out: Partial<Record<RosterId, string[]>> = {};
    for (const { id } of usable) (out[characterOfModel(id)] ??= []).push(id);
    return out;
  }, [usable]);
  const people = useMemo(
    () => [...ROSTER_IDS, ...(cast.new ? (["new"] as const) : [])],
    [cast.new],
  );

  const [who, setWho] = useState<RosterId>(current);
  const [chosenModel, setChosenModel] = useState("");
  const [chosenPlan, setChosenPlan] = useState("");
  /** 这次亲手勾过、换过方案的「一起带上」的型号（型号 → 带不带、用哪个方案）。 */
  const [extras, setExtras] = useState<
    Record<string, { on: boolean; plan?: string }>
  >({});
  /** 按角色（模型厂商）统一选定的价格方案：该角色下所有支持此方案的型号共同生效。 */
  const [rolePlans, setRolePlans] = useState<Partial<Record<RosterId, string>>>(
    {},
  );
  /** 选路策略：没点过时亮着默认的质量优先；用户亲手换过方案后是 null（哪个都不亮）。 */
  const [strategy, setStrategy] = useState<PricingStrategy | null>(
    DEFAULT_PRICING_STRATEGY,
  );
  /** 策略是用户亲手点的才盖过挑过、存过的方案；默认的那个只给还没定过方案的型号兜底。 */
  const [strategyPicked, setStrategyPicked] = useState(false);
  const pickedStrategy = strategyPicked ? strategy : null;
  /** 步骤 2（多选模型厂商）：多模型应用至少选一家厂商后才展示下方区域。 */
  const [pickedVendors, setPickedVendors] = useState<RosterId[]>([]);
  /** 用户点过就照他的；没点过时，有型号的方案被换了就先摊开给他看。 */
  const [showAlong, setShowAlong] = useState<boolean | null>(null);
  /** 用户点头换过的价格方案（应用 + 型号 → 方案），只管这一次打开。 */
  const [approved, setApproved] = useState<Record<string, string>>({});
  /** 这一次打开里站点没给开通的（型号 + 方案），推荐下一个时跳过。 */
  const [refused, setRefused] = useState<string[]>([]);
  useEffect(() => {
    setExtras({});
    setRolePlans({});
    setStrategy(DEFAULT_PRICING_STRATEGY);
    setStrategyPicked(false);
    setPickedVendors([]);
    setShowAlong(null);
  }, [open]);

  const plansOf = (id: string) =>
    plansForApp(
      app,
      usable.find((item) => item.id === id),
    ).map((group) => group.id);
  const roleStrategyPlan = (
    person: RosterId,
    mode: PricingStrategy,
  ): string | undefined => {
    const rated: { id: string; ratio: number }[] = [];
    for (const id of cast[person] ?? []) {
      const item = usable.find((entry) => entry.id === id);
      for (const group of plansForApp(app, item)) {
        const ratio = effectiveRatioOf(group.ratio, id, !!group.plan);
        if (ratio !== null) rated.push({ id: group.id, ratio });
      }
    }
    return pickTierByStrategy(rated, mode);
  };
  // 这一家现在用的分组：那一行亲手点过的，否则按选路策略在她所有型号里挑的那档。
  // 优先的型号（如 Opus 5.6）只在这个分组里有它时才先选，不为了它把分组换掉。
  const inRoleGroup = (
    person: RosterId,
    plans: Partial<Record<RosterId, string>> = rolePlans,
  ) => {
    const group =
      plans[person] ??
      roleStrategyPlan(person, strategy ?? DEFAULT_PRICING_STRATEGY);
    return group === undefined
      ? undefined
      : (id: string) => plansOf(id).includes(group);
  };

  const sameStationSaved =
    saved && !onOtherStation(saved, lineId) ? saved : undefined;
  const ids = cast[who];
  const modelId =
    chosenModel && ids?.includes(chosenModel)
      ? chosenModel
      : joinModel(who, ids, sameStationSaved, picks, inRoleGroup(who));
  const model = usable.find((item) => item.id === modelId);
  // 这个应用里已经存过的型号和分组。分组决定价格，存过的原样沿用，不替用户换；
  // 接在别的站上的旧连接不算本站点存过的分组，避免跨站套用不存在的计费组。
  const remembered = useMemo(
    () =>
      !sameStationSaved || sameStationSaved.state === "not_connected"
        ? []
        : [
            {
              modelId: sameStationSaved.modelId,
              billingGroup: sameStationSaved.billingGroup,
            },
            ...(sameStationSaved.models ?? []),
          ].filter((item) => item.modelId && item.billingGroup),
    [sameStationSaved],
  );
  // 存过的方案站点还给不给，决定了能不能原样再用。不给了也不替用户换：
  // 先问一句，他点了头才用新的（`approved`）。
  const offered = useMemo(
    () => plansForApp(app, model).map((group) => group.id),
    [app, model],
  );
  // 这个应用带不上专属价要的设备凭证：专属价的方案在它这儿不算数。
  const narrowed = offered.length < (model?.billing?.groups ?? []).length;
  const unpriced = narrowed && offered.length === 0;
  const fits = (id: string | undefined) =>
    id !== undefined && (!narrowed || offered.includes(id)) ? id : undefined;
  // 存过的、名片上记着的标准分组（default）都不算用户专门挑的：选路策略本来就不挑它，
  // 老连接存着它多半是当初没得选，名片没挑过时也是默认亮着它、点一下就记下了。照默认策略
  // 重挑。这次在面板里亲手点的标准分组照旧算数（chosenPlan / extras）。
  const keptPlan = (group: string | undefined) =>
    group === DEFAULT_BILLING_GROUP ? undefined : group;
  const savedGroup = keptPlan(
    remembered.find((item) => item.modelId === modelId)?.billingGroup,
  );
  // 点头只算在当时那个应用上：别的应用存的是它自己的方案，不能跟着被换。
  const approval = `${app}\n${modelId}`;
  // 名片上挑的方案是用户自己定的，排在存过的前面；站点不再提供的不算。
  const wanted = keptPlan(pickedPlan(model, picks));
  /** 这个型号按策略走哪个方案：每个型号各按它自己能用的分组挑。 */
  const planByStrategy = (id: string, mode: PricingStrategy | null) => {
    const item = usable.find((entry) => entry.id === id);
    return mode && item
      ? pickPlanByStrategy(plansForApp(app, item), mode, id)
      : undefined;
  };
  // 这次在接入面板里亲手换的方案，排在最前面；其次是亲手点的全局策略。
  // 没点过策略时按默认的那个（质量优先）挑，但它排在挑过、存过的方案后面。
  const billingGroup =
    (offered.includes(chosenPlan) ? chosenPlan : undefined) ??
    planByStrategy(modelId, pickedStrategy) ??
    approved[approval] ??
    fits(wanted) ??
    savedGroup ??
    planByStrategy(modelId, DEFAULT_PRICING_STRATEGY) ??
    fits(chooseBillingGroup(model, "")) ??
    offered[0] ??
    DEFAULT_BILLING_GROUP;
  const gone = offered.length > 0 && !offered.includes(billingGroup);
  // 名片上挑的是专属价，这个应用用不了：换了哪个方案要说出来，不能悄悄换。
  // 存过的方案自己也用不了时还没换成谁，等接入时那一问。
  const swapped =
    !unpriced && !gone && wanted !== undefined && fits(wanted) === undefined
      ? wanted
      : null;
  const others = offered.filter(
    (id) => id !== billingGroup && !refused.includes(`${modelId}\n${id}`),
  );
  const otherGroups = plansForApp(app, model).filter((group) =>
    others.includes(group.id),
  );
  // 换方案时也照当前选路策略挑（避开无折扣的 default），没有倍率数据时再兜底 default / 首项。
  const nextGroup =
    pickPlanByStrategy(
      otherGroups,
      strategy ?? DEFAULT_PRICING_STRATEGY,
      modelId,
    ) ??
    others.find((id) => id === DEFAULT_BILLING_GROUP) ??
    others[0];

  // 除了她，这个应用里还能一起带上的型号：原来名单里的排前面、默认带着。
  const room = modelRoom(app);
  const priced = (id: string) =>
    (usable.find((item) => item.id === id)?.billing?.groups ?? []).length > 0;
  // Pi 只有一把密钥：能带上谁取决于这次用哪个方案，站点换了方案要重新算。
  const companionsFor = (group: string) =>
    room === "one" || !modelId
      ? []
      : [
          ...remembered.map((item) => item.modelId),
          ...usable.map((m) => m.id),
        ].filter(
          (id, index, all) =>
            all.indexOf(id) === index &&
            id !== modelId &&
            usable.some((item) => item.id === id) &&
            (!priced(id) ||
              (room === "sameKey"
                ? plansOf(id).includes(group)
                : plansOf(id).length > 0)),
        );
  const companions = companionsFor(billingGroup);
  // 只加不删的应用（如 WorkBuddy）：已经接进去的型号不给去掉，免得留下一个用不了的型号。
  const extrasSpec = joinToolExtras(app);
  const frozen = (id: string) =>
    !!extrasSpec.appendOnlyCatalog &&
    remembered.some((item) => item.modelId === id);
  // 每位其他可用同学各挑 1 个推荐型号：多模型应用默认带齐各家热门，用户可随时点卡片或 × 取消。
  const recommendedCompanions = people
    .filter((person) => person !== who)
    .map((person) => {
      const candidates = (cast[person] ?? []).filter((id) =>
        companions.includes(id),
      );
      return joinModel(
        person,
        candidates,
        undefined,
        picks,
        inRoleGroup(person),
      );
    })
    .filter((id, index, all) => !!id && all.indexOf(id) === index)
    .slice(0, MAX_EXTRA_MODELS);
  const rememberedVendors = new Set(
    remembered.map((item) => characterOfModel(item.modelId)),
  );
  // 原来已接过的型号继续带着；还没接过的其他厂商默认补齐各自的 1 个热门型号。
  const along = (id: string) =>
    frozen(id) ||
    (extras[id]?.on ??
      (remembered.some((item) => item.modelId === id) ||
        (recommendedCompanions.includes(id) &&
          !rememberedVendors.has(characterOfModel(id)))));
  const extraPlan = (id: string, group: string) => {
    if (room === "sameKey") return group;
    const offer = plansOf(id);
    const ok = (plan: string | undefined) =>
      plan !== undefined && (offer.length === 0 || offer.includes(plan))
        ? plan
        : undefined;
    const item = usable.find((entry) => entry.id === id);
    const owner = characterOfModel(id);
    return (
      ok(extras[id]?.plan) ??
      ok(planByStrategy(id, pickedStrategy)) ??
      ok(rolePlans[owner]) ??
      ok(
        keptPlan(
          remembered.find((entry) => entry.modelId === id)?.billingGroup,
        ),
      ) ??
      ok(keptPlan(pickedPlan(item, picks))) ??
      ok(planByStrategy(id, DEFAULT_PRICING_STRATEGY)) ??
      ok(chooseBillingGroup(item, "")) ??
      offer[0] ??
      DEFAULT_BILLING_GROUP
    );
  };
  const hasPriceChoices = useMemo(
    () => usable.some((item) => plansForApp(app, item).length > 1),
    [app, usable],
  );
  const rolePlansOf = (person: RosterId): string[] => {
    const seen = new Set<string>();
    const result: string[] = [];
    for (const id of cast[person] ?? []) {
      for (const groupId of plansOf(id)) {
        if (!seen.has(groupId)) {
          seen.add(groupId);
          result.push(groupId);
        }
      }
    }
    return result;
  };
  const rolePlanOf = (person: RosterId): string => {
    const available = rolePlansOf(person);
    const chosen = rolePlans[person];
    if (chosen && available.includes(chosen)) return chosen;
    if (person === who && available.includes(billingGroup)) return billingGroup;
    const roleCompanions = companions.filter(
      (id) => characterOfModel(id) === person,
    );
    const active = roleCompanions.find(along);
    if (active) {
      const plan = extraPlan(active, billingGroup);
      if (available.includes(plan)) return plan;
    }
    const first = roleCompanions[0] ?? cast[person]?.[0];
    if (first) {
      const plan = extraPlan(first, billingGroup);
      if (available.includes(plan)) return plan;
    }
    return available[0] ?? DEFAULT_BILLING_GROUP;
  };
  const roleWithSaving = (person: RosterId, group: string): string => {
    const label = planName(group);
    const sampleId = (cast[person] ?? []).find((id) =>
      plansOf(id).includes(group),
    );
    return sampleId ? withSaving(label, sampleId, group) : label;
  };
  const brought = companions.filter(along);
  const recommendedOn =
    recommendedCompanions.length > 0 &&
    recommendedCompanions.every(along) &&
    brought.every((id) => frozen(id) || recommendedCompanions.includes(id));
  const allSelectableCompanions = companions.slice(0, MAX_EXTRA_MODELS);
  const allOn =
    allSelectableCompanions.length > 0 && allSelectableCompanions.every(along);
  const canClearBrought = brought.some((id) => !frozen(id));
  const broughtCountOf = (person: RosterId) =>
    brought.filter((id) => characterOfModel(id) === person).length;
  // 原来名单里的型号，存过的方案站点不提供了：换成了哪个要让用户看得见。
  const moved = (id: string) => {
    const was = keptPlan(
      remembered.find((item) => item.modelId === id)?.billingGroup,
    );
    return was !== undefined && was !== extraPlan(id, billingGroup);
  };
  const shifted = brought.some(moved);
  const listed = showAlong ?? shifted;
  const bindings = (group: string): ModelBinding[] => [
    { modelId, billingGroup: group },
    ...companionsFor(group)
      .filter(along)
      .slice(0, MAX_EXTRA_MODELS)
      .map((id) => ({
        modelId: id,
        billingGroup: extraPlan(id, group),
      })),
  ];
  // 一起带上的型号跟原来名单不一样了（勾了、去了、换了方案），这次点下去也算换。
  const before = remembered.filter(
    (item, index, all) =>
      item.modelId !== modelId &&
      all.findIndex((entry) => entry.modelId === item.modelId) === index,
  );
  const alongChanged =
    brought.length !== before.length ||
    brought.some(
      (id) =>
        before.find((item) => item.modelId === id)?.billingGroup !==
        extraPlan(id, billingGroup),
    );
  // 这个应用在现在这个站上已经接好了：是谁在干活，这次点下去会变什么。
  const worker = workerOf(saved, lineId);
  const change = !worker
    ? null
    : worker !== who
      ? "swap"
      : saved?.modelId !== modelId ||
          (!!saved.billingGroup && saved.billingGroup !== billingGroup) ||
          alongChanged
        ? "retune"
        : "same";

  // 方案的名字就是站点给的那个；只有 default 换成人话。
  const planName = (id: string) =>
    planLabelOf(models, id) ??
    (id === DEFAULT_BILLING_GROUP ? t("configuration.defaultGroupLabel") : id);
  // 挑型号、挑方案时把「省多少」写在名字后面：按站点报的倍率算。
  const groupOf = (id: string, group: string) =>
    usable
      .find((item) => item.id === id)
      ?.billing?.groups.find((entry) => entry.id === group);
  const savingFor = (id: string, group: string) => {
    const entry = groupOf(id, group);
    return savingLabel(t, savingOf(entry?.ratio, id, !!entry?.plan));
  };
  const withSaving = (label: string, id: string, group: string) => {
    const saving = savingFor(id, group);
    return saving ? `${label} · ${saving}` : label;
  };
  const bestSavingFor = (id: string) =>
    bestSavingLabel(
      t,
      plansForApp(
        app,
        usable.find((item) => item.id === id),
      ),
      id,
    );
  const modelOption = (id: string) => modelDisplayName(id);
  const onlySaving =
    modelId && offered.length === 1 && !gone
      ? savingFor(modelId, offered[0])
      : "";
  // 文案里要填的「哪个型号、从哪个方案换到哪个」。
  const plan = {
    model: modelDisplayName(modelId),
    from: planName(billingGroup),
    to: nextGroup ? planName(nextGroup) : "",
  };

  /** 每次打开：用户的选择全部作废。来修一个应用时先选回它原来的那一位和型号：修的是原来那次接入，不是换人。 */
  const restart = (was: ToolConnection | undefined) => {
    const back =
      was &&
      !onOtherStation(was, lineId) &&
      brokenOf(was.state) &&
      usable.some((item) => item.id === was.modelId)
        ? was.modelId
        : "";
    setApproved({});
    setChosenPlan("");
    setRolePlans({});
    setStrategy(DEFAULT_PRICING_STRATEGY);
    setStrategyPicked(false);
    setPickedVendors([]);
    setRefused([]);
    setWho(
      back
        ? characterOfModel(back)
        : cast[current]
          ? current
          : (people.find((id) => cast[id]) ?? current),
    );
    setChosenModel(back);
  };
  /** 换了应用：上一个应用上挑的型号和方案不跟过来。 */
  const clearChoice = () => {
    setChosenModel("");
    setChosenPlan("");
  };
  const broughtVendors = brought.map((id) => characterOfModel(id));
  const selectedVendors: RosterId[] =
    room === "one"
      ? [who]
      : Array.from(
          new Set([
            ...(pickedVendors.length === 0 && brought.length > 0 ? [who] : []),
            ...pickedVendors,
            ...broughtVendors,
          ]),
        );
  const vendorPicked = selectedVendors.length > 0;
  const pickWho = (id: RosterId) => {
    if (room === "one") {
      setWho(id);
      setPickedVendors([id]);
      setChosenModel("");
      setChosenPlan("");
      return;
    }
    if (selectedVendors.includes(id)) {
      const hasFrozen = companions.some(
        (mid) => characterOfModel(mid) === id && frozen(mid),
      );
      if (hasFrozen) return;
      const next = selectedVendors.filter((vendor) => vendor !== id);
      const nextPrimaryWho = id === who && next.length > 0 ? next[0] : who;
      const nextPrimaryModel =
        id === who && next.length > 0
          ? (brought.find((mid) => characterOfModel(mid) === nextPrimaryWho) ??
            joinModel(
              nextPrimaryWho,
              cast[nextPrimaryWho],
              undefined,
              picks,
              inRoleGroup(nextPrimaryWho),
            ))
          : modelId;
      setPickedVendors(next);
      setExtras((map) => {
        const updated = { ...map };
        for (const mid of cast[id] ?? []) {
          if (!frozen(mid)) {
            updated[mid] = { ...updated[mid], on: false };
          }
        }
        if (id === who && nextPrimaryModel) {
          delete updated[nextPrimaryModel];
        }
        return updated;
      });
      if (id === who && next.length > 0) {
        const autoModel = joinModel(
          nextPrimaryWho,
          cast[nextPrimaryWho],
          sameStationSaved,
          picks,
          inRoleGroup(nextPrimaryWho),
        );
        setWho(nextPrimaryWho);
        // 只有会弹回旧 saved.modelId 或已选型号与自动推导不同时才固定 chosenModel，
        // 其余情况保持空串，以便后续点击厂商分组胶囊时仍能按分组自动切换默认型号。
        setChosenModel(nextPrimaryModel === autoModel ? "" : nextPrimaryModel);
        setChosenPlan(planByStrategy(nextPrimaryModel, pickedStrategy) ?? "");
      }
      return;
    }
    const next = [...selectedVendors, id];
    const switchingPrimary = selectedVendors.length === 0;
    const nextPrimaryModel = switchingPrimary
      ? joinModel(
          id,
          cast[id],
          id === who && !gone ? sameStationSaved : undefined,
          picks,
          inRoleGroup(id),
        )
      : modelId;
    const nextPrimaryPlan =
      switchingPrimary && nextPrimaryModel !== modelId
        ? (planByStrategy(
            nextPrimaryModel,
            pickedStrategy ?? DEFAULT_PRICING_STRATEGY,
          ) ?? billingGroup)
        : billingGroup;
    setPickedVendors(next);
    if (switchingPrimary) {
      const autoModel = joinModel(
        id,
        cast[id],
        sameStationSaved,
        picks,
        inRoleGroup(id),
      );
      setWho(id);
      setChosenModel(nextPrimaryModel === autoModel ? "" : nextPrimaryModel);
      setChosenPlan(planByStrategy(nextPrimaryModel, pickedStrategy) ?? "");
    }
    setExtras((map) => {
      const updated = { ...map };
      if (switchingPrimary && nextPrimaryModel) {
        updated[nextPrimaryModel] = { ...updated[nextPrimaryModel], on: true };
      }
      let activeCount = Object.entries(updated).filter(
        ([mid, entry]) => mid !== nextPrimaryModel && entry?.on,
      ).length;
      for (const mid of cast[id] ?? []) {
        if (mid === nextPrimaryModel) continue;
        if (room === "sameKey" && !plansOf(mid).includes(nextPrimaryPlan)) {
          continue;
        }
        if (updated[mid]?.on) continue;
        if (activeCount >= MAX_EXTRA_MODELS) break;
        const plan =
          room === "many"
            ? (planByStrategy(mid, pickedStrategy) ?? rolePlans[id])
            : undefined;
        updated[mid] = plan ? { on: true, plan } : { on: true };
        activeCount += 1;
      }
      return updated;
    });
  };
  const pickModel = (id: string) => {
    setChosenModel(id);
    setChosenPlan("");
  };
  /** 用户点头换方案：记下来（之后重启、再试都沿用它）。 */
  const approve = (group: string) => {
    setChosenPlan("");
    setApproved((map) => ({ ...map, [approval]: group }));
  };
  /** 站点没给开通这一档：这一次打开里推荐下一个时跳过它。 */
  const refuse = (group: string) =>
    setRefused((list) => [...list, `${modelId}\n${group}`]);
  const toggleAlong = () => setShowAlong(!listed);
  const bring = (id: string, on: boolean) => {
    if (on && !along(id) && brought.length >= MAX_EXTRA_MODELS) return;
    setExtras((map) => ({ ...map, [id]: { ...map[id], on } }));
  };
  const replan = (id: string, group: string) => {
    setStrategy(null);
    setExtras((map) => ({ ...map, [id]: { on: true, plan: group } }));
  };
  const replanRole = (person: RosterId, group: string) => {
    setStrategy(null);
    setRolePlans((map) => ({ ...map, [person]: group }));
    setExtras((map) => {
      const next = { ...map };
      for (const id of companions) {
        if (characterOfModel(id) !== person) continue;
        const offer = plansOf(id);
        if (offer.length > 0 && !offer.includes(group)) continue;
        if (along(id) || next[id]?.on) {
          next[id] = { ...next[id], on: true, plan: group };
        }
      }
      return next;
    });
    // 新分组里没有现在的默认型号（比如 Opus 5.6）时默认型号会换成分组里有的那个：
    // 先记下分组，换过去的型号用得上就照它，用不上（亲手挑的型号）照旧被忽略。
    if (person === who) {
      setChosenPlan(group);
    }
  };
  const pickPlan = (group: string) => {
    setStrategy(null);
    setChosenPlan(group);
    if (room === "many") {
      replanRole(who, group);
    }
  };
  const applyStrategy = (mode: PricingStrategy) => {
    setStrategy(mode);
    setStrategyPicked(true);
    const nextRolePlans: Partial<Record<RosterId, string>> = {};
    for (const person of people) {
      const chosen = roleStrategyPlan(person, mode);
      if (chosen) nextRolePlans[person] = chosen;
    }
    setRolePlans(nextRolePlans);
    // 换了策略，这一家的分组变了，默认型号可能跟着换（分组里没有优先的型号了）。
    const nextModel =
      chosenModel && ids?.includes(chosenModel)
        ? chosenModel
        : joinModel(
            who,
            ids,
            sameStationSaved,
            picks,
            inRoleGroup(who, nextRolePlans),
          );
    const primaryPlan = planByStrategy(nextModel, mode);
    setChosenPlan(primaryPlan ?? "");
    setExtras((map) => {
      const next = { ...map };
      for (const id of companions) {
        const isOn = along(id) || !!next[id]?.on;
        if (!isOn) {
          if (next[id]?.plan) {
            next[id] = { on: false };
          }
          continue;
        }
        const picked =
          room === "sameKey" ? primaryPlan : planByStrategy(id, mode);
        next[id] = picked ? { on: true, plan: picked } : { on: true };
      }
      return next;
    });
  };
  const bringRole = (person: RosterId, on: boolean) =>
    setExtras((map) => {
      const next = { ...map };
      let activeCount = companions.filter(along).length;
      for (const id of companions) {
        if (characterOfModel(id) !== person) continue;
        if (on) {
          if (along(id)) continue;
          if (activeCount >= MAX_EXTRA_MODELS) break;
          next[id] = { ...next[id], on: true };
          activeCount += 1;
        } else if (!frozen(id)) {
          next[id] = { ...next[id], on: false };
        }
      }
      return next;
    });
  const bringRecommended = () => {
    setPickedVendors((prev) =>
      Array.from(
        new Set([
          ...prev,
          who,
          ...recommendedCompanions.map((id) => characterOfModel(id)),
        ]),
      ),
    );
    setExtras((map) => {
      const next = { ...map };
      if (modelId) {
        next[modelId] = { ...next[modelId], on: true };
      }
      for (const id of companions) {
        const keep = recommendedCompanions.includes(id) || frozen(id);
        next[id] = { ...next[id], on: keep };
      }
      return next;
    });
  };
  const bringAll = () => {
    setPickedVendors((prev) =>
      Array.from(
        new Set([
          ...prev,
          who,
          ...allSelectableCompanions.map((id) => characterOfModel(id)),
        ]),
      ),
    );
    setExtras((map) => {
      const next = { ...map };
      if (modelId) {
        next[modelId] = { ...next[modelId], on: true };
      }
      for (const id of allSelectableCompanions) {
        next[id] = { ...next[id], on: true };
      }
      return next;
    });
  };
  const clearBrought = () =>
    setExtras((map) => {
      const next = { ...map };
      for (const id of companions) {
        if (!frozen(id)) next[id] = { ...next[id], on: false };
      }
      return next;
    });
  /** 把一个已带上的型号升成默认主用，原来的默认留在附带名单里，不丢模型。 */
  const makePrimary = (id: string) => {
    if (!id || id === modelId || !usable.some((item) => item.id === id)) return;
    const prevModel = modelId;
    const prevPlan = billingGroup;
    const nextPlan = extraPlan(id, billingGroup);
    const nextWho = characterOfModel(id);
    setPickedVendors((prev) => Array.from(new Set([...prev, who, nextWho])));
    setExtras((map) => {
      const next = { ...map };
      delete next[id];
      if (prevModel) {
        next[prevModel] = {
          on: true,
          ...(room === "many" ? { plan: prevPlan } : {}),
        };
      }
      return next;
    });
    setWho(nextWho);
    setChosenModel(id);
    setChosenPlan(room === "many" ? nextPlan : billingGroup);
  };
  /** 取消当前的默认主用：由已选里的下一个型号顶替默认，原默认彻底移出名单。 */
  const removePrimary = () => {
    const nextId = brought[0];
    if (!nextId || frozen(modelId)) return;
    const prevModel = modelId;
    const prevWho = who;
    const nextPlan = extraPlan(nextId, billingGroup);
    const nextWho = characterOfModel(nextId);
    const remaining = brought.slice(1);
    const prevWhoStillUsed =
      nextWho === prevWho ||
      remaining.some((id) => characterOfModel(id) === prevWho);
    setPickedVendors((prev) =>
      Array.from(
        new Set([
          ...prev.filter((vendor) => prevWhoStillUsed || vendor !== prevWho),
          nextWho,
        ]),
      ),
    );
    setExtras((map) => {
      const next = { ...map };
      delete next[nextId];
      if (prevModel) {
        next[prevModel] = { on: false };
      }
      return next;
    });
    setWho(nextWho);
    setChosenModel(nextId);
    setChosenPlan(room === "many" ? nextPlan : billingGroup);
  };

  const alongUnlocked = room === "one" || brought.length > 0 || vendorPicked;
  // 能放好几个型号的应用里，分组由上面的选路策略定；点了哪一家，下面「同时装进」里就有默认
  // 型号那一家的一行分组胶囊（没有别的型号也留这一行，replanRole 会顺带改默认型号），上面
  // 不再摆一个分组下拉框。两种情况下拉框还得留着：站点上就这一个型号，下面那块根本不出来；
  // 存过的方案站点不给了（gone），胶囊显示不出旧方案，要当场另挑一个。
  const planChosenElsewhere = room === "many" && !gone && companions.length > 0;

  return {
    usable,
    cast,
    people,
    who,
    ids,
    modelId,
    offered,
    unpriced,
    gone,
    swapped,
    billingGroup,
    nextGroup,
    room,
    plansOf,
    companions,
    brought,
    recommendedCompanions,
    recommendedOn,
    allSelectableCompanions,
    allOn,
    canClearBrought,
    broughtCountOf,
    listed,
    frozen,
    along,
    extraPlan,
    moved,
    bindings,
    worker,
    change,
    planName,
    withSaving,
    bestSavingFor,
    modelOption,
    onlySaving,
    plan,
    strategy,
    selectedVendors,
    vendorPicked,
    alongUnlocked,
    planChosenElsewhere,
    hasPriceChoices,
    applyStrategy,
    setChosenPlan,
    pickPlan,
    restart,
    clearChoice,
    pickWho,
    pickModel,
    approve,
    refuse,
    toggleAlong,
    bring,
    bringRole,
    replan,
    replanRole,
    rolePlansOf,
    rolePlanOf,
    roleWithSaving,
    bringRecommended,
    bringAll,
    clearBrought,
    makePrimary,
    removePrimary,
  };
}

export type JoinPricing = ReturnType<typeof useJoinPricing>;
