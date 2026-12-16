import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  modelDisplayName,
  modelMatchesQuery,
} from "../../domain/model-profiles/profile";
import {
  ROSTER,
  characterOfModel,
  type RosterId,
} from "../../domain/roster/roster";
import { sound } from "../../platform/sound/sound";
import type { JoinPricing } from "./joinPricing";

interface Props {
  pricing: JoinPricing;
  retired: boolean;
  appName: string;
}

/**
 * 多模型一键配置区：预设组合 + 已选总览条 + 按同学分组的型号胶囊。
 * 退役的应用不能再接，所以不列；只支持单模型的应用（如 Cline / Hermes）给一句清晰说明。
 */
export function JoinAlong({ pricing, retired, appName }: Props) {
  const { t } = useTranslation();
  const {
    usable,
    people,
    who,
    modelId,
    companions,
    brought,
    recommendedCompanions,
    recommendedOn,
    allSelectableCompanions,
    allOn,
    canClearBrought,
    plansOf,
    along,
    frozen,
    room,
    moved,
    extraPlan,
    billingGroup,
    withSaving,
    bestSavingFor,
    planName,
    bring,
    replan,
    bringRecommended,
    bringAll,
    clearBrought,
    makePrimary,
  } = pricing;

  const [tab, setTab] = useState<"all" | RosterId>("all");
  const [query, setQuery] = useState("");

  useEffect(() => {
    setTab("all");
    setQuery("");
  }, [appName]);

  const companionGroups = useMemo(() => {
    const bucket = new Map<RosterId, string[]>();
    for (const id of companions) {
      const owner = characterOfModel(id);
      const list = bucket.get(owner);
      if (list) list.push(id);
      else bucket.set(owner, [id]);
    }
    const order = people.filter((id) => bucket.has(id));
    for (const owner of bucket.keys()) {
      if (!order.includes(owner)) order.push(owner);
    }
    return order.map((owner) => {
      const ids = bucket.get(owner) ?? [];
      return {
        who: owner,
        ids,
        selected: ids.filter(along).length,
      };
    });
  }, [along, companions, people]);

  const activeTab =
    tab === "all" || companionGroups.some((group) => group.who === tab)
      ? tab
      : "all";

  const trimmed = query.trim();
  const visibleGroups = useMemo(
    () =>
      companionGroups
        .filter((group) => activeTab === "all" || group.who === activeTab)
        .map((group) => ({
          ...group,
          ids: trimmed
            ? group.ids.filter(
                (id) =>
                  modelMatchesQuery(id, trimmed) ||
                  t(`roster.${group.who}.name`)
                    .toLowerCase()
                    .includes(trimmed.toLowerCase()),
              )
            : group.ids,
        }))
        .filter((group) => group.ids.length > 0),
    [activeTab, companionGroups, t, trimmed],
  );

  if (retired) return null;

  if (room === "one" && usable.length > 1) {
    return (
      <p className="along-single" data-testid="kaifan-join-single-only">
        {t("screens.join.singleModelOnly", { app: appName })}
      </p>
    );
  }

  if (!modelId || companions.length === 0) return null;

  const totalSelected = 1 + brought.length;
  const totalSelectable = 1 + allSelectableCompanions.length;

  return (
    <section className="along" data-testid="kaifan-join-along">
      <div className="along-head">
        <div className="along-title">
          <b>{t("screens.join.multiTitle", { app: appName })}</b>
          <span className="along-badge" data-testid="kaifan-join-total-count">
            {t("screens.join.totalSelected", { count: totalSelected })}
          </span>
          <small>{t("screens.join.multiHint")}</small>
        </div>
        <div className="join-presets">
          {recommendedCompanions.length > 0 && (
            <button
              type="button"
              className="sm"
              data-testid="kaifan-join-preset-recommended"
              aria-pressed={recommendedOn}
              onClick={() => {
                sound.tick();
                bringRecommended();
              }}
            >
              {t("screens.join.presetRecommended")}
            </button>
          )}
          {allSelectableCompanions.length > 1 && (
            <button
              type="button"
              className="sm"
              data-testid="kaifan-join-preset-all"
              aria-pressed={allOn}
              onClick={() => {
                sound.tick();
                bringAll();
              }}
            >
              {t("screens.join.presetAll", { count: totalSelectable })}
            </button>
          )}
          {canClearBrought && (
            <button
              type="button"
              className="sm"
              data-testid="kaifan-join-preset-clear"
              onClick={() => {
                sound.tick();
                clearBrought();
              }}
            >
              {t("screens.join.presetOnlyPrimary")}
            </button>
          )}
        </div>
      </div>

      <div className="selected-tray" data-testid="kaifan-join-selected-tray">
        <span
          className="selected-pill is-primary"
          style={{ ["--c" as string]: ROSTER[who].color }}
        >
          <em>{t("screens.join.defaultBadge")}</em>
          <b>{modelDisplayName(modelId)}</b>
        </span>
        {brought.map((id) => {
          const owner = characterOfModel(id);
          const label = modelDisplayName(id);
          const locked = frozen(id);
          return (
            <span
              key={id}
              className="selected-pill"
              style={{ ["--c" as string]: ROSTER[owner].color }}
            >
              <button
                type="button"
                className="pill-star"
                title={t("screens.join.setAsDefault", { model: label })}
                aria-label={t("screens.join.setAsDefault", { model: label })}
                onClick={() => {
                  sound.tick();
                  makePrimary(id);
                }}
              >
                ☆
              </button>
              <b>{label}</b>
              {!locked && (
                <button
                  type="button"
                  className="pill-remove"
                  aria-label={t("screens.join.removeModel", { model: label })}
                  onClick={() => {
                    sound.tick();
                    bring(id, false);
                  }}
                >
                  ×
                </button>
              )}
            </span>
          );
        })}
      </div>

      {(companionGroups.length > 1 || companions.length > 8) && (
        <div className="along-toolbar">
          {companionGroups.length > 1 && (
            <div
              className="along-tabs"
              role="tablist"
              aria-label={t("screens.join.filterByClassmate")}
            >
              <button
                type="button"
                role="tab"
                className="along-tab"
                aria-selected={activeTab === "all"}
                onClick={() => setTab("all")}
              >
                {t("screens.join.filterAll")}
                <small>{companions.length}</small>
              </button>
              {companionGroups.map((group) => (
                <button
                  key={group.who}
                  type="button"
                  role="tab"
                  className="along-tab"
                  style={{ ["--c" as string]: ROSTER[group.who].color }}
                  aria-selected={activeTab === group.who}
                  onClick={() => setTab(group.who)}
                >
                  <i className="along-dot" aria-hidden="true" />
                  {t(`roster.${group.who}.name`)}
                  {group.selected > 0 && (
                    <small>
                      {group.selected}/{group.ids.length}
                    </small>
                  )}
                </button>
              ))}
            </div>
          )}
          {companions.length > 8 && (
            <input
              type="search"
              className="inp along-search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t("screens.join.searchModels")}
              aria-label={t("screens.join.searchModels")}
            />
          )}
        </div>
      )}

      <div className="along-groups">
        {visibleGroups.map((group) => (
          <div
            key={group.who}
            className="along-group"
            style={{ ["--c" as string]: ROSTER[group.who].color }}
          >
            {activeTab === "all" && companionGroups.length > 1 && (
              <div className="along-group-head">
                <i className="along-dot" aria-hidden="true" />
                <b>{t(`roster.${group.who}.name`)}</b>
                <small>{ROSTER[group.who].brand.toUpperCase()}</small>
              </div>
            )}
            <ul className="model-chips">
              {group.ids.map((id) => {
                const offer = plansOf(id);
                const on = along(id);
                const label = modelDisplayName(id);
                const saving = bestSavingFor(id);
                return (
                  <li
                    key={id}
                    className="model-chip"
                    data-checked={on ? "" : undefined}
                  >
                    <label>
                      <input
                        type="checkbox"
                        checked={on}
                        disabled={frozen(id)}
                        onChange={(event) => {
                          sound.tick();
                          bring(id, event.target.checked);
                        }}
                      />
                      <span className="model-chip-name">{label}</span>
                      {saving && (
                        <span className="model-chip-save">{saving}</span>
                      )}
                    </label>
                    {on &&
                      room === "many" &&
                      (offer.length > 1 || moved(id)) && (
                        <select
                          className="inp"
                          aria-label={t("screens.join.alongPlan", {
                            model: label,
                          })}
                          value={extraPlan(id, billingGroup)}
                          onChange={(event) => replan(id, event.target.value)}
                        >
                          {offer.map((groupId) => (
                            <option key={groupId} value={groupId}>
                              {withSaving(planName(groupId), id, groupId)}
                            </option>
                          ))}
                        </select>
                      )}
                  </li>
                );
              })}
            </ul>
          </div>
        ))}
        {visibleGroups.length === 0 && (
          <p className="along-empty">{t("screens.join.noMatchingModels")}</p>
        )}
      </div>

      {room === "sameKey" && (
        <small className="along-same-key">
          {t("screens.join.alongSameKey", { app: appName })}
        </small>
      )}
    </section>
  );
}
