import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { DESKTOP_DOWNLOAD_PAGE_URL } from "../../domain/distribution/desktopDownload";
import { ROSTER, chibiOf, type RosterId } from "../../domain/roster/roster";
import {
  updateBusy,
  type UpdateProjection,
} from "../../domain/update/contract";
import { canRetryInstall } from "../../domain/update/scheduling";
import {
  reportFault,
  type ReportedFault,
} from "../../platform/diagnostics/faults";
import { quitDesktopAssistant } from "../../platform/ipc/desktop";
import { FaultNote } from "../../shared/FaultNote";
import { useTyped } from "../../shared/useTyped";

interface Props {
  open: boolean;
  who: RosterId;
  projection: UpdateProjection;
  onInstall: () => void;
  onCheck: () => void;
}

/**
 * 低于发布清单里 `minVersion` 的必升更新阻断层：不可按 Esc 或点空白处关闭。
 * 保留「重新下载 / 去官网手动下载 / 退出客户端」三条安全兜底，且不中断正在运行的本地转发。
 */
export function ForceUpdate({
  open,
  who,
  projection,
  onInstall,
  onCheck,
}: Props) {
  const { t } = useTranslation();
  const primary = useRef<HTMLButtonElement>(null);
  const [fault, setFault] = useState<ReportedFault | null>(null);
  const [quitting, setQuitting] = useState(false);

  const quitDirectly = () => {
    if (quitting || restarting) return;
    setQuitting(true);
    void quitDesktopAssistant(false).catch(() => {
      setQuitting(false);
    });
  };

  const failed = projection.phase === "failed";
  const unavailable = projection.phase === "unavailable";
  const downloading = projection.phase === "downloading";
  const restarting = projection.phase === "restarting";
  const checking = projection.phase === "checking";
  const busy = updateBusy(projection.phase);

  const percent =
    downloading && projection.totalBytes > 0
      ? Math.min(
          100,
          Math.round(
            (projection.downloadedBytes / projection.totalBytes) * 100,
          ),
        )
      : null;

  useEffect(() => {
    setFault(
      open && failed
        ? reportFault({
            area: "update",
            status: "failed",
            code: projection.reasonCode,
          })
        : null,
    );
  }, [failed, open, projection.reasonCode, projection.requestId]);

  useEffect(() => {
    if (open && !busy) primary.current?.focus();
  }, [busy, open]);

  const version = projection.availableVersion;
  const line = !open
    ? ""
    : checking
      ? t("screens.forceUpdate.checking")
      : downloading
        ? t("screens.forceUpdate.downloading", { version })
        : restarting
          ? t("screens.forceUpdate.restarting")
          : failed
            ? t("screens.forceUpdate.failed")
            : unavailable
              ? t("screens.forceUpdate.unavailable")
              : t("screens.forceUpdate.ask", { version });
  const typed = useTyped(line);

  if (!open) return null;

  const retryInstall = canRetryInstall(
    projection.phase,
    projection.availableVersion,
    projection.reasonCode,
  );
  const primaryAction = retryInstall ? onInstall : onCheck;
  const primaryLabel = checking
    ? t("screens.forceUpdate.workingChecking")
    : downloading
      ? t("screens.forceUpdate.workingDownloading")
      : restarting
        ? t("screens.forceUpdate.workingRestarting")
        : failed
          ? t(
              retryInstall
                ? "screens.forceUpdate.retryInstall"
                : "screens.forceUpdate.retryCheck",
            )
          : unavailable
            ? t("screens.forceUpdate.retryCheck")
            : t("screens.forceUpdate.install");

  const versionText = projection.currentVersion
    ? t("screens.forceUpdate.versionSpan", {
        current: projection.currentVersion,
        available: version,
      })
    : t("screens.forceUpdate.versionOnly", { available: version });

  return (
    <div
      className="sheet on top force-update-sheet"
      data-testid="kaifan-force-update"
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
        }
      }}
    >
      <div
        className="panel glass cnp force-update-panel"
        role="alertdialog"
        aria-modal="true"
        aria-label={t("screens.forceUpdate.title")}
      >
        <header className="dh">
          <img
            src={chibiOf(who, failed || unavailable ? "panic" : "idle")}
            alt=""
          />
          <div>
            <small
              className="who"
              style={{ ["--hc" as string]: ROSTER[who].color }}
            >
              {t(`roster.${who}.name`)}
              <small>{ROSTER[who].brand}</small>
            </small>
            <p aria-live="polite">{typed}</p>
          </div>
        </header>

        <div className="quote force-update-summary">
          <div className="force-update-head">
            <b>{versionText}</b>
            <span className="force-update-badge">
              {t("screens.forceUpdate.badge")}
            </span>
          </div>
          {projection.notes && (
            <p className="force-update-notes">{projection.notes}</p>
          )}
        </div>

        {(downloading || restarting) && (
          <div className="force-update-progress" role="status">
            <span className="force-update-status">
              {restarting
                ? t("screens.forceUpdate.restarting")
                : percent === null
                  ? t("screens.forceUpdate.downloading", { version })
                  : t("screens.forceUpdate.downloadingPercent", {
                      version,
                      percent,
                    })}
            </span>
            <progress
              className="pg"
              value={restarting ? 100 : (percent ?? undefined)}
              max={100}
            />
          </div>
        )}

        {failed && <FaultNote fault={fault} />}

        <p className="hint">{t("screens.forceUpdate.keepNote")}</p>

        {(failed || unavailable) && (
          <p className="hint force-update-manual">
            {t("screens.forceUpdate.manualHint")}{" "}
            <a
              className="lnk"
              href={DESKTOP_DOWNLOAD_PAGE_URL}
              target="_blank"
              rel="noreferrer"
            >
              {t("screens.settings.update.manualLink")}
            </a>
          </p>
        )}

        <div className="ft">
          <button
            type="button"
            className="sb force-update-quit"
            disabled={restarting || quitting}
            onClick={quitDirectly}
          >
            {t("screens.forceUpdate.quit")}
          </button>
          <i />
          <button
            type="button"
            className="go"
            ref={primary}
            disabled={busy}
            onClick={primaryAction}
          >
            {primaryLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
