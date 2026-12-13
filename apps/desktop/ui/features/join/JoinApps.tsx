import type { Dispatch, SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import type { ToolConnection } from "../../domain/configuration/connections";
import type { AccountLineId } from "../../domain/account/lineId";
import {
  RETIRED_APPS,
  WORKBENCH_APPS,
} from "../../domain/workbench/appCatalog";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import { sound } from "../../platform/sound/sound";
import { workerOf } from "../../domain/configuration/connectionState";

interface Props {
  lineId: AccountLineId;
  connections: ToolConnection[];
  scan: JoinScan;
  pricing: JoinPricing;
  other: boolean;
  setOther: (on: boolean) => void;
  moreApps: boolean;
  setMoreApps: Dispatch<SetStateAction<boolean>>;
}

/** 「接入哪个应用」那一排按钮。 */
export function JoinApps({
  lineId,
  connections,
  scan,
  pricing,
  other,
  setOther,
  moreApps,
  setMoreApps,
}: Props) {
  const { t } = useTranslation();
  const { app, status, targets } = scan;
  // 不常用的收起来；接过的、现在选着的不收。装没装不算：找应用是慢慢找到的，
  // 按它来的话这一排会在用户眼前跳。
  const rare = WORKBENCH_APPS.filter(
    (item) =>
      !item.common &&
      item.id !== app &&
      // 名单里每个应用都有一行，没接过的那行写着 not_connected。
      !connections.some(
        (entry) => entry.toolId === item.id && entry.state !== "not_connected",
      ),
  ).map((item) => item.id);
  return (
    <div className="pickapps">
      {[
        ...WORKBENCH_APPS,
        ...RETIRED_APPS.filter(
          (item) =>
            item.id === app ||
            connections.some(
              (entry) =>
                entry.toolId === item.id && entry.state !== "not_connected",
            ),
        ),
      ].map((item) => {
        const found = targets.find((entry) => entry.toolId === item.id);
        const partial =
          status === "ready" && found?.status === "missing_runtime";
        const absent =
          status === "ready" && (!found || found.status === "not_found");
        const there = workerOf(
          connections.find((entry) => entry.toolId === item.id),
          lineId,
        );
        if (!moreApps && rare.includes(item.id)) return null;
        return (
          <button
            key={item.id}
            type="button"
            className={absent || partial ? "pa off" : "pa"}
            aria-pressed={!other && item.id === app}
            onClick={() => {
              scan.choose(item.id);
              setOther(false);
              pricing.clearChoice();
              sound.pop(520);
            }}
          >
            {item.icon && <img src={item.icon} alt="" />}
            {item.name}
            {absent && <small>{t("screens.join.absent")}</small>}
            {partial && <small>{t("screens.join.incomplete")}</small>}
            {there && !absent && !partial && (
              <small>{t(`roster.${there}.name`)}</small>
            )}
          </button>
        );
      })}
      {rare.length > 0 && (
        <button
          type="button"
          className="pa fold"
          aria-expanded={moreApps}
          onClick={() => setMoreApps((shown) => !shown)}
        >
          {moreApps
            ? t("screens.join.lessApps")
            : t("screens.join.moreApps", { count: rare.length })}
        </button>
      )}
      <button
        type="button"
        className="pa fold"
        aria-pressed={other}
        onClick={() => {
          // 这也是用户自己选的：晚回来的扫描不能把它换成别的应用。
          scan.claim();
          setOther(true);
          sound.pop(520);
        }}
      >
        {t("screens.join.otherApps")}
      </button>
    </div>
  );
}
