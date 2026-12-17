import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type {
  ConnectionResponse,
  ToolConnection,
} from "../../domain/configuration/connections";
import { DESKTOP_DOWNLOAD_PAGE_URL } from "../../domain/distribution/desktopDownload";
import { copyText } from "../../platform/clipboard";
import { isReasonCode } from "../../platform/ipc/contract";
import {
  purgeAllData,
  readLoginLaunch,
  setLoginLaunch,
} from "../../platform/ipc/desktop";
import {
  LANGUAGE_NAME,
  SUPPORTED_LANGUAGES,
  announceLanguageToNative,
  applyHtmlLang,
  storeLanguage,
  type Language,
} from "../../platform/i18n/language";
import { useDesktopUpdate } from "../../domain/update/UpdateProvider";
import type { CheckReport } from "../../domain/diagnostics/checkup";
import { Drawer } from "../../shared/Drawer";
import { FaultNote } from "../../shared/FaultNote";
import { SettingsL10nSection } from "./SettingsL10nSection";
import { decodeLoginLaunch } from "./loginLaunch";
import {
  reportFault,
  type ReportedFault,
} from "../../platform/diagnostics/faults";
import {
  drawerSpeaker,
  type Mood,
  type RosterId,
} from "../../domain/roster/roster";
import { isStationKeyLineId } from "../../domain/account/lineId";
import { askToQuit } from "../../shared/quitSignal";
import { isMuted, setMuted, sound } from "../../platform/sound/sound";
import {
  THEME_CHOICES,
  chooseTheme,
  currentTheme,
} from "../../platform/theme/theme";
import { undoKey } from "../../domain/configuration/undo";
import { connectionModels } from "../../domain/configuration/connectionState";
import { modelDisplayName } from "../../domain/model-profiles/profile";

type ToolId = ToolConnection["toolId"];

/**
 * 改回原样之前问的那句话。粘贴密钥接的应用用的是用户自己的那把密钥，
 * 客户端不会、也不该替他去站点作废，所以不说「停用密钥」。
 */
const askKey = (connection: ToolConnection | undefined) =>
  `screens.settings.ask${
    connection?.restoreMode === "original" ? "Restore" : "Remove"
  }${connection && isStationKeyLineId(connection.lineId) ? "OwnKey" : ""}`;

export interface Checkup {
  running: boolean;
  report: CheckReport | null;
  run: () => void;
}

interface Props {
  open: boolean;
  who: RosterId;
  /** 站点现在的情况：连着、没连、连不上、正在连。 */
  reach: "ok" | "out" | "off" | "wait";
  /** 连的是哪个站；内置线路没有地址可说。 */
  host: string | null;
  /** 是粘贴密钥连的，不是在浏览器里登录的。 */
  viaKey: boolean;
  connections: ToolConnection[];
  /** 正在改回原样的那个应用。 */
  restoring: ToolId | null;
  appName: (toolId: string) => string;
  checkup: Checkup;
  onConnect: () => void;
  /** 退出登录；成了回 true。 */
  onLogout: () => Promise<boolean>;
  onRestore: (toolId: ToolId) => Promise<ConnectionResponse>;
  onRepair: (toolId: ToolId) => void;
  onJoin: () => void;
  /** 当场收集诊断信息，写成给开发看的全文。 */
  onDiagnose: () => Promise<string>;
  onClose: () => void;
}

/** 刚做完的事她怎么说；没做成时带上那个错误，话下面显示错误码。 */
type Said = { text: string; mood: Mood; fault?: ReportedFault };

/**
 * 设置：换站点、体检、外观/声音/语言、把应用改回原样、更新、开机自启。
 *
 * 每一行都是「左边一句人话，右边一个按钮」。会改掉东西的两件事
 * （退出登录、把应用改回原样）点第一下只是问一句，说清后果，再点才做。
 */
export function Settings({
  open,
  who,
  reach,
  host,
  viaKey,
  connections,
  restoring,
  appName,
  checkup,
  onConnect,
  onLogout,
  onRestore,
  onRepair,
  onJoin,
  onDiagnose,
  onClose,
}: Props) {
  const { t, i18n } = useTranslation();
  const update = useDesktopUpdate();
  const [said, setSaid] = useState<Said | null>(null);
  const [asking, setAsking] = useState<"logout" | "purge" | ToolId | null>(
    null,
  );
  const [purging, setPurging] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [muted, setMute] = useState(isMuted);
  const [theme, setTheme] = useState(currentTheme);
  /** 开机自动启动：系统里现在是开是关。还没问到、或者问不出来是 `null`。 */
  const [loginLaunch, setLoginLaunchNow] = useState<boolean | null>(null);
  const [switchingLaunch, setSwitchingLaunch] = useState(false);
  /** 诊断信息：正在收集、收到的全文、复制成没成。 */
  const [diag, setDiag] = useState<{
    busy: boolean;
    text: string;
    copied: "yes" | "no" | null;
  }>({ busy: false, text: "", copied: null });
  useEffect(() => {
    if (open) return;
    setSaid(null);
    setAsking(null);
    setDiag({ busy: false, text: "", copied: null });
    // 关上就忘掉：下次打开重新问系统，问到之前不让拨。
    setLoginLaunchNow(null);
  }, [open]);

  // 每次打开都问一遍系统：用户可能在系统设置或任务管理器里把它关了。
  useEffect(() => {
    if (!open) return;
    let live = true;
    void (async () => {
      let enabled: boolean | null = null;
      try {
        enabled = decodeLoginLaunch(await readLoginLaunch());
      } catch {
        // 问不出来就是不知道，开关不让拨。
      }
      if (live && enabled !== null) setLoginLaunchNow(enabled);
    })();
    return () => {
      live = false;
    };
  }, [open]);

  const language = (SUPPORTED_LANGUAGES as readonly string[]).includes(
    i18n.language,
  )
    ? (i18n.language as Language)
    : "zh";
  const speak = (next: Language) => {
    if (next === language) return;
    // 先记下再切：切的过程里出了岔子，下次打开至少是用户选的那个。
    storeLanguage(next);
    applyHtmlLang(next);
    announceLanguageToNative(next);
    void i18n.changeLanguage(next);
  };

  // 彻底卸载：原生侧先把应用都改回去，有一个没改回去就什么都不删；成了就退出，
  // 退出之后由清理进程删掉剩下的文件。
  const purge = async () => {
    setAsking(null);
    setPurging(true);
    setSaid({ text: t("screens.settings.purge.working"), mood: "idle" });
    try {
      await purgeAllData();
      setSaid({ text: t("screens.settings.purge.leaving"), mood: "idle" });
    } catch (error) {
      const code = isReasonCode(error) ? error : "generic";
      setSaid({
        text: t(`screens.settings.purge.fail.${code}`, {
          defaultValue: t("screens.settings.purge.fail.generic"),
        }),
        mood: "panic",
        fault: reportFault({ area: "purge", code: String(error) }),
      });
      setPurging(false);
    }
  };

  // 开机自启：拨完以系统里的真实状态为准，没拨成说清是哪一种。
  const switchLoginLaunch = async () => {
    if (loginLaunch === null || switchingLaunch) return;
    const want = !loginLaunch;
    setAsking(null);
    setSwitchingLaunch(true);
    let failure: string | null = null;
    try {
      const now = decodeLoginLaunch(await setLoginLaunch(want));
      if (now === null) failure = "login_item_bad_reply";
      else {
        setLoginLaunchNow(now);
        if (now !== want) failure = "login_item_not_applied";
      }
    } catch (error) {
      failure = isReasonCode(error) ? error : "unknown_error";
    }
    setSwitchingLaunch(false);
    setSaid(
      failure === null
        ? {
            text: t(`screens.settings.loginLaunch.${want ? "on" : "off"}`),
            mood: "happy",
          }
        : {
            text: t(`screens.settings.loginLaunch.fail.${failure}`, {
              defaultValue: t("screens.settings.loginLaunch.fail.generic"),
            }),
            mood: "panic",
            fault: reportFault({ area: "autostart", code: failure }),
          },
    );
  };

  const logout = async () => {
    setLeaving(true);
    const done = await onLogout().catch(() => false);
    setLeaving(false);
    setAsking(null);
    setSaid(
      done
        ? { text: t("screens.settings.loggedOut"), mood: "idle" }
        : {
            text: t("screens.settings.logoutFailed"),
            mood: "panic",
            fault: reportFault({ area: "account", code: "logout_failed" }),
          },
    );
  };

  const restore = async (connection: ToolConnection) => {
    const app = appName(connection.toolId);
    setAsking(null);
    try {
      const result = await onRestore(connection.toolId);
      const key = undoKey(result, connection.restoreMode, connection.toolId);
      setSaid({
        text: t(`screens.settings.${key}`, { app }),
        mood: key === "restoreFailed" ? "panic" : "happy",
        ...(key === "restoreFailed" && {
          fault: reportFault({
            area: "restore",
            tool: connection.toolId,
            status: result.status,
            code: result.reasonCode || result.status,
          }),
        }),
      });
    } catch (error) {
      setSaid({
        text: t("screens.settings.restoreError", { app }),
        mood: "panic",
        fault: reportFault({
          area: "restore",
          tool: connection.toolId,
          code: error instanceof Error ? error.message : String(error),
        }),
      });
    }
  };

  const joined = connections.filter(
    (connection) =>
      connection.restoreMode !== "none" &&
      ["connected", "legacy", "changed", "recovery_pending"].includes(
        connection.state,
      ),
  );

  // —— 体检 ——
  const report = checkup.report;
  const checkSays = (): Said | null => {
    if (checkup.running)
      return { text: t("screens.settings.check.running"), mood: "idle" };
    if (!report) return null;
    if (report.verdict === "fine")
      return {
        text: t(
          report.apps === "unknown" || report.apps === "partial"
            ? "screens.settings.check.fineBlind"
            : "screens.settings.check.fine",
        ),
        mood: "happy",
      };
    return {
      text: t(`screens.settings.check.${report.verdict}`, {
        host: host ?? t("screens.settings.theStation"),
        apps: (report.verdict === "model" ? report.gone : report.repair)
          .map(appName)
          .join(t("screens.listSeparator")),
      }),
      mood: "panic",
    };
  };
  const act =
    !report || checkup.running
      ? null
      : report.action === "connect"
        ? { label: t("screens.settings.reconnect"), run: onConnect }
        : report.action === "again"
          ? { label: t("screens.settings.check.again"), run: checkup.run }
          : report.action === "repair" && report.repair[0]
            ? {
                label: t("screens.settings.check.repairGo", {
                  app: appName(report.repair[0]),
                }),
                run: () => onRepair(report.repair[0]!),
              }
            : report.action === "swap" && report.gone[0]
              ? {
                  label: t("screens.settings.check.swapGo", {
                    app: appName(report.gone[0]),
                  }),
                  run: () => onRepair(report.gone[0]!),
                }
              : report.action === "join"
                ? { label: t("screens.settings.check.join"), run: onJoin }
                : null;
  const mark = (state: "ok" | "bad" | "skip") => (
    <i className={`mk ${state}`} aria-hidden="true">
      {state === "ok" ? "✓" : state === "bad" ? "!" : "–"}
    </i>
  );

  // —— 更新 ——
  const p = update.projection;
  const percent =
    p.phase === "downloading" && p.totalBytes > 0
      ? Math.min(100, Math.round((p.downloadedBytes / p.totalBytes) * 100))
      : null;
  // 自己打的测试版没有更新地址，「再试一次」也查不到，直接让人去官网。
  const unconfigured =
    p.phase === "unavailable" && p.reasonCode === "updater_not_configured";
  const updateNote = unconfigured
    ? t("screens.settings.update.notConfigured")
    : p.phase === "available"
      ? t("screens.settings.update.available", { version: p.availableVersion })
      : p.phase === "downloading"
        ? percent === null
          ? t("screens.settings.update.downloading")
          : t("screens.settings.update.downloadingPercent", { percent })
        : t(
            `screens.settings.update.${p.phase === "idle" ? "checking" : p.phase}`,
          );
  const stuck = p.phase === "unavailable" || p.phase === "failed";
  // 更新没成也记一个错误；同一次检查或安装（同一个 requestId）只记一次。
  const [updateFault, setUpdateFault] = useState<ReportedFault | null>(null);
  const updateFailed = p.phase === "failed";
  useEffect(() => {
    setUpdateFault(
      updateFailed
        ? reportFault({ area: "update", status: "failed", code: p.reasonCode })
        : null,
    );
  }, [updateFailed, p.requestId, p.reasonCode]);

  // —— 诊断信息 ——
  // 复制之前也能先展开看看（第一次展开时去收集，不复制）。
  const diagnose = async (copy: boolean) => {
    if (diag.busy) return;
    setDiag((now) => ({ ...now, busy: true, copied: null }));
    const text = await onDiagnose().catch(() => "");
    const copied = !copy
      ? null
      : text && (await copyText(text))
        ? ("yes" as const)
        : ("no" as const);
    setDiag({ busy: false, text, copied });
  };

  // 最近发生的事优先说：刚做完的操作，其次是体检，最后才是开场白。
  const current =
    asking === "logout"
      ? { text: t("screens.settings.askLogout"), mood: "idle" as Mood }
      : asking === "purge"
        ? { text: t("screens.settings.purge.ask"), mood: "idle" as Mood }
        : asking
          ? {
              text: t(askKey(joined.find((c) => c.toolId === asking)), {
                app: appName(asking),
              }),
              mood: "idle" as Mood,
            }
          : (said ??
            checkSays() ?? {
              text: t("screens.settings.says"),
              mood: "happy" as Mood,
            });

  return (
    <Drawer
      open={open}
      testId="kaifan-settings"
      label={t("screens.nav.settings")}
      {...drawerSpeaker(who, current.mood, t)}
      says={current.text}
      onClose={onClose}
    >
      <FaultNote fault={(!asking && said?.fault) || null} />
      <section>
        <h4>{t("screens.settings.station")}</h4>
        <div className="set" data-testid="kaifan-settings-station">
          <span>
            {reach === "out"
              ? t("screens.nav.stationOut")
              : (host ?? t("screens.settings.builtin"))}
            {reach !== "out" && (
              <small>
                {reach === "off"
                  ? t("screens.nav.stationOff")
                  : reach === "wait"
                    ? t("screens.nav.stationChecking")
                    : t(
                        viaKey
                          ? "screens.settings.viaKey"
                          : "screens.settings.viaLogin",
                      )}
              </small>
            )}
          </span>
          <button type="button" className="sb" onClick={onConnect}>
            {t(
              reach === "out"
                ? "screens.home.outGo"
                : "screens.settings.switchStation",
            )}
          </button>
        </div>
        {reach === "ok" && (
          <div className="set">
            <span>
              {t("screens.settings.logout")}
              <small>{t("screens.settings.logoutNote")}</small>
            </span>
            {asking === "logout" ? (
              <span className="ask">
                <button
                  type="button"
                  className="sb warn"
                  disabled={leaving}
                  data-testid="kaifan-settings-logout-yes"
                  onClick={() => void logout()}
                >
                  {t("screens.settings.logoutYes")}
                </button>
                <button
                  type="button"
                  className="sb"
                  disabled={leaving}
                  onClick={() => setAsking(null)}
                >
                  {t("screens.settings.never")}
                </button>
              </span>
            ) : (
              <button
                type="button"
                className="sb"
                data-testid="kaifan-settings-logout"
                onClick={() => {
                  setSaid(null);
                  setAsking("logout");
                }}
              >
                {t("screens.settings.logoutAction")}
              </button>
            )}
          </div>
        )}
      </section>

      {/* 体检查出登录失效时首页会变成「没连站点」，结果和「重新连接」仍然要留着。 */}
      {(reach !== "out" || report || checkup.running) && (
        <section>
          <h4>{t("screens.settings.check.title")}</h4>
          <div className="set">
            <span>
              {t("screens.settings.check.name")}
              <small>{t("screens.settings.check.note")}</small>
            </span>
            <button
              type="button"
              className="sb"
              disabled={checkup.running}
              data-testid="kaifan-settings-check"
              onClick={() => {
                setSaid(null);
                setAsking(null);
                checkup.run();
              }}
            >
              {t(
                checkup.running
                  ? "screens.settings.check.busy"
                  : report
                    ? "screens.settings.check.rerun"
                    : "screens.settings.check.start",
              )}
            </button>
          </div>
          {report && !checkup.running && (
            <>
              <ul className="chk" data-testid="kaifan-settings-report">
                <li>
                  {mark(report.station === "ok" ? "ok" : "bad")}
                  {t(`screens.settings.check.station.${report.station}`)}
                </li>
                <li>
                  {mark(
                    report.login === "ok"
                      ? "ok"
                      : report.login === "skipped"
                        ? "skip"
                        : "bad",
                  )}
                  {t(`screens.settings.check.login.${report.login}`)}
                </li>
                <li>
                  {mark(
                    report.apps === "ok"
                      ? "ok"
                      : report.apps === "repair" || report.apps === "model"
                        ? "bad"
                        : "skip",
                  )}
                  {t(`screens.settings.check.apps.${report.apps}`, {
                    count:
                      report.apps === "repair"
                        ? report.repair.length
                        : report.apps === "model"
                          ? report.gone.length
                          : report.live,
                  })}
                </li>
              </ul>
              {act && (
                <button
                  type="button"
                  className="go"
                  data-testid="kaifan-settings-check-act"
                  onClick={act.run}
                >
                  {act.label}
                </button>
              )}
              <p className="nt">{t("screens.settings.check.copyHint")}</p>
            </>
          )}
        </section>
      )}

      <section>
        <h4>{t("screens.settings.look")}</h4>
        <div className="set" data-testid="kaifan-settings-theme">
          <span>{t("screens.settings.theme")}</span>
          <span className="ask">
            {THEME_CHOICES.map((id) => (
              <button
                type="button"
                className="sb"
                key={id}
                aria-pressed={theme === id}
                onClick={() => {
                  chooseTheme(id);
                  setTheme(id);
                }}
              >
                {t(`screens.settings.themeChoice.${id}`)}
              </button>
            ))}
          </span>
        </div>
        <div className="set">
          <span>{t("screens.settings.sound")}</span>
          <button
            type="button"
            className="tg"
            role="switch"
            aria-checked={!muted}
            aria-label={t("screens.settings.sound")}
            data-testid="kaifan-settings-sound"
            onClick={() => {
              setMuted(!muted);
              setMute(!muted);
              if (muted) sound.pop(620);
            }}
          />
        </div>
        <div className="set">
          <span>{t("screens.settings.language")}</span>
          <span className="ask">
            {SUPPORTED_LANGUAGES.map((id) => (
              <button
                type="button"
                className="sb"
                key={id}
                lang={id}
                aria-pressed={language === id}
                onClick={() => speak(id)}
              >
                {LANGUAGE_NAME[id]}
              </button>
            ))}
          </span>
        </div>
      </section>

      <SettingsL10nSection appName={appName} />

      {joined.length > 0 && (
        <section>
          <h4>{t("screens.settings.apps")}</h4>
          <p className="nt">{t("screens.settings.appsNote")}</p>
          {joined.map((connection) => {
            const original = connection.restoreMode === "original";
            const busy = restoring === connection.toolId;
            const activeModels = connectionModels(connection);
            const modelSummary =
              activeModels.length > 1
                ? t("screens.settings.appModelsMany", {
                    model: modelDisplayName(activeModels[0]),
                    count: activeModels.length,
                  })
                : activeModels.length === 1
                  ? modelDisplayName(activeModels[0])
                  : "";
            const fullList = activeModels
              .map(modelDisplayName)
              .join(t("screens.listSeparator"));
            return (
              <div
                className="set"
                key={connection.toolId}
                data-testid={`kaifan-settings-app-${connection.toolId}`}
              >
                <span title={activeModels.length > 1 ? fullList : undefined}>
                  {appName(connection.toolId)}
                  {modelSummary && <small>{modelSummary}</small>}
                </span>
                {asking === connection.toolId ? (
                  <span className="ask">
                    <button
                      type="button"
                      className="sb warn"
                      onClick={() => void restore(connection)}
                    >
                      {t(
                        original
                          ? "screens.settings.restoreYes"
                          : "screens.settings.removeYes",
                      )}
                    </button>
                    <button
                      type="button"
                      className="sb"
                      onClick={() => setAsking(null)}
                    >
                      {t("screens.settings.never")}
                    </button>
                  </span>
                ) : (
                  <button
                    type="button"
                    className="sb"
                    disabled={!!restoring}
                    onClick={() => {
                      setSaid(null);
                      setAsking(connection.toolId);
                    }}
                  >
                    {t(
                      busy
                        ? "screens.settings.restoring"
                        : original
                          ? "screens.settings.restoreAction"
                          : "screens.settings.removeAction",
                    )}
                  </button>
                )}
              </div>
            );
          })}
        </section>
      )}

      <section>
        <h4>{t("screens.settings.about")}</h4>
        <div className="set" data-testid="kaifan-settings-update">
          <span>
            {p.currentVersion
              ? t("screens.settings.update.version", {
                  version: p.currentVersion,
                })
              : t("screens.settings.update.versionUnknown")}
            <small role="status">{updateNote}</small>
          </span>
          {p.phase === "available" ? (
            <button type="button" className="sb hot" onClick={update.install}>
              {t("screens.settings.update.install")}
            </button>
          ) : (
            <button
              type="button"
              className="sb"
              disabled={update.working || p.phase === "idle" || unconfigured}
              onClick={update.check}
            >
              {t(
                stuck && !unconfigured
                  ? "screens.settings.update.retry"
                  : "screens.settings.update.check",
              )}
            </button>
          )}
        </div>
        {percent !== null && (
          <progress className="pg" value={percent} max={100} />
        )}
        {updateFailed && <FaultNote fault={updateFault} />}
        {stuck && (
          <p className="nt">
            {unconfigured ? "" : `${t("screens.settings.update.manual")} `}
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
        <div className="set" data-testid="kaifan-settings-diag">
          <span>
            {t("screens.settings.diag.name")}
            <small role="status">
              {t(
                diag.copied
                  ? `screens.settings.diag.copied.${diag.copied}`
                  : "screens.settings.diag.note",
              )}
            </small>
          </span>
          <button
            type="button"
            className="sb"
            disabled={diag.busy}
            data-testid="kaifan-settings-diag-copy"
            onClick={() => void diagnose(true)}
          >
            {t(
              diag.busy
                ? "screens.settings.diag.busy"
                : "screens.settings.diag.copy",
            )}
          </button>
        </div>
        <details
          className="diag-preview"
          open={diag.copied === "no" || undefined}
          onToggle={(event) => {
            if (event.currentTarget.open && !diag.text) void diagnose(false);
          }}
        >
          <summary className="lnk">
            {t("screens.settings.diag.preview")}
          </summary>
          {diag.text && (
            <pre data-testid="kaifan-settings-diag-text">{diag.text}</pre>
          )}
        </details>
      </section>
      <section>
        <h4>{t("screens.settings.purge.title")}</h4>
        <p className="nt">{t("screens.settings.purge.note")}</p>
        <div className="set" data-testid="kaifan-settings-purge">
          <span>{t("screens.settings.purge.label")}</span>
          {asking === "purge" ? (
            <span className="ask">
              <button
                type="button"
                className="sb warn"
                data-testid="kaifan-settings-purge-yes"
                onClick={() => void purge()}
              >
                {t("screens.settings.purge.yes")}
              </button>
              <button
                type="button"
                className="sb"
                onClick={() => setAsking(null)}
              >
                {t("screens.settings.never")}
              </button>
            </span>
          ) : (
            <button
              type="button"
              className="sb"
              data-testid="kaifan-settings-purge-action"
              disabled={purging || !!restoring}
              onClick={() => {
                setSaid(null);
                setAsking("purge");
              }}
            >
              {t(
                purging
                  ? "screens.settings.purge.busy"
                  : "screens.settings.purge.action",
              )}
            </button>
          )}
        </div>
      </section>
      <section>
        <div className="set" data-testid="kaifan-settings-login-launch">
          <span>
            {t("screens.settings.loginLaunch.label")}
            <small>{t("screens.settings.loginLaunch.note")}</small>
          </span>
          <button
            type="button"
            className="tg"
            role="switch"
            aria-checked={loginLaunch === true}
            aria-label={t("screens.settings.loginLaunch.label")}
            disabled={loginLaunch === null || switchingLaunch}
            data-testid="kaifan-settings-login-launch-switch"
            onClick={() => void switchLoginLaunch()}
          />
        </div>
        <div className="set" data-testid="kaifan-settings-quit">
          <span>
            {t("screens.settings.quit")}
            <small>{t("screens.settings.quitNote")}</small>
          </span>
          <button type="button" className="sb" onClick={askToQuit}>
            {t("screens.settings.quitAction")}
          </button>
        </div>
      </section>
    </Drawer>
  );
}
