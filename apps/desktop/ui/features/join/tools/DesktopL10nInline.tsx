import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  isLocalizationToolId,
  type LocalizationToolId,
} from "../../../domain/localization/api";
import { useLocalization } from "../../../domain/localization/useLocalization";
import {
  reportFault,
  type ReportedFault,
} from "../../../platform/diagnostics/faults";
import { FaultNote } from "../../../shared/FaultNote";

interface Props {
  toolId: string;
  appName: string;
}

export function DesktopL10nInline({ toolId, appName }: Props) {
  const { t } = useTranslation();
  const l10n = useLocalization();
  const [fault, setFault] = useState<ReportedFault | null>(null);

  const validTool: LocalizationToolId | null = isLocalizationToolId(toolId)
    ? toolId
    : null;
  const status = validTool ? l10n.toolStatus(validTool) : null;
  const isActive =
    validTool !== null && l10n.busy && l10n.activeTool === validTool;
  const failedHere =
    validTool !== null &&
    l10n.projection?.phase === "failed" &&
    l10n.activeTool === validTool &&
    !!l10n.errorCode;

  useEffect(() => {
    if (!failedHere || !validTool || !l10n.errorCode) {
      setFault(null);
      return;
    }
    setFault(
      reportFault({
        area: "install",
        status: "failed",
        tool: validTool,
        version: status?.appVersion || undefined,
        code: l10n.errorCode,
      }),
    );
  }, [
    failedHere,
    validTool,
    l10n.errorCode,
    l10n.projection?.requestId,
    status?.appVersion,
  ]);

  if (!validTool || !status || !status.supported || !status.installed) {
    return null;
  }

  const proj = l10n.projection;
  const percent =
    isActive && proj && proj.phase === "downloading" && proj.totalBytes > 0
      ? Math.min(
          100,
          Math.round((proj.downloadedBytes / proj.totalBytes) * 100),
        )
      : null;

  const sourceLabel = t(`screens.l10n.source.${proj?.source ?? "none"}`);
  const activeText =
    isActive && proj
      ? proj.phase === "downloading" && percent !== null
        ? t("screens.l10n.phase.downloadingPercent", {
            source: sourceLabel,
            percent,
          })
        : t(`screens.l10n.phase.${proj.phase}`, { source: sourceLabel })
      : null;

  const failText =
    failedHere && l10n.errorCode
      ? t(`screens.l10n.fail.${l10n.errorCode}`, {
          defaultValue: t("screens.l10n.fail.generic"),
        })
      : null;

  const summary =
    activeText ??
    failText ??
    (status.state === "localized"
      ? t(
          status.appliedMode === "locale_only"
            ? "screens.l10n.inlineDoneLocale"
            : "screens.l10n.inlineDoneFull",
          {
            app: appName,
            version: status.appliedPackVersion || "zh-CN",
          },
        )
      : status.state === "needs_reapply"
        ? t("screens.l10n.inlineReapply", { app: appName })
        : t("screens.l10n.inlinePrompt", { app: appName }));

  return (
    <div
      className="mend l10n-inline"
      role="note"
      data-testid={`kaifan-join-l10n-${validTool}`}
    >
      <div className="l10n-inline-head">
        <span>{summary}</span>
        <span className="l10n-inline-actions">
          {isActive ? (
            proj?.canCancel ? (
              <button
                type="button"
                className="sm"
                onClick={() => void l10n.cancel()}
              >
                {t("screens.l10n.cancel")}
              </button>
            ) : null
          ) : status.state === "localized" ? (
            status.canRestore ? (
              <button
                type="button"
                className="sm"
                disabled={l10n.busy}
                onClick={() => void l10n.restore(validTool)}
              >
                {t("screens.l10n.restore")}
              </button>
            ) : null
          ) : (
            <button
              type="button"
              className="sm"
              disabled={l10n.busy}
              onClick={() => void l10n.apply(validTool)}
            >
              {t(
                failedHere
                  ? "screens.l10n.retry"
                  : status.state === "needs_reapply"
                    ? "screens.l10n.reapply"
                    : "screens.l10n.apply",
              )}
            </button>
          )}
        </span>
      </div>
      {isActive && percent !== null && (
        <div className="l10n-progress" aria-hidden="true">
          <div
            className="l10n-progress-fill"
            style={{ width: `${percent}%` }}
          />
        </div>
      )}
      <FaultNote fault={fault} />
    </div>
  );
}
