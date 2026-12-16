import { Fragment, useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { AccountModel } from "../../domain/account/session";
import type { ActivationToolId } from "../../domain/configuration/activation";
import {
  DEFAULT_BILLING_GROUP,
  chooseBillingGroup,
} from "../../domain/configuration/billing";
import type { ToolConnection } from "../../domain/configuration/connections";
import { modelDisplayName } from "../../domain/model-profiles/profile";
import {
  RETIRED_APPS,
  WORKBENCH_APPS,
  appDisplayName,
  isRetiredApp,
} from "../../domain/workbench/appCatalog";
import {
  joinModel,
  pickedPlan,
  currencyOf,
  planLabelOf,
  plansOf,
  pricesOf,
  tieredPricesOf,
  yuan,
  bestSavingLabel,
  savingLabel,
  savingOf,
  type CardPicks,
} from "../../domain/configuration/cardInfo";
import { Drawer } from "../../shared/Drawer";
import {
  characterOfModel,
  drawerSpeaker,
  type RosterId,
} from "../../domain/roster/roster";
import { sound } from "../../platform/sound/sound";
import {
  connectionModels,
  isConnected,
  workerOf,
} from "../../domain/configuration/connectionState";

interface Props {
  open: boolean;
  who: RosterId;
  /** 这个站上归她的型号。 */
  ids: string[];
  /** 这个站上的全部模型（带价格）。 */
  models: AccountModel[];
  picks: CardPicks;
  /** 站点报的汇率（一美元合多少元）。分档收费的型号靠它算成元；没给就是空串。 */
  fx?: string;
  connections?: ToolConnection[];
  onModel: (modelId: string) => void;
  onPlan: (modelId: string, planId: string) => void;
  /** 「让她去接入」。 */
  /** 去接入屏。带上名片正说着的那个应用，两边讲的才是同一次接入。 */
  onJoin: (app?: ActivationToolId) => void;
  onClose: () => void;
}

/**
 * 角色名片：她现在用哪个型号、走哪个方案、几折，在哪些应用里干活。
 *
 * 数都是站点自己报的。站点没报的照实说没有，不补一个 0，也不猜。
 */
export function Card({
  open,
  who,
  ids,
  models,
  picks,
  fx = "",
  connections,
  onModel,
  onPlan,
  onJoin,
  onClose,
}: Props) {
  const { t } = useTranslation();
  const name = t(`roster.${who}.name`);
  // 她在哪些应用里干活：既包括她是默认主用的，也包括被一起带上当备用模型的。
  const jobs = [...WORKBENCH_APPS, ...RETIRED_APPS].flatMap((app) => {
    const saved = connections?.find((item) => item.toolId === app.id);
    if (!saved || !isConnected(saved.state)) return [];
    const total = connectionModels(saved).length;
    if (workerOf(saved) === who) {
      return [
        {
          id: app.id,
          name: appDisplayName(app.id, app.name, t),
          modelId: saved.modelId,
          planId: saved.billingGroup,
          primary: true,
          extraCount: Math.max(0, total - 1),
          saved,
        },
      ];
    }
    const companion = (saved.models ?? []).find(
      (item) => item.modelId && characterOfModel(item.modelId) === who,
    );
    return companion
      ? [
          {
            id: app.id,
            name: appDisplayName(app.id, app.name, t),
            modelId: companion.modelId,
            planId: companion.billingGroup,
            primary: false,
            extraCount: 0,
            saved,
          },
        ]
      : [];
  });
  // 名片上写的是「她再去接入会用什么」，和接入屏问的是同一处：没挑过就沿用
  // 接好的那份，不拿一个默认的出来说「要重新接入」。
  // 她接着好几个应用时说的是头一个，点「去接入」也是带着这一个过去。
  // 退役的应用接不了，「去接入」不往那儿带。
  const first =
    jobs.find((job) => job.primary && !isRetiredApp(job.id)) ??
    jobs.find((job) => !isRetiredApp(job.id));
  const modelId = joinModel(who, ids, first?.saved, picks);
  const model = models.find((item) => item.id === modelId);
  const plans = useMemo(() => plansOf(model), [model]);
  const kept = first
    ? [
        { modelId: first.modelId, billingGroup: first.planId },
        ...(first.saved.models ?? []),
      ].find((item) => item.modelId === modelId)?.billingGroup
    : undefined;
  const planId = model
    ? (pickedPlan(model, picks) ??
      (kept && plans.some((item) => item.id === kept)
        ? kept
        : chooseBillingGroup(model, "")))
    : "";
  const plan = plans.find((item) => item.id === planId);
  const prices = pricesOf(model, plan?.ratio, plan?.pricing);
  // 站点没给单一的官方价时，看它是不是分档或者按次收费的。
  const tiered = prices ? null : tieredPricesOf(model, plan?.ratio, fx);
  const priced = !!prices || !!tiered;
  const currency = currencyOf(model);
  const money = (value: number) => yuan(value, currency);
  const amount = (value: number | null) =>
    value === null ? t("screens.card.unknown") : money(value);

  const planName = (id: string) =>
    planLabelOf(models, id) ??
    (id === DEFAULT_BILLING_GROUP ? t("configuration.defaultGroupLabel") : id);
  // 省多少按站点报的倍率算：倍率本身就是相对这个型号的基础价打的折。
  const saving = (ratio: number | null | undefined, hasPlanPricing = false) =>
    savingLabel(t, savingOf(ratio, modelId, hasPlanPricing));

  const now = saving(plan?.ratio, !!plan?.pricing);
  const best = (id: string) =>
    bestSavingLabel(
      t,
      models.find((item) => item.id === id)?.billing?.groups,
      id,
    );
  const says =
    who === "new"
      ? t("screens.card.say.new")
      : !model
        ? t("screens.card.say.none")
        : !plans.length
          ? t("screens.card.say.noPlans")
          : !now
            ? t("screens.card.say.noPrice", { plan: planName(planId) })
            : plans.length === 1
              ? t("screens.card.say.one", { discount: now })
              : t("screens.card.say.many", {
                  plan: planName(planId),
                  discount: now,
                });

  // 名片上改的是「下次接入用什么」。已经接好的应用不会被悄悄改掉；只有
  // 再接入一次真的会换型号或方案时才提醒。
  const stale = jobs
    .filter((job) => job.primary)
    .some((job) => {
      const next = joinModel(who, ids, job.saved, picks);
      if (next !== job.modelId) return true;
      const wanted = pickedPlan(
        models.find((item) => item.id === next),
        picks,
      );
      return !!wanted && !!job.planId && wanted !== job.planId;
    });

  return (
    <Drawer
      open={open}
      testId="kaifan-card"
      label={t("screens.card.title", { name })}
      {...drawerSpeaker(who, "happy", t)}
      says={says}
      onClose={onClose}
      foot={
        model && (
          <button
            type="button"
            className="go"
            data-testid="kaifan-card-join"
            onClick={() => onJoin(first?.id)}
          >
            {t("screens.card.join", { name })}
          </button>
        )
      }
    >
      {who !== "new" && (
        <section>
          <h4>{t("screens.card.good")}</h4>
          <div className="opts">
            {[1, 2, 3].map((index) => (
              <span className="chip" key={index}>
                {t(`roster.${who}.good${index}`)}
              </span>
            ))}
          </div>
        </section>
      )}
      {ids.length > 0 && (
        <section>
          <h4>{t("screens.card.model")}</h4>
          <div className="opts">
            {ids.map((id) => {
              const note = models.find((item) => item.id === id)?.description;
              return (
                <button
                  key={id}
                  type="button"
                  className="op"
                  aria-pressed={id === modelId}
                  onClick={() => {
                    sound.tick();
                    onModel(id);
                  }}
                >
                  <b>{modelDisplayName(id)}</b>
                  {best(id) && <i data-testid="kaifan-card-best">{best(id)}</i>}
                  {note && <small>{note}</small>}
                </button>
              );
            })}
          </div>
        </section>
      )}
      {plans.length > 0 && (
        <section>
          <h4>
            {t("screens.card.plan")}
            {plans.length > 1 && <small>{t("screens.card.planHint")}</small>}
          </h4>
          <div className="opts">
            {plans.map((item) => (
              <button
                key={item.id}
                type="button"
                className="op"
                aria-pressed={item.id === planId}
                disabled={plans.length === 1}
                onClick={() => {
                  sound.tick();
                  onPlan(modelId, item.id);
                }}
              >
                {item.cheapest && <em>{t("screens.card.cheapest")}</em>}
                <b>{planName(item.id)}</b>
                {item.subscription && <i>{t("screens.card.subscription")}</i>}
                {item.appOnly && <i>{t("screens.card.appOnly")}</i>}
                <small>
                  {saving(item.ratio, !!item.pricing) ||
                    t("screens.card.noRatio")}
                </small>
              </button>
            ))}
          </div>
          {plans.some(
            (item) =>
              item.discount?.kind === "off" || item.discount?.kind === "over",
          ) && <p className="nt">{t("screens.card.planNote")}</p>}
        </section>
      )}
      {model && prices && (
        <details>
          <summary className="lnk">{t("screens.card.prices")}</summary>
          <div className="kv" data-testid="kaifan-card-prices">
            <span>{t("screens.card.perMillion")}</span>
            <b>{t("screens.card.input")}</b>
            <b>{t("screens.card.output")}</b>
            <span>{t("screens.card.official")}</span>
            <b>{amount(prices.officialInput)}</b>
            <b>{amount(prices.officialOutput)}</b>
            <span>{t("screens.card.thisPlan")}</span>
            <b>{amount(prices.planInput)}</b>
            <b>{amount(prices.planOutput)}</b>
          </div>
        </details>
      )}
      {model && tiered && (
        <details>
          <summary className="lnk">{t("screens.card.prices")}</summary>
          {tiered.unit === "tokens" ? (
            <div className="kv" data-testid="kaifan-card-prices">
              <span>{t("screens.card.perMillion")}</span>
              <b>{t("screens.card.input")}</b>
              <b>{t("screens.card.output")}</b>
              {tiered.tiers.map((tier, index) => (
                <Fragment key={index}>
                  {tier.name && <i>{tier.name}</i>}
                  <span>{t("screens.card.official")}</span>
                  <b>{money(tier.officialInput)}</b>
                  <b>{money(tier.officialOutput)}</b>
                  <span>{t("screens.card.thisPlan")}</span>
                  <b>{amount(tier.planInput)}</b>
                  <b>{amount(tier.planOutput)}</b>
                </Fragment>
              ))}
            </div>
          ) : (
            <div className="kv kv1" data-testid="kaifan-card-prices">
              <span>{t("screens.card.perRequest")}</span>
              <b />
              {tiered.tiers.map((tier, index) => (
                <Fragment key={index}>
                  {tier.name && <i>{tier.name}</i>}
                  <span>{t("screens.card.official")}</span>
                  <b>{money(tier.official)}</b>
                  <span>{t("screens.card.thisPlan")}</span>
                  <b>{amount(tier.plan)}</b>
                </Fragment>
              ))}
            </div>
          )}
          {tiered.tiers.length > 1 && (
            <p className="nt">{t("screens.card.tierNote")}</p>
          )}
        </details>
      )}
      {model && !priced && (
        <p className="nt" data-testid="kaifan-card-prices">
          {t("screens.card.noPrices")}
        </p>
      )}
      <section>
        <h4>{t("screens.card.jobs")}</h4>
        {jobs.length ? (
          <ul className="jobs">
            {jobs.map((job) => (
              <li key={job.id}>
                <b>{job.name}</b>
                <span>
                  {modelDisplayName(job.modelId)}
                  {job.planId && ` · ${planName(job.planId)}`}
                  {!job.primary && ` · ${t("screens.card.broughtJob")}`}
                  {job.primary &&
                    job.extraCount > 0 &&
                    ` · ${t("screens.card.moreModels", { count: job.extraCount })}`}
                </span>
              </li>
            ))}
          </ul>
        ) : (
          <p className="nt">{t("screens.card.noJobs")}</p>
        )}
        {stale && <p className="nt warn">{t("screens.card.stale")}</p>}
      </section>
    </Drawer>
  );
}
