import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { installStep, joinStep } from "./joinOutcome";
import type { JoinActivate } from "./joinActivate";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import { chibiOf } from "../../domain/roster/roster";
import { undoFailed } from "../../domain/configuration/undo";
import { useTyped } from "../../shared/useTyped";
import { FaultNote } from "../../shared/FaultNote";

interface Props {
  scan: JoinScan;
  pricing: JoinPricing;
  activate: JoinActivate;
  appName: string;
  /** 她的名字。 */
  name: string;
  onClose: () => void;
}

/** 下载了多少，写成人看的大小。 */
const megabytes = (bytes: number) =>
  bytes >= 1024 ** 3
    ? `${(bytes / 1024 ** 3).toFixed(1)} GB`
    : `${Math.max(1, Math.round(bytes / 1024 ** 2))} MB`;

/** 「办」这一步：正在装、正在接、等系统安装、改回原样，以及办完（或没办成）之后她说的话。 */
export function JoinWork({
  scan,
  pricing,
  activate,
  appName,
  name,
  onClose,
}: Props) {
  const { t } = useTranslation();
  const { app, installationId, inTerminal } = scan;
  const { who, modelId, nextGroup, plan } = pricing;
  const {
    outcome,
    setOutcome,
    undone,
    setUndone,
    undoing,
    undoFault,
    waiting,
    installing,
    applying,
    working,
    task,
    fetcher,
    giveUp,
    confirmInstall,
    undo,
    regroup,
    proceed,
  } = activate;

  const step = joinStep(task.progress?.stage);
  // 第一次打开命令行应用，系统会先弹一个选文件夹的窗口，这一步等人、不计时。
  // 停在这儿好几秒了才提一句：平时一闪就过，不必说。
  const opening =
    applying &&
    task.progress?.stage === "opening_application" &&
    inTerminal(app, installationId);
  const [lingering, setLingering] = useState(false);
  useEffect(() => {
    if (!opening) return setLingering(false);
    const timer = setTimeout(() => setLingering(true), 4000);
    return () => clearTimeout(timer);
  }, [opening]);
  // 进度条照后端报的步数走，不自己编一个假的。
  const done = task.progress?.totalSteps
    ? Math.max(0.06, task.progress.completedSteps / task.progress.totalSteps)
    : 0.06;
  const fetched = fetcher.progress;
  const placing = installStep(fetched?.phase);
  const says = undoing
    ? t("screens.join.undoing", { app: appName, name })
    : undone
      ? t(`screens.settings.${undone}`, { app: appName })
      : outcome
        ? outcome.why
          ? t(`screens.why.${outcome.why}`, { app: appName })
          : t(`screens.join.say.${outcome.kind}`, {
              app: appName,
              name,
              ...plan,
            })
        : applying
          ? t("screens.join.working", { app: appName, name })
          : installing
            ? t(
                placing
                  ? "screens.join.installPlacing"
                  : "screens.join.installFetching",
                { app: appName, name },
              )
            : waiting
              ? t(
                  waiting.reasonCode === "installation_not_detected"
                    ? "screens.join.systemNotYet"
                    : "screens.join.systemWait",
                  { app: appName, name },
                )
              : "";
  const typed = useTyped(says);
  return (
    <div className="work on" aria-live="polite">
      <img
        src={chibiOf(
          who,
          undone
            ? undoFailed(undone)
              ? "panic"
              : "happy"
            : outcome
              ? outcome.mood
              : "idle",
        )}
        alt=""
      />
      <h3 data-testid="kaifan-join-says">{typed}</h3>
      <FaultNote
        fault={
          undone
            ? undoFailed(undone)
              ? undoFault
              : null
            : (outcome?.fault ?? null)
        }
      />
      {installing && !applying ? (
        <>
          <div className="pg">
            <i
              style={{
                width: `${Math.round(
                  Math.max(
                    0.06,
                    placing
                      ? 1
                      : fetched?.totalBytes
                        ? fetched.downloadedBytes / fetched.totalBytes
                        : 0,
                  ) * 100,
                )}%`,
              }}
            />
          </div>
          <ol className="cl">
            <li className={placing > 0 ? "ok" : undefined}>
              {t("screens.join.stepFetch")}
              {!placing && !!fetched?.totalBytes && (
                <small>
                  {megabytes(fetched.downloadedBytes)} /{" "}
                  {megabytes(fetched.totalBytes)}
                </small>
              )}
            </li>
            <li className={placing > 1 ? "ok" : undefined}>
              {t("screens.join.stepPlace")}
            </li>
            <li>{t("screens.join.stepJoin", { app: appName })}</li>
          </ol>
          <div className="ft">
            <i />
            <button
              type="button"
              className="go alt"
              disabled={!fetched?.canCancel || fetcher.stopping}
              onClick={() => void fetcher.stop()}
            >
              {t(
                fetcher.stopping
                  ? "screens.join.stopping"
                  : "screens.join.stop",
              )}
            </button>
          </div>
        </>
      ) : working ? (
        <>
          <div className="pg">
            <i style={{ width: `${Math.round(done * 100)}%` }} />
          </div>
          <ol className="cl">
            <li className={step > 0 ? "ok" : undefined}>
              {t("screens.join.stepLook", { app: appName })}
            </li>
            <li className={step > 1 ? "ok" : undefined}>
              {t("screens.join.stepRoute")}
            </li>
            <li className={step > 2 ? "ok" : undefined}>
              {t("screens.join.stepWrite")}
            </li>
            <li className={step > 3 ? "ok" : undefined}>
              {t(
                inTerminal(app, installationId)
                  ? "screens.join.stepCheck"
                  : "screens.join.stepOpen",
                { app: appName },
              )}
            </li>
          </ol>
          {lingering && (
            <p className="cl-note" data-testid="kaifan-join-folder">
              {t("screens.join.pickFolder")}
            </p>
          )}
          <div className="ft">
            <i />
            <button
              type="button"
              className="go alt"
              disabled={task.cancelRequested}
              onClick={() => void task.cancel()}
            >
              {t(
                task.cancelRequested
                  ? "screens.join.stopping"
                  : "screens.join.stop",
              )}
            </button>
          </div>
        </>
      ) : waiting ? (
        <div className="ft">
          <button
            type="button"
            className="go alt"
            onClick={() => void giveUp()}
          >
            {t("screens.join.systemDrop")}
          </button>
          <button
            type="button"
            className="go alt"
            onClick={() => fetcher.reopen(waiting)}
          >
            {t("screens.join.systemReopen")}
          </button>
          <i />
          <button
            type="button"
            className="go"
            autoFocus
            disabled={!modelId}
            onClick={() => void confirmInstall()}
          >
            {t("screens.join.systemDone")}
          </button>
        </div>
      ) : undoing ? (
        <div className="pg">
          <i style={{ width: "60%" }} />
        </div>
      ) : undone ? (
        <div className="ft">
          <i />
          {undoFailed(undone) ? (
            <>
              <button
                type="button"
                className="go alt"
                onClick={() => setUndone(null)}
              >
                {t("screens.join.back")}
              </button>
              <button
                type="button"
                className="go"
                autoFocus
                onClick={() => void undo()}
              >
                {t("screens.join.do.retry")}
              </button>
            </>
          ) : (
            <button type="button" className="go" autoFocus onClick={onClose}>
              {t("screens.join.undoneOk")}
            </button>
          )}
        </div>
      ) : (
        outcome && (
          <div className="ft">
            {!["pick", "none", "look"].includes(outcome.action) && (
              <button
                type="button"
                className="go alt"
                onClick={() => {
                  task.reset();
                  setOutcome(null);
                }}
              >
                {t("screens.join.back")}
              </button>
            )}
            {outcome.kind === "planBlocked" && nextGroup && (
              <button type="button" className="go alt" onClick={regroup}>
                {t("screens.join.do.planGone", plan)}
              </button>
            )}
            {outcome.action === "install" && (
              <button
                type="button"
                className="go alt"
                onClick={() => fetcher.guide(app)}
              >
                {t("screens.join.officialPage")}
              </button>
            )}
            <i />
            <button type="button" className="go" autoFocus onClick={proceed}>
              {t(`screens.join.do.${outcome.kind}`, {
                app: appName,
                ...plan,
              })}
            </button>
          </div>
        )
      )}
    </div>
  );
}
