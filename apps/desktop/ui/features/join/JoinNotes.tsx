import { useTranslation } from "react-i18next";
import { modelDisplayName } from "../../domain/model-profiles/profile";
import {
  WORKBENCH_APPS,
  appDisplayName,
} from "../../domain/workbench/appCatalog";
import type { JoinActivate } from "./joinActivate";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import {
  vendorName,
  type ProviderPreset,
} from "../../domain/station/providers";
import { joinToolExtras } from "./tools";
import { DesktopL10nInline } from "./tools/DesktopL10nInline";

interface Props {
  preset: ProviderPreset | null;
  scan: JoinScan;
  pricing: JoinPricing;
  activate: JoinActivate;
  appName: string;
}

/** 选好之后、点「接入」之前要让用户先看到的几句话（修、换方案、没装、指定了位置……）。 */
export function JoinNotes({ preset, scan, pricing, activate, appName }: Props) {
  const { t } = useTranslation();
  const { app, target, missing, absent, retired, barred, broken, elsewhere } =
    scan;
  const { unpriced, swapped, modelId, planName, billingGroup } = pricing;
  const { reopenFailed, spotting, spot, pointOut, forget, mode, selfInstall } =
    activate;
  const extras = joinToolExtras(app);
  const AbsentGuide = extras.AbsentGuide;
  // 没装的应用现在能怎么办：我们替他装、只能去官网装、官方没有适合这台电脑的
  // 安装包，或者装了但不完整。
  const need =
    extras.absentNeed ??
    (target?.manualLocation === "unavailable"
      ? "gone"
      : !absent
        ? "incomplete"
        : selfInstall
          ? "fetch"
          : mode === "unsupported"
            ? "unsupported"
            : "guided");
  return (
    <>
      {retired ? (
        <p className="mend" role="note" data-testid="kaifan-join-retired">
          {t(
            reopenFailed
              ? "screens.join.openRetiredFailed"
              : "screens.join.retired",
            { app: appName },
          )}
        </p>
      ) : barred && preset ? (
        <p className="mend" role="note" data-testid="kaifan-join-barred">
          {t("screens.join.onlyTools", {
            vendor: vendorName(preset, t),
            app: appName,
            apps: preset.onlyTools
              .map((tool) => {
                const item = WORKBENCH_APPS.find(({ id }) => id === tool);
                return item ? appDisplayName(item.id, item.name, t) : tool;
              })
              .join(t("screens.connect.listJoin")),
          })}
        </p>
      ) : (
        preset?.billing === "plan" && (
          <p className="mend" role="note" data-testid="kaifan-join-plan-risk">
            {t("screens.join.planRisk", {
              vendor: vendorName(preset, t),
              app: appName,
            })}
          </p>
        )
      )}
      {(unpriced || swapped) && (
        <p className="mend" role="note" data-testid="kaifan-join-app-only">
          {t(
            unpriced ? "screens.join.appOnlyNone" : "screens.join.appOnlySwap",
            {
              app: appName,
              model: modelDisplayName(modelId),
              from: swapped ? planName(swapped) : "",
              to: planName(billingGroup),
            },
          )}
        </p>
      )}
      {broken && (
        <p className="mend" role="note" data-testid="kaifan-join-mend">
          {t(`screens.join.mend.${broken}`, { app: appName })}
        </p>
      )}
      {elsewhere && (
        <p className="mend" role="note" data-testid="kaifan-join-elsewhere">
          {t("screens.join.mend.elsewhere", { app: appName })}
        </p>
      )}
      {!missing && target?.manualLocation === "in_use" && (
        <p className="mend" role="note" data-testid="kaifan-join-pinned">
          {t("screens.join.pinned", { app: appName })}
          <button
            type="button"
            className="sm"
            disabled={spotting}
            onClick={() => void pointOut()}
          >
            {t("screens.join.repoint")}
          </button>
          <button
            type="button"
            className="sm"
            disabled={spotting}
            onClick={() => void forget()}
          >
            {t("screens.join.unpin")}
          </button>
          {spot && (
            <span role="alert">
              {t(`screens.join.spot.${spot}`, { app: appName })}
            </span>
          )}
        </p>
      )}
      {missing && (
        <p className="mend" role="note" data-testid="kaifan-join-absent">
          {t(`screens.join.absentNote.${need}`, { app: appName })}
          {!extras.noManualLocation && (
            <button
              type="button"
              className="sm"
              disabled={spotting}
              onClick={() => void pointOut()}
            >
              {t("screens.join.pointOut")}
            </button>
          )}
          {spot && (
            <span role="alert">
              {t(`screens.join.spot.${spot}`, { app: appName })}
            </span>
          )}
        </p>
      )}
      {missing && AbsentGuide && <AbsentGuide />}
      {!missing && <DesktopL10nInline toolId={app} appName={appName} />}
    </>
  );
}
