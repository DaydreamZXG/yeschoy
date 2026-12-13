import { useTranslation } from "react-i18next";
import { modelDisplayName } from "../../domain/model-profiles/profile";
import type { JoinPricing } from "./joinPricing";

interface Props {
  pricing: JoinPricing;
  retired: boolean;
  appName: string;
}

/** 除了她，还能一起带上的型号。退役的应用不能再接，所以不列。 */
export function JoinAlong({ pricing, retired, appName }: Props) {
  const { t } = useTranslation();
  const {
    companions,
    listed,
    brought,
    plansOf,
    along,
    frozen,
    room,
    moved,
    extraPlan,
    billingGroup,
    withSaving,
    planName,
    toggleAlong,
    bring,
    replan,
  } = pricing;
  return (
    <>
      {!retired && companions.length > 0 && (
        <div className="along" data-testid="kaifan-join-along">
          <button
            type="button"
            className="sm"
            aria-expanded={listed}
            onClick={toggleAlong}
          >
            {brought.length > 0
              ? t("screens.join.along", { count: brought.length })
              : t("screens.join.alongNone")}
            {listed ? " ▴" : " ▾"}
          </button>
          {listed && (
            <ul>
              {companions.map((id) => {
                const offer = plansOf(id);
                const on = along(id);
                const label = modelDisplayName(id);
                return (
                  <li key={id}>
                    <label>
                      <input
                        type="checkbox"
                        checked={on}
                        disabled={frozen(id)}
                        onChange={(event) => bring(id, event.target.checked)}
                      />
                      {label}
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
                          {offer.map((group) => (
                            <option key={group} value={group}>
                              {withSaving(planName(group), id, group)}
                            </option>
                          ))}
                        </select>
                      )}
                  </li>
                );
              })}
            </ul>
          )}
          {listed && room === "sameKey" && (
            <small>{t("screens.join.alongSameKey", { app: appName })}</small>
          )}
        </div>
      )}
    </>
  );
}
