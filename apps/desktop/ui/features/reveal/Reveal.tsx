import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { modelDisplayName } from "../../domain/model-profiles/profile";
import { appDisplayName, findApp } from "../../domain/workbench/appCatalog";
import type { Joined } from "../../domain/configuration/joined";
import { ROSTER, portraitOf } from "../../domain/roster/roster";
import { prefersCalm, sound } from "../../platform/sound/sound";
import { useTyped } from "../../shared/useTyped";

interface Props {
  /** 刚接好的那一次；没有就不显示。 */
  joined: Joined | null;
  /** 正在替用户打开应用。 */
  opening: boolean;
  /** 刚才替用户打开，没打开成。 */
  openFailed: boolean;
  /** 有可领取的试用奖励时，在接入完成页提供一个直达账本领取的按钮。 */
  claimableRewards?: number;
  onOpenRewards?: () => void;
  onOpen: () => void;
  onHome: () => void;
}

/**
 * 角色登场：接好之后她亮个相，说一句自己的话，再告诉用户现在是什么情况。
 * 只说做到了的：设置写好了；应用替你打开了才说打开了。
 */
export function Reveal({
  joined,
  opening,
  openFailed,
  claimableRewards = 0,
  onOpenRewards,
  onOpen,
  onHome,
}: Props) {
  const { t } = useTranslation();
  const [settled, setSettled] = useState(false);
  const who = joined?.who ?? "ds";
  const quote = useTyped(
    joined
      ? t("screens.reveal.quote", { quote: t(`roster.${who}.quote`) })
      : "",
    46,
  );

  const root = useRef<HTMLDivElement>(null);
  const shown = !!joined;
  useEffect(() => {
    if (shown) root.current?.focus();
  }, [shown]);

  useEffect(() => {
    if (!joined) return;
    setSettled(prefersCalm());
    sound.impact();
    sound.whoosh(0.02);
    const timer = setTimeout(() => {
      setSettled(true);
      sound.ok();
    }, 1900);
    return () => clearTimeout(timer);
  }, [joined]);

  if (!joined) return null;
  const character = ROSTER[who];
  const app = findApp(joined.toolId);
  const appName = appDisplayName(joined.toolId, app?.name ?? joined.toolId, t);
  const name = t(`roster.${who}.name`);
  const art = portraitOf(who);
  const terminal = joined.terminal;
  const activeModels = (
    joined.models?.length ? joined.models : [joined.modelId]
  ).filter((id, index, all) => !!id && all.indexOf(id) === index);
  const extraModels = activeModels.filter((id) => id !== joined.modelId);
  const extraList =
    extraModels.length <= 4
      ? extraModels.map(modelDisplayName).join(t("screens.listSeparator"))
      : t("screens.reveal.modelsMore", {
          models: extraModels
            .slice(0, 3)
            .map(modelDisplayName)
            .join(t("screens.listSeparator")),
          count: extraModels.length,
        });

  // 后端说得出为什么没打开，就说那一句；说不出才用笼统的。
  const note =
    joined.why && !joined.opened
      ? `screens.why.${joined.why}`
      : `screens.reveal.${
          openFailed
            ? "openFailed"
            : (joined.opened ? "opened" : "written") +
              (terminal ? "Terminal" : "")
        }`;
  return (
    <div
      className="reveal on"
      role="dialog"
      aria-modal="true"
      aria-label={t("screens.reveal.done")}
      data-testid="kaifan-reveal"
      ref={root}
      tabIndex={-1}
      style={{ ["--c" as string]: character.color }}
    >
      <div className="rv-bg" style={{ backgroundImage: `url(${art})` }} />
      <div className="rv-g">{character.brand.toUpperCase()}</div>
      <div className="rv-art">{art && <img src={art} alt="" />}</div>
      <div className="rv-bar" />
      <div className="rv-bar b2" />
      <div className="rv-txt">
        <p className="rv-k" style={{ ["--i" as string]: 0 }}>
          {t("screens.reveal.kicker")}
        </p>
        <h2 className="rv-n" style={{ ["--i" as string]: 1 }}>
          {name}
        </h2>
        {character.brand && (
          <span className="rv-b" style={{ ["--i" as string]: 2 }}>
            {character.brand.toUpperCase()}
          </span>
        )}
        <p className="rv-q" style={{ ["--i" as string]: 3 }}>
          {quote}
        </p>
        <div className={settled ? "rv-res glass show" : "rv-res glass"}>
          <p>
            <b>{t("screens.reveal.done")}</b>
            <span>{t(note, { app: appName })}</span>
            {extraModels.length > 0 && (
              <em data-testid="kaifan-reveal-models">
                {t("screens.reveal.multiReady", {
                  app: appName,
                  count: activeModels.length,
                  models: extraList,
                })}
              </em>
            )}
            {joined.skipped.length > 0 && (
              <em>
                {t("screens.reveal.skipped", {
                  models: joined.skipped
                    .map(modelDisplayName)
                    .join(t("screens.listSeparator")),
                })}
              </em>
            )}
            {joined.toolId === "cursorpp" && (
              <em data-testid="kaifan-reveal-pick">
                {t("screens.reveal.pickCursorpp", {
                  name,
                  model: joined.modelId,
                })}
              </em>
            )}
            {(joined.toolId === "claude_code" ||
              joined.toolId === "codex_desktop") && (
              <em data-testid="kaifan-reveal-first-run">
                {t("screens.reveal.firstRun", { app: appName })}
              </em>
            )}
            {joined.imageMcp === "connected" && (
              <em data-testid="kaifan-reveal-image-mcp">
                {t("screens.reveal.imageMcpConnected")}
              </em>
            )}
            {joined.imageMcp === "failed" && (
              <em data-testid="kaifan-reveal-image-mcp-failed">
                {t("screens.reveal.imageMcpFailed")}
              </em>
            )}
            {joined.toolId === "workbuddy" && (
              <em data-testid="kaifan-reveal-pick">
                {t("screens.reveal.pickWorkbuddy", {
                  name,
                  model: joined.modelId,
                })}
              </em>
            )}
            <small>
              {t(
                extraModels.length > 0
                  ? "screens.reveal.viaMany"
                  : "screens.reveal.via",
                {
                  name,
                  model: modelDisplayName(joined.modelId),
                  count: activeModels.length,
                },
              )}
            </small>
          </p>
          <div>
            {!joined.opened && (
              <button
                type="button"
                className="go"
                disabled={opening}
                onClick={onOpen}
              >
                {t(opening ? "screens.reveal.opening" : "screens.reveal.open", {
                  app: appName,
                })}
              </button>
            )}
            {claimableRewards > 0 && onOpenRewards && (
              <button
                type="button"
                className="go alt"
                data-testid="kaifan-reveal-rewards"
                onClick={onOpenRewards}
              >
                {t("screens.rewards.openFromReveal")}
              </button>
            )}
            <button
              type="button"
              className={joined.opened ? "go" : "go alt"}
              autoFocus={joined.opened}
              onClick={onHome}
            >
              {t("screens.backHome")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
