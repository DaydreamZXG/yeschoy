import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AccountModel } from "../../domain/account/session";
import type { ActivationToolId } from "../../domain/configuration/activation";
import {
  buildAutoImageMcpInput,
  supportsAutoImageMcp,
} from "../../domain/image-mcp/imageMcpApi";
import type {
  ConnectionResponse,
  ToolConnection,
} from "../../domain/configuration/connections";
import type { OpenResult } from "../../domain/configuration/launchApi";
import type { AccountLineId } from "../../domain/account/lineId";
import { appDisplayName, findApp } from "../../domain/workbench/appCatalog";
import type { CardPicks } from "../../domain/configuration/cardInfo";
import { JoinPick } from "./JoinPick";
import { JoinWork } from "./JoinWork";
import { useJoinActivate, type Joined } from "./joinActivate";
import { useJoinPricing } from "./joinPricing";
import { useJoinScan } from "./joinScan";
import type { ProviderPreset } from "../../domain/station/providers";
import { ROSTER, type RosterId } from "../../domain/roster/roster";
import { stationKind } from "../../domain/diagnostics/report";
import { isDismissKey, useBackdropDismiss } from "../../shared/dismiss";

export type { Joined };

interface Props {
  open: boolean;
  lineId: AccountLineId;
  /** 这个站上的模型。 */
  models: AccountModel[];
  /** 首页现在陪着用户的人：默认就让她去。 */
  current: RosterId;
  connections: ToolConnection[];
  /** 在名片上挑过的型号和方案。 */
  picks: CardPicks;
  /** 现在连的是一家内置的云厂商时，是哪一家。 */
  preset?: ProviderPreset | null;
  /** 从某个应用的格子点进来时，先选中它。 */
  initialApp?: ActivationToolId;
  onClose: () => void;
  onJoined: (result: Joined) => void;
  /** 登录不算数了：去重新连站点。 */
  onReconnect: () => void;
  /** 把一个应用改回接入之前的样子（上次没做完、或者被别的工具改过时给这条路）。 */
  onUndo: (toolId: ActivationToolId) => Promise<ConnectionResponse>;
  /** 打开已经接好的应用（退役的应用只剩这条路）。 */
  onOpen?: (toolId: ActivationToolId) => Promise<OpenResult>;
  /** 接入做完（不管成没成）之后，让外面重新读一遍应用的状态。 */
  onSettled: () => void;
}

/**
 * 接入：选一个应用，选一个人，点一下。写设置、打开应用、出了岔子怎么办，
 * 都由她来说。
 *
 * 这里只管编排：电脑上有什么应用归 `joinScan`，型号和价格方案归 `joinPricing`，
 * 点下去之后的事归 `joinActivate`；画面分成「选」（JoinPick）和「办」（JoinWork）两屏。
 */
export function Join({
  open,
  lineId,
  models,
  current,
  connections,
  picks,
  preset = null,
  initialApp,
  onClose,
  onJoined,
  onReconnect,
  onUndo,
  onOpen,
  onSettled,
}: Props) {
  const { t } = useTranslation();
  // 不常用的应用默认收着；「别的应用」不接入，只给要填的地址。
  const [moreApps, setMoreApps] = useState(false);
  const [other, setOther] = useState(false);
  // Cursor++ 是用户自己装的第三方插件：默认允许修改它的配置，用户也可手动取消。
  const [cursorppAllowed, setCursorppAllowed] = useState(true);
  // Codex / Claude Code 在站点配有可用生图分组时默认顺带注入生图 MCP，用户可取消。
  const [injectImageMcp, setInjectImageMcp] = useState(true);

  const scan = useJoinScan({ connections, lineId, preset });
  const { app } = scan;
  const pricing = useJoinPricing({
    open,
    app,
    lineId,
    models,
    current,
    saved: scan.saved,
    picks,
  });
  const autoImageMcp = useMemo(
    () => (supportsAutoImageMcp(app) ? buildAutoImageMcpInput(models) : null),
    [app, models],
  );
  const appName = appDisplayName(app, findApp(app)?.name ?? app, t);
  const activate = useJoinActivate({
    open,
    lineId,
    line: stationKind(lineId, preset),
    scan,
    pricing,
    appName,
    imageMcp: injectImageMcp ? autoImageMcp : null,
    onJoined,
    onReconnect,
    onUndo,
    onOpen,
    onSettled,
  });
  const name = t(`roster.${pricing.who}.name`);
  const { working, undoing, undone, outcome, waiting } = activate;
  useEffect(() => {
    setCursorppAllowed(true);
    setInjectImageMcp(true);
  }, [app, open]);

  // 每次打开都重新看一遍电脑上有哪些应用，并回到「选」这一步。
  useEffect(() => {
    if (!open) return;
    activate.restart();
    scan.restart(initialApp);
    pricing.restart(connections.find((item) => item.toolId === initialApp));
    setOther(false);
    // 不常用的每次打开都先收着；上次展开过不算数。
    setMoreApps(false);
    void scan.look();
    // 只在打开的那一下重置：开着的时候目录刷新不该把用户选好的冲掉。
  }, [open]);

  const stage =
    working || undoing || undone || outcome || waiting ? "work" : "pick";

  // 用户去官网装应用了：他一回到这个窗口就自己再找一遍，不用他点「重新检查」。
  const away = open && stage === "pick" && scan.missing;
  const { look } = scan;
  useEffect(() => {
    if (!away) return;
    const again = () => void look(true);
    window.addEventListener("focus", again);
    return () => window.removeEventListener("focus", again);
  }, [away, look]);

  // 打开时把焦点带进面板，关掉时还给原来的按钮；换到「正在接」时也留在面板里。
  const panel = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!open) return;
    const opener = document.activeElement;
    return () => {
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, [open]);
  useEffect(() => {
    if (open) panel.current?.focus();
  }, [open, stage]);

  // 按下和松开都在面板外面才收起；把窗口点回前台的那一下也不算（见 `shared/dismiss`）。
  const backdrop = useBackdropDismiss(onClose, !working);

  return (
    <div
      className={open ? "sheet on" : "sheet"}
      data-testid="kaifan-join"
      data-stage={stage}
      {...(open ? {} : { inert: "" })}
      {...backdrop}
    >
      <section
        className="panel glass jn"
        role="dialog"
        aria-modal="true"
        aria-label={t("screens.join.title")}
        style={{ ["--c" as string]: ROSTER[pricing.who].color }}
        ref={panel}
        tabIndex={-1}
        onKeyDown={(event) => {
          if (isDismissKey(event.nativeEvent) && !working) onClose();
        }}
      >
        {!working && (
          <button
            type="button"
            className="x"
            aria-label={t("screens.close")}
            onClick={onClose}
          >
            ×
          </button>
        )}
        {stage === "pick" ? (
          <JoinPick
            lineId={lineId}
            preset={preset}
            connections={connections}
            picks={picks}
            scan={scan}
            pricing={pricing}
            activate={activate}
            appName={appName}
            name={name}
            onReconnect={onReconnect}
            onOpen={onOpen}
            other={other}
            setOther={setOther}
            moreApps={moreApps}
            setMoreApps={setMoreApps}
            cursorppAllowed={cursorppAllowed}
            setCursorppAllowed={setCursorppAllowed}
            autoImageMcp={autoImageMcp}
            injectImageMcp={injectImageMcp}
            setInjectImageMcp={setInjectImageMcp}
          />
        ) : (
          <JoinWork
            scan={scan}
            pricing={pricing}
            activate={activate}
            appName={appName}
            name={name}
            onClose={onClose}
          />
        )}
      </section>
    </div>
  );
}
