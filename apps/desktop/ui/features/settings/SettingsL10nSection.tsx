import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  LOCALIZATION_TOOL_IDS,
  type LocalizationToolId,
  type ToolLocalizationStatus,
} from "../../domain/localization/api";
import { useLocalization } from "../../domain/localization/useLocalization";
import {
  reportFault,
  type ReportedFault,
} from "../../platform/diagnostics/faults";
import { FaultNote } from "../../shared/FaultNote";

interface Props {
  appName: (toolId: string) => string;
}

function statusLabel(
  status: ToolLocalizationStatus | null,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string {
  if (!status) return t("screens.l10n.state.not_installed");
  if (status.state === "localized") {
    const key =
      status.appliedMode === "locale_only"
        ? "screens.l10n.state.localized_locale_only"
        : "screens.l10n.state.localized_full";
    return t(key, { version: status.appliedPackVersion || "zh-CN" });
  }
  return t(`screens.l10n.state.${status.state}`);
}

export function SettingsL10nSection({ appName }: Props) {
  const { t } = useTranslation();
  const l10n = useLocalization();
  const [fault, setFault] = useState<ReportedFault | null>(null);

  const proj = l10n.projection;
  const failed = proj?.phase === "failed" && !!l10n.errorCode;

  useEffect(() => {
    if (!failed || !l10n.errorCode) {
      setFault(null);
      return;
    }
    setFault(
      reportFault({
        area: "install",
        status: "failed",
        tool: l10n.activeTool || undefined,
        code: l10n.errorCode,
      }),
    );
  }, [failed, l10n.errorCode, l10n.activeTool, proj?.requestId]);

  const percent =
    l10n.busy && proj && proj.phase === "downloading" && proj.totalBytes > 0
      ? Math.min(
          100,
          Math.round((proj.downloadedBytes / proj.totalBytes) * 100),
        )
      : null;
  const sourceLabel = t(`screens.l10n.source.${proj?.source ?? "none"}`);

  return (
    <section data-testid="kaifan-settings-l10n">
      <div className="l10n-section-head">
        <h4>{t("screens.l10n.settingsTitle")}</h4>
        <button
          type="button"
          className="sb"
          disabled={l10n.busy || l10n.checking}
          data-testid="kaifan-settings-l10n-check"
          onClick={() => void l10n.checkUpdates()}
        >
          {t(l10n.checking ? "screens.l10n.checking" : "screens.l10n.check")}
        </button>
      </div>
      <p className="nt">{t("screens.l10n.settingsNote")}</p>

      {LOCALIZATION_TOOL_IDS.map((toolId: LocalizationToolId) => {
        const status = l10n.toolStatus(toolId);
        const isActive = l10n.busy && l10n.activeTool === toolId;
        const canUpdate =
          status?.state === "localized" &&
          !!status.availablePackVersion &&
          status.availablePackVersion !== status.appliedPackVersion;
        const activeCopy =
          isActive && proj
            ? proj.phase === "downloading" && percent !== null
              ? t("screens.l10n.phase.downloadingPercent", {
                  source: sourceLabel,
                  percent,
                })
              : t(`screens.l10n.phase.${proj.phase}`, { source: sourceLabel })
            : statusLabel(status, t);

        return (
          <div
            className="set l10n-row"
            key={toolId}
            data-testid={`kaifan-settings-l10n-${toolId}`}
          >
            <span>
              {appName(toolId)}
              <small className="l10n-status">{activeCopy}</small>
              {isActive && percent !== null && (
                <div className="l10n-progress" aria-hidden="true">
                  <div
                    className="l10n-progress-fill"
                    style={{ width: `${percent}%` }}
                  />
                </div>
              )}
            </span>
            <span className="ask">
              {isActive ? (
                proj?.canCancel ? (
                  <button
                    type="button"
                    className="sb"
                    onClick={() => void l10n.cancel()}
                  >
                    {t("screens.l10n.cancel")}
                  </button>
                ) : null
              ) : (
                <>
                  {status?.installed &&
                    status.supported &&
                    (status.state !== "localized" || canUpdate) && (
                      <button
                        type="button"
                        className="sb"
                        disabled={l10n.busy}
                        data-testid={`kaifan-settings-l10n-apply-${toolId}`}
                        onClick={() => void l10n.apply(toolId)}
                      >
                        {canUpdate
                          ? t("screens.l10n.updatePack", {
                              version: status.availablePackVersion,
                            })
                          : t(
                              status.state === "needs_reapply"
                                ? "screens.l10n.reapply"
                                : "screens.l10n.apply",
                            )}
                      </button>
                    )}
                  {status?.canRestore && (
                    <button
                      type="button"
                      className="sb"
                      disabled={l10n.busy}
                      data-testid={`kaifan-settings-l10n-restore-${toolId}`}
                      onClick={() => void l10n.restore(toolId)}
                    >
                      {t("screens.l10n.restore")}
                    </button>
                  )}
                </>
              )}
            </span>
          </div>
        );
      })}

      {failed && l10n.errorCode && (
        <p className="nt l10n-error" role="alert">
          {t(`screens.l10n.fail.${l10n.errorCode}`, {
            defaultValue: t("screens.l10n.fail.generic"),
          })}
        </p>
      )}
      <FaultNote fault={fault} />
    </section>
  );
}
