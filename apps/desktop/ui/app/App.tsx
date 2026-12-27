import { whyOf } from "../features/join/joinOutcome";
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import {
  catalogLineFromSnapshot,
  initialAccountLineId,
  readAccountLinePreference,
  writeAccountLinePreference,
} from "../domain/account/accountLinePreference";
import { useAccountSession } from "../domain/account/useAccountSession";
import type { ActivationToolId } from "../domain/configuration/activation";
import {
  ConnectionProvider,
  useToolConnections,
} from "../domain/configuration/connections";
import { LocalizationProvider } from "../domain/localization/useLocalization";
import {
  isAccountLineId,
  isStationKeyLineId,
  type AccountLineId,
} from "../domain/account/lineId";
import { isImageGenerationModel } from "../domain/model-profiles/profile";
import { refreshModelCatalog } from "../domain/model-profiles/remoteCatalog";
import { ShutdownHost } from "../features/shutdown/Shutdown";
import { isMandatoryUpdate } from "../domain/update/contract";
import { useDesktopUpdate } from "../domain/update/UpdateProvider";
import { ForceUpdate } from "../features/update/ForceUpdate";
import {
  appDisplayName,
  appsForHome,
  findApp,
} from "../domain/workbench/appCatalog";
import { Boot } from "./Boot";
import { Card } from "../features/card/Card";
import {
  pickedModel,
  readCardPicks,
  storeCardPicks,
  type CardPicks,
} from "../domain/configuration/cardInfo";
import { Connect } from "../features/connect/Connect";
import { Fx, type FxHandle } from "./Fx";
import { Ledger } from "../features/ledger/Ledger";
import { useRewards } from "../features/ledger/useRewards";
import { News } from "../features/news/News";
import { useNotices } from "../features/news/useNotices";
import { Join, type Joined } from "../features/join/Join";
import { CLOSED, coverage, reduce } from "./overlay";
import { Reveal } from "../features/reveal/Reveal";
import {
  ROSTER,
  ROSTER_IDS,
  characterOfModel,
  readPickedCharacter,
  storePickedCharacter,
  type Mood,
  type RosterId,
} from "../domain/roster/roster";
import { armSound, sound } from "../platform/sound/sound";
import { Stage, type StageLine } from "./Stage";
import { deriveStage, onOtherStation, workerOf } from "./stageState";
import {
  originOfLine,
  reportOf,
  type CheckReport,
} from "../domain/diagnostics/checkup";
import type { AccountStatus } from "../domain/account/session";
import { collectDiagnostics } from "../domain/diagnostics/report";
import { Feedback } from "../features/feedback/Feedback";
import { ImageMcp } from "../features/image/ImageMcp";
import { Settings } from "../features/settings/Settings";
import {
  presetOfLine,
  stationLabel,
  useProviderPresets,
} from "../domain/station/providers";
import { hostOfLine, lookAtStation } from "../domain/station/station";
import { TrustAsk } from "../features/trust/TrustAsk";
import { WindowBar, windowFrame } from "./WindowBar";
import {
  trustAnswerPending,
  useStationLink,
  type LinkEvent,
} from "../domain/station/useStationLink";

/** 站点连不上时，隔这么久自己再试一次，不等用户来点；一直不通就逐次翻倍。 */
const RETRY_MS = 20_000;
/** 自动重试的间隔最长拉到这么久：站点出故障时，所有开着的客户端别一起敲它。 */
const RETRY_MAX_MS = 5 * 60_000;
/** 应用的情况没读到时，隔几秒自己再读，最多读这么多次。 */
const REREAD_MS = 4_000;
const REREAD_TIMES = 3;
/** 切回窗口时，离上次看账户至少隔这么久才再看一次。每看一次要向站点发七到十几个请求。 */
const REFOCUS_MS = 30_000;
/** 打开账本时，刚看过账户不到这么久就直接用那一份。 */
const LEDGER_FRESH_MS = 60_000;
const HOME_APPS = 5;
/** 桌面试用奖励入口暂缓开放：开启前不向站点拉取奖励，也不展示角标与账本奖励卡片。 */
const DESKTOP_REWARDS_ENABLED = false;

export function App() {
  const { t, i18n } = useTranslation();
  const stage = useRef<HTMLDivElement>(null);
  const [frame] = useState(windowFrame);
  const fx = useRef<FxHandle>(null);
  const [phase, setPhase] = useState<"boot" | "home">("boot");
  const [overlay, show] = useReducer(reduce, CLOSED);
  const { connect: connectOpen, panel, join, joined, openFailed } = overlay;
  const [connectQuick, setConnectQuick] = useState(false);
  const openConnect = useCallback((quick = false) => {
    setConnectQuick(quick);
    show({ type: "connect" });
  }, []);
  const closeConnect = useCallback(() => {
    setConnectQuick(false);
    show({ type: "connectClosed" });
  }, []);
  const [line, setLine] = useState<StageLine | null>(null);
  const [picked, setPicked] = useState<RosterId | null>(readPickedCharacter);
  const [retrying, setRetrying] = useState(false);
  // 每试完一次加一：refresh 立刻返回时 retrying 的开和关会合成一次渲染，
  // 光靠 retrying 变化排不上下一轮定时器。
  const [retried, setRetried] = useState(0);
  const [flash, setFlash] = useState(0);
  const [linkEvent, setLinkEvent] = useState<
    (LinkEvent & { at: number }) | null
  >(null);

  useEffect(() => {
    armSound();
    document.title = t("screens.appName");
  }, [t]);
  // 型号目录和界面语言无关：启动时取一次就够，换语言不重取。
  useEffect(() => {
    void refreshModelCatalog().catch(() => undefined);
  }, []);

  // —— 账户和线路：和旧界面走同一套后端，只是换了个壳 ——
  const [lineId, setLineId] = useState<AccountLineId>(initialAccountLineId);
  const applyLine = useCallback((next: AccountLineId) => {
    setLineId(next);
    if (next === "mainland_optimized" || next === "global_accelerated")
      writeAccountLinePreference(next);
  }, []);
  const session = useAccountSession(lineId, {
    onSessionSnapshot: (snapshot) => {
      const fromSession = catalogLineFromSnapshot(snapshot.storedLineId);
      if (fromSession) return applyLine(fromSession);
      // 第三方站不在内置名单里：浏览器授权的和粘贴密钥的，都跟着存下来的那份走。
      if (snapshot.storedLineId && isAccountLineId(snapshot.storedLineId))
        return setLineId(snapshot.storedLineId);
      const preference = readAccountLinePreference();
      if (preference && isAccountLineId(preference)) setLineId(preference);
    },
  });
  const connections = useToolConnections();
  const refresh = session.refresh;
  const link = useStationLink({
    lineId,
    onLineChange: applyLine,
    refresh,
    onEvent: (event) => setLinkEvent({ ...event, at: Date.now() }),
  });

  const projection = session.projection;
  const state = useMemo(
    () =>
      deriveStage({
        status: projection?.status,
        loading: session.loading,
        failed: !!session.lastError,
        stationCheck: session.stationCheck,
        money: projection?.money,
        models: projection?.models,
        connections: connections.connections,
        connectionsFailed: !!connections.error,
        picked,
        lineId,
      }),
    [
      lineId,
      connections.connections,
      connections.error,
      picked,
      projection,
      session.lastError,
      session.loading,
      session.stationCheck,
    ],
  );
  const signedIn = projection?.status === "signed_in";
  const presets = useProviderPresets();
  const station =
    state.cond === "out" ? null : stationLabel(lineId, presets, t);
  const castCount = state.cast
    ? ROSTER_IDS.filter((id) => state.cast?.[id]).length
    : null;

  const apps = useMemo(
    () =>
      appsForHome(
        connections.connections
          ?.filter((item) => item.state !== "not_connected")
          .map((item) => item.toolId) ?? [],
        HOME_APPS,
      ).map((app) => ({
        id: app.id,
        name: app.name,
        fullName: appDisplayName(app.id, app.name, t),
        icon: app.icon,
        worker: workerOf(
          connections.connections?.find((item) => item.toolId === app.id),
          lineId,
        ),
      })),
    [connections.connections, lineId, t],
  );

  // 名片上「她在哪些应用里干活」只算现在这个站的。
  const hereConnections = useMemo(
    () =>
      connections.connections?.filter((item) => !onOtherStation(item, lineId)),
    [connections.connections, lineId],
  );

  const appName = useCallback(
    (toolId: string) => {
      const app = findApp(toolId);
      return app ? appDisplayName(app.id, app.name, t) : toolId;
    },
    [t],
  );

  // 站点连不上：自己隔一会儿再试，通了就说一声。
  const retry = useCallback(
    async (options?: { noRetry?: boolean }) => {
      setRetrying(true);
      const result = await refresh(options);
      setRetrying(false);
      setRetried((n) => n + 1);
      if (result?.status === "signed_in") {
        sound.ok();
        setLine({ text: t("screens.home.backOnline"), at: Date.now() });
      }
    },
    [refresh, t],
  );
  // 连着自动重试了几轮：间隔按 20 秒、40 秒、80 秒……翻倍，通了就从头算。
  const retryRound = useRef(0);
  useEffect(() => {
    if (state.cond !== "off") retryRound.current = 0;
  }, [state.cond]);
  useEffect(() => {
    if (state.cond !== "off" || retrying) return;
    const delay = Math.min(RETRY_MS * 2 ** retryRound.current, RETRY_MAX_MS);
    const timer = setTimeout(() => {
      // 窗口藏起来了没人在看：先不试，回到窗口时下面那个监听会马上试。
      if (document.visibilityState === "hidden") return;
      retryRound.current += 1;
      void retry({ noRetry: true });
    }, delay);
    return () => clearTimeout(timer);
  }, [retry, retried, retrying, state.cond]);
  // 网络一恢复、或者人一回到窗口，马上再试，不干等定时器。
  const down = useRef({ retry, idle: false });
  down.current = { retry, idle: state.cond === "off" && !retrying };
  useEffect(() => {
    const now = () => {
      if (document.visibilityState === "hidden") return;
      if (down.current.idle) void down.current.retry();
    };
    window.addEventListener("online", now);
    window.addEventListener("focus", now);
    document.addEventListener("visibilitychange", now);
    return () => {
      window.removeEventListener("online", now);
      window.removeEventListener("focus", now);
      document.removeEventListener("visibilitychange", now);
    };
  }, []);

  // 应用的情况没读到：自己再读几次，不让人对着「看不到」去找刷新。
  const reread = useRef(0);
  const unread =
    connections.error ||
    connections.connections.some((item) => item.state === "unavailable");
  const readAgain = connections.refresh;
  useEffect(() => {
    // 正在重读的那一下，上次的错会先被清掉；这时还不知道读没读到，不能当成
    // 读到了把次数清零，不然一直读不到就一直重读下去。
    if (connections.refreshing) return;
    if (!unread) {
      reread.current = 0;
      return;
    }
    if (reread.current >= REREAD_TIMES) return;
    const timer = setTimeout(
      () => {
        reread.current += 1;
        void readAgain();
      },
      REREAD_MS * (reread.current + 1),
    );
    return () => clearTimeout(timer);
  }, [connections.refreshing, readAgain, unread]);

  // 从别的窗口回来（比如刚在浏览器里充完值）：自己再看一眼账户，不用人来刷新。
  const look = useRef({ refresh, at: Date.now() });
  look.current.refresh = refresh;
  useEffect(() => {
    if (!signedIn) return;
    const again = () => {
      if (document.visibilityState !== "visible") return;
      if (Date.now() - look.current.at < REFOCUS_MS) return;
      look.current.at = Date.now();
      void look.current.refresh();
    };
    window.addEventListener("focus", again);
    document.addEventListener("visibilitychange", again);
    return () => {
      window.removeEventListener("focus", again);
      document.removeEventListener("visibilitychange", again);
    };
  }, [signedIn]);

  // 有新版本：普通版本角色说一声、设置亮个点；低于最低版本门槛的强制更新直接拉起阻断层。
  const update = useDesktopUpdate();
  const mandatoryUpdate =
    phase === "home" && isMandatoryUpdate(update.projection);
  const updateReady =
    update.attention && update.projection.phase === "available";
  const newVersion = update.projection.availableVersion;
  const told = useRef("");
  useEffect(() => {
    // 开机动画放完再说，同一个版本只说一次；设置上的点一直留着。
    if (
      !updateReady ||
      mandatoryUpdate ||
      phase !== "home" ||
      told.current === newVersion
    )
      return;
    told.current = newVersion;
    setLine({
      text: t("screens.home.updateReady", { version: newVersion }),
      at: Date.now(),
    });
  }, [mandatoryUpdate, newVersion, phase, t, updateReady]);

  const recharge = async () => {
    if (await session.openWallet()) return;
    // 没打开成：收起账本，让她在首页把话说清楚。
    show({ type: "home" });
    setLine({
      text: t(
        station
          ? "screens.home.rechargeManualHost"
          : "screens.home.rechargeManual",
        { station },
      ),
      mood: "panic",
      at: Date.now(),
    });
  };

  // 连上之后等模型读回来，再报到了几位。
  // 刚连上那一刻，手里的型号和余额还是上一个站的：先去读一次新站，
  // 读回来（stationCheck 回到 ok）才开口，不拿旧站的数报。
  const [justConnected, setJustConnected] = useState<{
    host: string | null;
    viaKey: boolean;
    asked: boolean;
  } | null>(null);
  const refreshNow = useRef(refresh);
  refreshNow.current = refresh;
  useEffect(() => {
    if (!justConnected || justConnected.asked) return;
    void Promise.resolve(refreshNow.current()).catch(() => null);
    setJustConnected({ ...justConnected, asked: true });
  }, [justConnected]);
  const stationRead = session.stationCheck === "ok";
  useEffect(() => {
    if (!justConnected?.asked || !stationRead || !signedIn || !state.cast)
      return;
    const cast = state.cast;
    const gone = ROSTER_IDS.filter((id) => !cast[id]).map((id) =>
      t(`roster.${id}.name`),
    );
    const parts = [
      justConnected.host
        ? t("screens.home.connected", { host: justConnected.host })
        : t("screens.home.connectedNoHost"),
      gone.length
        ? t("screens.home.connectedSome", {
            count: ROSTER_IDS.length - gone.length,
            gone: gone.join(t("screens.listSeparator")),
          })
        : t("screens.home.connectedAll"),
      cast.new ? t("screens.home.connectedNew") : "",
      state.balance ? "" : t("screens.home.connectedNoBalance"),
    ];
    setJustConnected(null);
    setLine({ text: parts.join(""), at: Date.now() });
  }, [justConnected, signedIn, state.balance, state.cast, stationRead, t]);

  // 体检探站点探到的结果；重新连上之后作废。
  const [probed, setProbed] = useState<{
    line: string;
    online: boolean;
    probe: Awaited<ReturnType<typeof lookAtStation>>;
    /** 这一轮读账户读到的结果；没读回来就是 network_error。 */
    status: AccountStatus;
  } | null>(null);

  const onConnected = useCallback(
    (result: { host: string | null; viaKey: boolean }) => {
      closeConnect();
      // 重新连上了，之前体检说的「登录失效」不作数了。
      setProbed(null);
      setFlash((n) => n + 1);
      sound.ok();
      sound.whoosh();
      setJustConnected({ ...result, asked: false });
      void connections.refresh();
    },
    [closeConnect, connections],
  );

  const notice = useCallback(
    (text: string, mood?: Mood) => setLine({ text, mood, at: Date.now() }),
    [],
  );

  const answerTrust = async (accept: boolean) => {
    const failure = await link.answerTrust(accept);
    // 问话还留着的：就在那一屏里说，首页被它盖着看不到。
    if (trustAnswerPending(failure)) return t("screens.trust.retry");
    if (failure)
      setLine({
        text: t(`stationTrust.reason.${failure}`, {
          defaultValue: t("stationTrust.reason.generic"),
        }),
        mood: "panic",
        at: Date.now(),
      });
  };

  const pick = (id: RosterId) => {
    setPicked(id);
    storePickedCharacter(id);
  };
  // —— 名片：她用哪个型号、走哪个价格方案 ——
  // 按站点分开记：在一个站上挑的方案不能带到另一个站去。
  const scope = hostOfLine(lineId) ?? "";
  const [held, setHeld] = useState(() => ({
    scope,
    picks: readCardPicks(scope),
  }));
  const picks = useMemo(
    () => (held.scope === scope ? held.picks : readCardPicks(scope)),
    [held, scope],
  );
  const change = (next: CardPicks) => {
    setHeld({ scope, picks: next });
    storeCardPicks(scope, next);
  };
  // 名片上只列能拿来接入的型号，和接入那一屏是同一份。
  const usable = useMemo(
    () =>
      (projection?.models ?? []).filter(
        (model) =>
          !isImageGenerationModel(model.id, model.supportedEndpointTypes),
      ),
    [projection?.models],
  );
  const mine = useMemo(
    () =>
      usable
        .map((model) => model.id)
        .filter((id) => characterOfModel(id) === state.current),
    [usable, state.current],
  );
  const connected =
    state.cond !== "out" && state.cond !== "off" && state.cond !== "checking";
  const model = connected ? pickedModel(state.current, mine, picks) : "";
  // 开着名片时站点掉线了：名片没东西可看，收起来，别把首页一直盖着。
  const card = overlay.card && !!model;
  useEffect(() => {
    if (!model) show({ type: "card", open: false });
  }, [model]);

  // —— 接入：选应用、选人、点一下；接好了她登场 ——
  const joinedNow = useRef(joined);
  joinedNow.current = joined;
  // 要修的应用也在这一屏里修：接入那一屏会选回它原来的人，说清是哪种情况。
  /** 收起右边开着的面板（名片、账本、公告、设置）。 */
  const home = () => show({ type: "home" });
  const setup = (app?: ActivationToolId) => show({ type: "setup", app });
  const onJoined = (result: Joined) => {
    show({ type: "joined", joined: result });
    // 以后首页陪着的就是刚派出去的这一位，转校生也一样。
    pick(result.who);
    if (rewardsEnabled) rewards.reload({ force: true });
  };
  const openJoined = async () => {
    if (!joined) return;
    const result = await connections
      .open(joined.toolId)
      .catch(() => ({ status: "launch_failed" as const, reasonCode: "" }));
    // 应用还没开起来人就回首页了（或者又接了别的）：不把登场那一屏再拉回来。
    if (joinedNow.current !== joined) return;
    show({
      type: "opened",
      joined: {
        ...joined,
        opened: result.status === "opened",
        why: whyOf(result.reasonCode) ?? whyOf(`open_${result.status}`),
      },
      failed: result.status !== "opened",
    });
  };
  // —— 账本和公告 ——
  // 打开账本先去读一次最新的；读回来之前账本不摆上一次的余额和花费。
  const [ledgerReading, setLedgerReading] = useState(false);
  const ledgerRead = useRef(0);
  const notices = useNotices(lineId, signedIn);
  const rewardsEnabled = signedIn && DESKTOP_REWARDS_ENABLED;
  const rewards = useRewards(lineId, rewardsEnabled, () => {
    void Promise.resolve(refresh({ noRetry: true })).catch(() => undefined);
  });
  // 打开账本就去读一次最新的，不拿旧数给人看；刚读过一分钟内的就不再问站点。
  const openLedger = () => {
    show({ type: "panel", panel: "ledger" });
    if (!signedIn) return;
    if (rewardsEnabled) rewards.reload();
    const run = ++ledgerRead.current;
    setLedgerReading(true);
    void Promise.resolve(refresh({ maxAgeMs: LEDGER_FRESH_MS }))
      .catch(() => undefined)
      .finally(() => {
        if (ledgerRead.current === run) setLedgerReading(false);
      });
  };
  const reach =
    state.cond === "out"
      ? "out"
      : state.cond === "off"
        ? "off"
        : signedIn
          ? "ok"
          : "wait";
  // —— 体检：站点、登录、应用挨个看一遍 ——
  // 站点那一步是当场去探的；登录和应用用的是刷新之后的现状，所以报告跟着现状走。
  const [checking, setChecking] = useState(false);
  const checkRun = useRef(0);
  const runCheckup = useCallback(async () => {
    const origin = originOfLine(lineId);
    if (!origin) return;
    const run = ++checkRun.current;
    setChecking(true);
    const [probe, account] = await Promise.all([
      lookAtStation(origin),
      Promise.resolve(refresh()).catch(() => null),
      Promise.resolve(connections.refresh()).catch(() => undefined),
    ]);
    // 查到一半换了站，或者又点了一次：这一轮的结果不要了。
    if (run !== checkRun.current) return;
    setChecking(false);
    setProbed({
      line: lineId,
      online: navigator.onLine,
      probe,
      status: account?.status ?? "network_error",
    });
  }, [connections, lineId, refresh]);
  const report: CheckReport | null = useMemo(
    () =>
      probed && probed.line === lineId
        ? reportOf({
            online: probed.online,
            probe: probed.probe,
            status: probed.status,
            connections: connections.connections,
            connectionsFailed: !!connections.error,
            lineId,
            models: signedIn ? projection?.models : undefined,
          })
        : null,
    [
      connections.connections,
      connections.error,
      lineId,
      probed,
      projection?.models,
      signedIn,
    ],
  );
  useEffect(() => {
    // 换了站，上一个站还没查完的那一轮作废。
    checkRun.current += 1;
    setChecking(false);
  }, [lineId]);

  // 要在首页顶上提一句的公告：没看过的时候由当前这位说一次。
  const heralded = useRef("");
  const herald = notices.notices.find(
    (item) => item.banner && notices.unread.has(item.id),
  );
  useEffect(() => {
    if (!herald || phase !== "home" || heralded.current === herald.id) return;
    heralded.current = herald.id;
    setLine({
      text: t("screens.news.banner", { title: herald.title }),
      at: Date.now(),
    });
  }, [herald, phase, t]);

  const { covered, drawer } = coverage(overlay, {
    booting: phase !== "home",
    card,
    trusting: !!link.trustOrigin,
    mandatoryUpdate,
  });

  return (
    <ConnectionProvider value={connections}>
      <LocalizationProvider enabled={phase === "home"}>
        <div
          className="stage"
          ref={stage}
          data-phase={phase}
          data-cond={state.cond}
          data-card={card || panel ? "" : undefined}
          data-frame={frame}
          data-testid="kaifan"
          style={{ ["--acc" as string]: ROSTER[state.current].color }}
        >
          <Stage
            state={state}
            station={station}
            apps={apps}
            quiet={covered}
            drawer={drawer}
            line={line}
            updateReady={updateReady}
            retrying={retrying}
            fx={() => fx.current}
            model={model}
            onPick={pick}
            onCard={() => {
              sound.whoosh();
              show({ type: "card", open: true });
            }}
            onConnect={() => openConnect(false)}
            onQuickConnect={() => openConnect(true)}
            onRetry={() => void retry()}
            onRecharge={() => void recharge()}
            onSetup={setup}
            unread={notices.unread.size}
            claimableRewards={rewardsEnabled ? rewards.claimableCount : 0}
            panel={panel}
            onHome={home}
            onImage={() => {
              sound.whoosh();
              show({ type: "panel", panel: "image" });
            }}
            onLedger={() => {
              sound.whoosh();
              openLedger();
            }}
            onNews={() => {
              sound.whoosh();
              show({ type: "panel", panel: "news" });
            }}
            onFeedback={() => {
              sound.whoosh();
              show({ type: "panel", panel: "feedback" });
            }}
            onSettings={() => {
              sound.whoosh();
              show({ type: "panel", panel: "settings" });
            }}
          />
          <Connect
            open={connectOpen}
            dismissible
            quickStart={connectQuick}
            linkEvent={linkEvent}
            onNotice={notice}
            onLineChange={applyLine}
            onConnected={onConnected}
            onClose={closeConnect}
          />
          <Join
            open={!!join}
            lineId={lineId}
            models={projection?.models ?? []}
            current={state.current}
            connections={connections.connections}
            picks={picks}
            preset={presetOfLine(lineId, presets)}
            initialApp={join?.app}
            onClose={() => show({ type: "joinClosed" })}
            onJoined={onJoined}
            onReconnect={() => openConnect(false)}
            onUndo={connections.restore}
            onOpen={connections.open}
            onSettled={() => void connections.refresh()}
          />
          <Card
            open={card}
            who={state.current}
            ids={mine}
            models={usable}
            picks={picks}
            fx={projection?.comparisonFx}
            connections={hereConnections}
            onModel={(modelId) =>
              change({
                ...picks,
                model: { ...picks.model, [state.current]: modelId },
              })
            }
            onPlan={(modelId, planId) =>
              change({ ...picks, plan: { ...picks.plan, [modelId]: planId } })
            }
            onJoin={setup}
            onClose={() => show({ type: "card", open: false })}
          />
          <ImageMcp
            open={panel === "image"}
            who={state.current}
            reach={reach}
            lineId={lineId}
            models={signedIn ? (projection?.models ?? []) : []}
            onConnect={() => openConnect(false)}
            onClose={home}
          />
          <Ledger
            open={panel === "ledger"}
            who={state.current}
            reach={reach}
            reading={ledgerReading}
            money={signedIn ? projection?.money : undefined}
            log={signedIn ? projection?.usageLog : undefined}
            rewards={rewardsEnabled ? rewards : undefined}
            appName={appName}
            onRecharge={() => void recharge()}
            onConnect={() => openConnect(false)}
            onClose={home}
          />
          <News
            open={panel === "news"}
            who={state.current}
            reach={reach}
            notices={notices}
            onConnect={() => openConnect(false)}
            onClose={home}
          />
          <Settings
            open={panel === "settings"}
            who={state.current}
            reach={reach}
            host={stationLabel(lineId, presets, t)}
            viaKey={isStationKeyLineId(lineId)}
            connections={connections.connections}
            restoring={connections.restoring}
            appName={appName}
            checkup={{
              running: checking,
              report,
              run: () => void runCheckup(),
            }}
            onConnect={() => openConnect(false)}
            onLogout={async () => {
              const done = (await session.logout())?.status === "signed_out";
              if (done) {
                // 体检说的「登录有效」是退出前的事了；还在跑的那一轮也作废。
                checkRun.current++;
                setChecking(false);
                setProbed(null);
              }
              return done;
            }}
            onRestore={(toolId) => connections.restore(toolId)}
            onRepair={setup}
            onJoin={() => setup()}
            onDiagnose={() =>
              collectDiagnostics({
                lineId,
                preset: presetOfLine(lineId, presets),
                language: i18n.language,
                update: update.projection,
                account: projection ?? null,
                connections: connections.connections,
                connectionsFailed: !!connections.error,
              })
            }
            onClose={home}
          />
          <Feedback
            open={panel === "feedback"}
            who={state.current}
            onDiagnose={() =>
              collectDiagnostics({
                lineId,
                preset: presetOfLine(lineId, presets),
                language: i18n.language,
                update: update.projection,
                account: projection ?? null,
                connections: connections.connections,
                connectionsFailed: !!connections.error,
              })
            }
            onClose={home}
          />
          <Reveal
            joined={joined}
            opening={connections.opening === joined?.toolId}
            openFailed={openFailed}
            claimableRewards={rewardsEnabled ? rewards.claimableCount : 0}
            onOpenRewards={() => {
              show({ type: "revealLeft" });
              openLedger();
            }}
            onOpen={() => void openJoined()}
            onHome={() => show({ type: "revealLeft" })}
          />
          <TrustAsk origin={link.trustOrigin} onAnswer={answerTrust} />
          <ForceUpdate
            open={mandatoryUpdate}
            who={state.current}
            projection={update.projection}
            onInstall={update.install}
            onCheck={update.check}
          />
          {phase === "boot" ? (
            <Boot
              ready={!session.loading}
              station={stationLabel(lineId, presets, t)}
              castCount={castCount}
              onDone={() => setPhase("home")}
            />
          ) : null}
          {flash > 0 && <div className="flash go2" key={flash} />}
          <Fx ref={fx} stage={() => stage.current} />
          <ShutdownHost />
          <WindowBar frame={frame} />
        </div>
      </LocalizationProvider>
    </ConnectionProvider>
  );
}
