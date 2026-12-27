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
 * 多模型一键配置区：预设组合 + 已选总览条 + 按角色（模型厂商）统一选价格分组与批量勾选型号。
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
    along,
    frozen,
    room,
    moved,
    selectedVendors,
    bestSavingFor,
    rolePlansOf,
    rolePlanOf,
    roleWithSaving,
    bring,
    bringRole,
    replanRole,
    makePrimary,
    removePrimary,
  } = pricing;

  const [query, setQuery] = useState("");
  const [trayExpanded, setTrayExpanded] = useState(false);
  const [expanded, setExpanded] = useState<Partial<Record<RosterId, boolean>>>(
    {},
  );

  useEffect(() => {
    setQuery("");
    setTrayExpanded(false);
    setExpanded({});
  }, [appName]);

  // 默认型号那一家没有别的型号时也留一行，好在这里挑她的分组（上面不再摆下拉框）。
  const primaryRow =
    room === "many" &&
    selectedVendors.includes(who) &&
    rolePlansOf(who).length > 1;
  const companionGroups = useMemo(() => {
    const bucket = new Map<RosterId, string[]>();
    if (primaryRow) bucket.set(who, []);
    for (const id of companions) {
      const owner = characterOfModel(id);
      if (!selectedVendors.includes(owner)) continue;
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
  }, [along, companions, people, selectedVendors, primaryRow, who]);

  const trimmed = query.trim();
  const visibleGroups = useMemo(
    () =>
      companionGroups
        .map((group) => ({
          ...group,
          ids: trimmed
            ? group.ids.filter(
                (id) =>
                  modelMatchesQuery(id, trimmed) ||
                  t(`roster.${group.who}.name`)
                    .toLowerCase()
                    .includes(trimmed.toLowerCase()) ||
                  ROSTER[group.who].brand
                    .toLowerCase()
                    .includes(trimmed.toLowerCase()),
              )
            : group.ids,
        }))
        .filter(
          (group) => group.ids.length > 0 || (!trimmed && group.who === who),
        ),
    [companionGroups, t, trimmed, who],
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
  const TRAY_LIMIT = 5;
  const hiddenCount = Math.max(0, brought.length - TRAY_LIMIT);
  const shownBrought =
    trayExpanded || hiddenCount === 0 ? brought : brought.slice(0, TRAY_LIMIT);

  const toggleExpanded = (role: RosterId) => {
    setExpanded((prev) => ({ ...prev, [role]: !prev[role] }));
  };

  return (
    <section className="along" data-testid="kaifan-join-along">
      <div className="along-head">
        <div className="along-heading">
          <div className="along-title">
            <b>{t("screens.join.multiTitle", { app: appName })}</b>
            <span className="along-badge" data-testid="kaifan-join-total-count">
              {t("screens.join.totalSelected", { count: totalSelected })}
            </span>
          </div>
          <small className="along-hint">{t("screens.join.multiHint")}</small>
        </div>
      </div>

      <div className="along-subbar">
        <div className="selected-tray" data-testid="kaifan-join-selected-tray">
          <span
            className="selected-pill is-primary"
            data-who={who}
            style={{ ["--c" as string]: ROSTER[who].color }}
          >
            <em>{t("screens.join.defaultBadge")}</em>
            <b>{modelDisplayName(modelId)}</b>
            {brought.length > 0 && !frozen(modelId) && (
              <button
                type="button"
                className="pill-remove"
                aria-label={t("screens.join.removeModel", {
                  model: modelDisplayName(modelId),
                })}
                onClick={() => {
                  sound.tick();
                  removePrimary();
                }}
              >
                ×
              </button>
            )}
          </span>
          {shownBrought.map((id) => {
            const owner = characterOfModel(id);
            const label = modelDisplayName(id);
            const locked = frozen(id);
            return (
              <span
                key={id}
                className="selected-pill"
                data-who={owner}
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
          {hiddenCount > 0 && (
            <button
              type="button"
              className="selected-tray-more"
              data-testid="kaifan-join-tray-toggle"
              aria-expanded={trayExpanded}
              onClick={() => {
                sound.tick();
                setTrayExpanded((open) => !open);
              }}
            >
              {trayExpanded
                ? t("screens.join.trayCollapse")
                : t("screens.join.trayMore", { count: hiddenCount })}
            </button>
          )}
        </div>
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

      <div className="along-groups">
        {visibleGroups.map((group) => {
          const roleName = t(`roster.${group.who}.name`);
          const roleOffers = rolePlansOf(group.who);
          const hasMoved = group.ids.some((id) => along(id) && moved(id));
          const showRolePlan =
            room === "many" && (roleOffers.length > 1 || hasMoved);
          const allGroupOn =
            group.ids.length > 0 && group.ids.every((id) => along(id));
          const canClearGroup = group.ids.some(
            (id) => along(id) && !frozen(id),
          );
          const singleModel = group.ids.length === 1;
          const planOnly = group.ids.length === 0;
          const isOpen = trimmed.length > 0 || !!expanded[group.who];
          return (
            <div
              key={group.who}
              className="along-group"
              data-open={isOpen ? "" : undefined}
              data-who={group.who}
              style={{ ["--c" as string]: ROSTER[group.who].color }}
            >
              <div className="along-group-head">
                <div className="along-group-label">
                  <i className="along-dot" aria-hidden="true" />
                  <b>{roleName}</b>
                  <small>{ROSTER[group.who].brand.toUpperCase()}</small>
                  {!planOnly && (
                    <span
                      className="along-group-count"
                      data-active={group.selected > 0 ? "" : undefined}
                    >
                      {group.selected}/{group.ids.length}
                    </span>
                  )}
                </div>
                <div className="along-group-actions">
                  {showRolePlan &&
                    (roleOffers.length <= 4 ? (
                      <div
                        className="role-plan-pills"
                        role="radiogroup"
                        data-testid={`kaifan-join-role-plan-${group.who}`}
                        aria-label={t("screens.join.rolePlan", {
                          name: roleName,
                        })}
                      >
                        {roleOffers.map((groupId) => {
                          const active = rolePlanOf(group.who) === groupId;
                          return (
                            <button
                              key={groupId}
                              type="button"
                              role="radio"
                              aria-checked={active}
                              className="role-plan-pill"
                              data-testid={`kaifan-join-role-plan-${group.who}-${groupId}`}
                              onClick={() => {
                                sound.tick();
                                replanRole(group.who, groupId);
                              }}
                            >
                              {roleWithSaving(group.who, groupId)}
                            </button>
                          );
                        })}
                      </div>
                    ) : (
                      <select
                        className="inp join-select along-role-plan"
                        data-testid={`kaifan-join-role-plan-${group.who}`}
                        aria-label={t("screens.join.rolePlan", {
                          name: roleName,
                        })}
                        value={rolePlanOf(group.who)}
                        onChange={(event) =>
                          replanRole(group.who, event.target.value)
                        }
                      >
                        {roleOffers.map((groupId) => (
                          <option key={groupId} value={groupId}>
                            {roleWithSaving(group.who, groupId)}
                          </option>
                        ))}
                      </select>
                    ))}
                  {!planOnly && (!allGroupOn || canClearGroup) && (
                    <button
                      type="button"
                      className="along-role-toggle"
                      data-testid={`kaifan-join-role-toggle-${group.who}`}
                      aria-pressed={allGroupOn}
                      onClick={() => {
                        sound.tick();
                        bringRole(group.who, !allGroupOn);
                      }}
                    >
                      {t(
                        singleModel
                          ? allGroupOn
                            ? "screens.join.roleClearOne"
                            : "screens.join.roleSelectOne"
                          : allGroupOn
                            ? "screens.join.roleClearGroup"
                            : "screens.join.roleSelectAll",
                      )}
                    </button>
                  )}
                  {!planOnly && (
                    <button
                      type="button"
                      className="along-role-expand"
                      data-testid={`kaifan-join-role-expand-${group.who}`}
                      aria-expanded={isOpen}
                      onClick={() => {
                        sound.tick();
                        toggleExpanded(group.who);
                      }}
                    >
                      <span>
                        {t(
                          isOpen
                            ? "screens.join.roleCollapseModels"
                            : "screens.join.roleExpandModels",
                        )}
                      </span>
                      <span className="along-role-caret" aria-hidden="true">
                        {isOpen ? "▴" : "▾"}
                      </span>
                    </button>
                  )}
                </div>
              </div>
              {isOpen && !planOnly && (
                <div
                  className="along-group-panel"
                  data-testid={`kaifan-join-role-models-${group.who}`}
                >
                  <ul className="model-chips">
                    {group.ids.map((id) => {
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
                        </li>
                      );
                    })}
                  </ul>
                </div>
              )}
            </div>
          );
        })}
        {visibleGroups.length === 0 && trimmed.length > 0 && (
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
