import type { Dispatch, SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import type { ActivationToolId } from "../../domain/configuration/activation";
import type { AutoImageMcpInput } from "../../domain/image-mcp/imageMcpApi";
import type { OpenResult } from "../../domain/configuration/launchApi";
import { modelDisplayName } from "../../domain/model-profiles/profile";
import type { JoinActivate } from "./joinActivate";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import { joinToolExtras } from "./tools";

interface Props {
  scan: JoinScan;
  pricing: JoinPricing;
  activate: JoinActivate;
  appName: string;
  /** 她的名字。 */
  name: string;
  onReconnect: () => void;
  onOpen?: (toolId: ActivationToolId) => Promise<OpenResult>;
  cursorppAllowed: boolean;
  setCursorppAllowed: Dispatch<SetStateAction<boolean>>;
  autoImageMcp: AutoImageMcpInput | null;
  injectImageMcp: boolean;
  setInjectImageMcp: Dispatch<SetStateAction<boolean>>;
}

/** 底栏：这次点下去会怎样的一句话，加上「接入」「安装」「改回原样」这几个按钮。 */
export function JoinFooter({
  scan,
  pricing,
  activate,
  appName,
  name,
  onReconnect,
  onOpen,
  cursorppAllowed,
  setCursorppAllowed,
  autoImageMcp,
  injectImageMcp,
  setInjectImageMcp,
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
  const extras = joinToolExtras(app);
  const Consent = extras.Consent;
  const actionReady = !missing || (absent && selfInstall);
  const showConsent = !!Consent && actionReady;
  const showImageMcp = !!autoImageMcp && !retired && actionReady;
  return (
    <div className="join-footer">
      {(showConsent || showImageMcp) && (
        <div className="join-consent">
          {showConsent && (
            <Consent
              checked={cursorppAllowed}
              onChange={setCursorppAllowed}
              installing={absent && selfInstall}
            />
          )}
          {showImageMcp && (
            <label className="cl-note" data-testid="kaifan-join-image-mcp">
              <input
                type="checkbox"
                data-testid="kaifan-join-image-mcp-toggle"
                checked={injectImageMcp}
                onChange={(event) => setInjectImageMcp(event.target.checked)}
              />{" "}
              {t(
                autoImageMcp.models.length > 1
                  ? "screens.join.imageMcpToggleMany"
                  : "screens.join.imageMcpToggleOne",
                {
                  model: autoImageMcp.defaultModel,
                  count: autoImageMcp.models.length,
                },
              )}
            </label>
          )}
        </div>
      )}
      <div className="pf">
        <p data-testid="kaifan-join-summary">
          {!modelId
            ? t("screens.join.nobody")
            : change && !broken
              ? t(`screens.join.already.${change}`, {
                  name,
                  app: appName,
                  was: worker ? t(`roster.${worker}.name`) : "",
                })
              : t("screens.join.summary", { name, app: appName })}
          {modelId && <em>{modelDisplayName(modelId)}</em>}
          {modelId && offered.length > 1 && !gone && (
            <em data-testid="kaifan-join-plan">{planName(billingGroup)}</em>
          )}
          {modelId && brought.length > 0 && (
            <em data-testid="kaifan-join-along-count">
              {t("screens.join.alongSummary", {
                count: brought.length,
              })}
            </em>
          )}
        </p>
        <i />
        {retired && onOpen && kept && !broken && (
          <button
            type="button"
            className="go"
            data-testid="kaifan-join-open-retired"
            disabled={reopening}
            onClick={() => void reopen()}
          >
            {t("screens.join.openRetired", { app: appName })}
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
                  ? "screens.settings.restoreAction"
                  : "screens.settings.removeAction",
              )}
            </button>
          )}
        {!modelId ? (
          <button
            type="button"
            className="go"
            data-testid="kaifan-join-auth-go"
            onClick={() => onReconnect()}
          >
            {t("screens.join.authGo")}
          </button>
        ) : absent && selfInstall ? (
          <button
            type="button"
            className="go"
            data-testid="kaifan-join-install-go"
            disabled={
              !modelId ||
              barred ||
              retired ||
              unpriced ||
              (!!extras.requiresConsent && !cursorppAllowed)
            }
            onClick={() => void fetchAndJoin()}
          >
            {t("screens.join.installGo", { app: appName })}
          </button>
        ) : missing && extras.noInstallGuide ? null : missing ? (
          <button
            type="button"
            className="go"
            onClick={() => fetcher.guide(app)}
          >
            {t(absent ? "screens.join.install" : "screens.join.reinstall", {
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
              (!!extras.requiresConsent && !cursorppAllowed)
            }
            onClick={() => void run()}
          >
            {t(
              broken
                ? `screens.join.mendGo.${broken}`
                : change
                  ? `screens.join.alreadyGo.${change}`
                  : brought.length > 0
                    ? "screens.join.goMany"
                    : "screens.join.go",
              {
                name,
                count: 1 + brought.length,
              },
            )}
          </button>
        )}
      </div>
    </div>
  );
}
