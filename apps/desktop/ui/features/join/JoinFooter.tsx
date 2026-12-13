import type { Dispatch, SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import type { ActivationToolId } from "../configuration/activation";
import type { OpenResult } from "../configuration/launchApi";
import { modelDisplayName } from "../model-profiles/profile";
import type { JoinActivate } from "./joinActivate";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";

interface Props {
  scan: JoinScan;
  pricing: JoinPricing;
  activate: JoinActivate;
  appName: string;
  /** 她的名字。 */
  name: string;
  onOpen?: (toolId: ActivationToolId) => Promise<OpenResult>;
  cursorppAllowed: boolean;
  setCursorppAllowed: Dispatch<SetStateAction<boolean>>;
}

/** 底栏：这次点下去会怎样的一句话，加上「接入」「安装」「改回原样」这几个按钮。 */
export function JoinFooter({
  scan,
  pricing,
  activate,
  appName,
  name,
  onOpen,
  cursorppAllowed,
  setCursorppAllowed,
}: Props) {
  const { t } = useTranslation();
  const {
    app,
    status,
    saved,
    missing,
    absent,
    installationId,
    retired,
    kept,
    broken,
    barred,
  } = scan;
  const {
    modelId,
    change,
    worker,
    offered,
    gone,
    planName,
    billingGroup,
    brought,
    unpriced,
  } = pricing;
  const { selfInstall, reopening, reopen, undo, fetchAndJoin, fetcher, run } =
    activate;
  return (
    <div className="pf">
      <p data-testid="kaifan-join-summary">
        {!modelId
          ? t("kaifan.join.nobody")
          : change && !broken
            ? t(`kaifan.join.already.${change}`, {
                name,
                app: appName,
                was: worker ? t(`roster.${worker}.name`) : "",
              })
            : t("kaifan.join.summary", { name, app: appName })}
        {modelId && <em>{modelDisplayName(modelId)}</em>}
        {modelId && offered.length > 1 && !gone && (
          <em data-testid="kaifan-join-plan">{planName(billingGroup)}</em>
        )}
        {modelId && brought.length > 0 && (
          <em data-testid="kaifan-join-along-count">
            {t("kaifan.join.alongSummary", {
              count: brought.length,
            })}
          </em>
        )}
      </p>
      {app === "cursorpp" && !missing && (
        <label className="cl-note" data-testid="kaifan-join-cursorpp-consent">
          <input
            type="checkbox"
            checked={cursorppAllowed}
            onChange={(event) => setCursorppAllowed(event.target.checked)}
          />{" "}
          {t("kaifan.join.cursorppConsent")}
        </label>
      )}
      <i />
      {retired && onOpen && kept && !broken && (
        <button
          type="button"
          className="go"
          data-testid="kaifan-join-open-retired"
          disabled={reopening}
          onClick={() => void reopen()}
        >
          {t("kaifan.join.openRetired", { app: appName })}
        </button>
      )}
      {(broken || (retired && kept)) &&
        saved &&
        saved.restoreMode !== "none" && (
          <button
            type="button"
            className="go alt"
            data-testid="kaifan-join-undo"
            onClick={() => void undo()}
          >
            {t(
              saved.restoreMode === "original"
                ? "kaifan.settings.restoreAction"
                : "kaifan.settings.removeAction",
            )}
          </button>
        )}
      {absent && selfInstall ? (
        <button
          type="button"
          className="go"
          disabled={!modelId || barred || retired || unpriced}
          onClick={() => void fetchAndJoin()}
        >
          {t("kaifan.join.installGo", { app: appName })}
        </button>
      ) : missing && app === "cursorpp" ? null : missing ? (
        <button type="button" className="go" onClick={() => fetcher.guide(app)}>
          {t(absent ? "kaifan.join.install" : "kaifan.join.reinstall", {
            app: appName,
          })}
        </button>
      ) : (
        <button
          type="button"
          // 已经是她在干活、什么都没换：再接一次只是备着，不抢眼。
          className={change === "same" && !broken ? "go alt" : "go"}
          data-testid="kaifan-join-go"
          disabled={
            status !== "ready" ||
            !modelId ||
            !installationId ||
            barred ||
            retired ||
            unpriced ||
            (app === "cursorpp" && !cursorppAllowed)
          }
          onClick={() => void run()}
        >
          {t(
            broken
              ? `kaifan.join.mendGo.${broken}`
              : change
                ? `kaifan.join.alreadyGo.${change}`
                : "kaifan.join.go",
            {
              name,
            },
          )}
        </button>
      )}
    </div>
  );
}
