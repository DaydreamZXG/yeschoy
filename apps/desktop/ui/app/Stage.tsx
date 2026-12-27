import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BrandLogo } from "../shared/BrandLogo";
import type { ActivationToolId } from "../domain/configuration/activation";
import { modelDisplayName } from "../domain/model-profiles/profile";
import type { FxHandle } from "./Fx";
import {
  ROSTER,
  ROSTER_IDS,
  characterOfModel,
  chibiOf,
  portraitOf,
  type Mood,
  type RosterId,
} from "../domain/roster/roster";
import { prefersCalm, sound } from "../platform/sound/sound";
import type { Panel } from "./overlay";
import type { StageState } from "./stageState";
import { useTyped } from "../shared/useTyped";

export interface StageApp {
  id: ActivationToolId;
  /** 格子上写的短名字。 */
  name: string;
  /** 完整的名字，用在提示和台词里。 */
  fullName: string;
  icon?: string;
  /** 这个应用现在是谁在干活；没接就是 null。 */
  worker: RosterId | null;
}

/** 外面塞进来的一句话（比如「连上了」）。at 用来区分两次相同的话。 */
export interface StageLine {
  text: string;
  mood?: Mood;
  at: number;
}

interface Props {
  state: StageState;
  /** 站点的域名；没连就是 null。 */
  station: string | null;
  apps: StageApp[];
  /** 开机动画还在放、或者上面盖着面板时，不闲聊也不打字。 */
  quiet: boolean;
  /** 盖着的只是右边滑出来的面板：左边栏照常能点，从这一页直接换到另一页。 */
  drawer?: boolean;
  line: StageLine | null;
  /** 有新版本等着装：设置那一项亮个点。 */
  updateReady?: boolean;
  retrying: boolean;
  fx: () => FxHandle | null;
  /** 当前这位现在用的型号（名片上挑的那个）；这个站上没有她的型号时是空的。 */
  model: string;
  onPick: (id: RosterId) => void;
  /** 再点一下当前这位、或者点她的型号：看她的名片。 */
  onCard: () => void;
  onConnect: () => void;
  /** 首页未连站点时，主按钮直接走野菜一键授权登录；未传时退回 `onConnect`。 */
  onQuickConnect?: () => void;
  onRetry: () => void;
  onRecharge: () => void;
  onSetup: (app?: ActivationToolId) => void;
  /** 还有几条公告没看；「公告」那一项上写个数。 */
  unread?: number;
  /** 当前可直接点击领取的试用奖励档位数；「账本」那一项上写个数。 */
  claimableRewards?: number;
  /** 右边开着哪块面板：左边对应的那一项亮着，不再亮「首页」。 */
  panel?: Panel | null;
  /** 点「首页」：收起开着的面板。 */
  onHome: () => void;
  onImage: () => void;
  onLedger: () => void;
  onNews: () => void;
  onFeedback: () => void;
  onSettings: () => void;
}

const SAID_MS = 6000;
const HAPPY_MS = 2200;
const ASIDE_MS = 3400;
const ASIDE_GAP_MS = [16000, 26000];

const ICONS = {
  home: "M4 11l8-7 8 7v9H4z",
  image:
    "M4 5h16v14H4zM8.5 10.5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3zM20 15l-4.5-4.5L9 17l-2.5-2.5L4 17",
  ledger: "M4 20V10M10 20V4M16 20v-8M22 20H2",
  news: "M6 9a6 6 0 0 1 12 0c0 6 2 7 2 7H4s2-1 2-7M10 20a2 2 0 0 0 4 0",
  feedback: "M4 5h16v11H9l-5 4z",
};

/**
 * 首页舞台：九条竖幅、左边的导航、看板娘的对话框、一排应用。
 *
 * 规矩只有一条：每种情况都是一个表情、一句人话、一个按钮。
 */
export function Stage({
  state,
  station,
  apps,
  quiet,
  drawer = false,
  line,
  updateReady,
  retrying,
  fx,
  model,
  onPick,
  onCard,
  onConnect,
  onQuickConnect,
  onRetry,
  onRecharge,
  onSetup,
  unread = 0,
  claimableRewards = 0,
  panel = null,
  onHome,
  onImage,
  onLedger,
  onNews,
  onFeedback,
  onSettings,
}: Props) {
  const { t } = useTranslation();
  const { cond, current, cast } = state;
  const who = ROSTER[current];
  const name = t(`roster.${current}.name`);
  const strips = useRef<Partial<Record<RosterId, HTMLButtonElement | null>>>(
    {},
  );
  const pet = useRef<HTMLButtonElement>(null);
  const [said, setSaid] = useState<{ text: string; at: number } | null>(null);
  const [face, setFace] = useState<Mood | null>(null);
  const [hop, setHop] = useState(0);
  const [aside, setAside] = useState<{
    id: RosterId;
    text: string;
    left: number;
    shown: boolean;
  } | null>(null);
  const pokes = useRef(0);

  const ids = useMemo<RosterId[]>(
    () => (cast?.new ? [...ROSTER_IDS, "new"] : [...ROSTER_IDS]),
    [cast],
  );
  const here = useCallback((id: RosterId) => !cast || !!cast[id], [cast]);

  // —— 一句话 ——
  const offline = state.offline[0];
  const broken = state.repair[0];
  const offlineWho = offline ? characterOfModel(offline.modelId) : null;
  const copy = useMemo(() => {
    const money = state.balance
      ? t(`roster.${current}.ready`, { balance: state.balance })
      : t("screens.home.balanceUnknown");
    const count = state.connectedCount;
    switch (cond) {
      case "out":
        return {
          hero: t("screens.home.outHero"),
          sub: t("screens.home.outSub"),
          says: t("screens.home.outSays"),
          go: t("screens.home.outGoFeatured"),
          go2: t("screens.home.outGoOther"),
        };
      case "checking":
        return {
          hero: t("screens.home.checkingHero"),
          sub: station ?? "",
          says: t("screens.home.checkingSays"),
          go: null,
        };
      case "off":
        return {
          hero: t("screens.home.offHero"),
          sub: t("screens.home.offSub"),
          says: t(
            `screens.home.${retrying ? "offRetrying" : "offSays"}${station ? "Host" : ""}`,
            { station },
          ),
          go: t("screens.home.offGo"),
          go2: t("screens.home.changeStation"),
        };
      case "low":
        return {
          hero: t("screens.home.lowHero"),
          sub: t("screens.home.lowSub"),
          says: t(`roster.${current}.low`, {
            defaultValue: t("screens.home.lowSays", {
              amount: state.lowAmount ?? "",
            }),
          }),
          go: t("screens.home.lowGo"),
        };
      case "fix": {
        const app = apps.find((item) => item.id === broken?.toolId);
        return {
          hero: t("screens.home.fixHero"),
          sub: t("screens.home.fixSub"),
          says: t(
            broken?.unfinished
              ? "screens.home.fixSaysUnfinished"
              : "screens.home.fixSaysChanged",
            { app: app?.fullName ?? broken?.toolId ?? "" },
          ),
          go: t("screens.home.fixGo"),
        };
      }
      case "busy": {
        const app = apps.find((item) => item.id === offline?.toolId);
        return {
          hero: t("screens.home.busyHero", {
            name: t(`roster.${offlineWho ?? current}.name`),
          }),
          sub: t("screens.home.busySub"),
          says: t("screens.home.busySays", {
            app: app?.fullName ?? offline?.toolId ?? "",
            model: offline?.modelId ?? "",
          }),
          go: t("screens.home.busyGo"),
        };
      }
      default:
        if (count === null)
          return {
            hero: t("screens.home.okHero"),
            sub: t("screens.home.unknownSub"),
            says: `${money}${t("screens.home.unknownSays")}`,
            go: t("screens.home.startGo"),
            go2: t("screens.home.changeVendor"),
          };
        if (count > 0)
          return {
            hero: t("screens.home.okHero"),
            sub: t(
              state.connectedPartial
                ? "screens.home.okSubPartial"
                : "screens.home.okSub",
              { count },
            ),
            says: `${money}${t(
              state.connectedStale
                ? "screens.home.okSaysStale"
                : state.connectedPartial
                  ? "screens.home.okSaysPartial"
                  : "screens.home.okSays",
              { count },
            )}`,
            go: t("screens.home.moreGo"),
            go2: t("screens.home.changeVendor"),
          };
        return {
          hero: t("screens.home.startHero"),
          sub: t("screens.home.startSub"),
          says: `${money}${t("screens.home.startSays")}`,
          go: t("screens.home.startGo"),
          go2: t("screens.home.changeVendor"),
        };
    }
  }, [
    apps,
    broken,
    cond,
    current,
    offline,
    offlineWho,
    retrying,
    state,
    station,
    t,
  ]);

  // 临时的话（戳一下、换人、外面塞进来的）过一会儿让回给正事。
  useEffect(() => {
    if (!said) return;
    const timer = setTimeout(() => setSaid(null), SAID_MS);
    return () => clearTimeout(timer);
  }, [said]);
  useEffect(() => {
    if (!face) return;
    const timer = setTimeout(() => setFace(null), HAPPY_MS);
    return () => clearTimeout(timer);
  }, [face]);
  useEffect(() => setSaid(null), [cond]);
  useEffect(() => {
    if (!line) return;
    setSaid({ text: line.text, at: line.at });
    setFace(line.mood ?? "happy");
    setHop((n) => n + 1);
  }, [line]);

  const mood: Mood =
    face ?? (cond === "busy" && offlineWho !== current ? "idle" : state.mood);
  const says = quiet ? "" : (said?.text ?? copy.says);
  useEffect(() => {
    if (!quiet && !said && state.mood !== "idle") sound.sad();
  }, [cond, quiet, said, state.mood]);

  const poke = () => {
    const index = (pokes.current++ % 3) + 1;
    sound.squeak();
    setHop((n) => n + 1);
    setFace("happy");
    setSaid({ text: t(`roster.${current}.poke${index}`), at: Date.now() });
    const box = pet.current?.getBoundingClientRect();
    if (box)
      fx()?.sparks(
        box.left + box.width / 2,
        box.top + box.height * 0.4,
        who.color,
        16,
      );
  };

  // —— 别人插话：她那一条亮一下，冒一句 ——
  const asideTimer = useRef<ReturnType<typeof setTimeout>[]>([]);
  const speak = useCallback((id: RosterId, text: string, ms = ASIDE_MS) => {
    asideTimer.current.forEach(clearTimeout);
    const strip = strips.current[id];
    if (!strip) return;
    setAside({ id, text, left: 0, shown: false });
    asideTimer.current = [
      // 等她那一条展开之后再量位置，气泡才对得准。
      setTimeout(() => {
        const box = strip.getBoundingClientRect();
        setAside({ id, text, left: box.left + box.width / 2, shown: true });
        sound.pop(700);
      }, 420),
      setTimeout(() => setAside(null), ms),
    ];
  }, []);
  useEffect(() => () => asideTimer.current.forEach(clearTimeout), []);
  useEffect(() => {
    if (quiet || cond !== "ok" || prefersCalm()) return;
    const [min, max] = ASIDE_GAP_MS;
    let timer: ReturnType<typeof setTimeout>;
    const next = () => {
      timer = setTimeout(
        () => {
          const others = ids.filter((id) => id !== current && here(id));
          const id = others[Math.floor(Math.random() * others.length)];
          if (id) speak(id, t(`roster.${id}.aside`));
          next();
        },
        min + Math.random() * (max - min),
      );
    };
    next();
    return () => clearTimeout(timer);
  }, [cond, current, here, ids, quiet, speak, t]);

  const pick = (id: RosterId) => {
    if (!here(id)) return speak(id, t("screens.home.notHere"), 2800);
    // 再点一下当前这位：看她的名片。还没连上站点时没有可看的，照旧逗她一下。
    if (id === current) return model ? onCard() : poke();
    asideTimer.current.forEach(clearTimeout);
    setAside(null);
    sound.whoosh();
    sound.pop(500 + ids.indexOf(id) * 45);
    onPick(id);
    setFace("happy");
    setHop((n) => n + 1);
    if (cond === "ok")
      setSaid({
        text: t("screens.home.nowWithYou", { quote: t(`roster.${id}.quote`) }),
        at: Date.now(),
      });
  };

  // 竖幅单独记忆渲染：打字机每个字都会让首页重渲染一次，不能连带十条立绘一起。
  const pickRef = useRef(pick);
  pickRef.current = pick;
  const onStrip = useCallback((id: RosterId) => pickRef.current(id), []);
  const setStrip = useCallback(
    (id: RosterId, node: HTMLButtonElement | null) => {
      strips.current[id] = node;
    },
    [],
  );

  const primary = () => {
    if (cond === "out") (onQuickConnect ?? onConnect)();
    else if (cond === "off") onRetry();
    else if (cond === "low") onRecharge();
    else if (cond === "fix") onSetup(broken?.toolId);
    else if (cond === "busy") onSetup(offline?.toolId);
    else onSetup();
  };

  const models = cast?.[current] ?? [];
  const connected = cond !== "out" && cond !== "off" && cond !== "checking";

  // 上面盖着别的画面时，首页不接键盘和读屏，免得焦点跑到看不见的按钮上。
  const hidden = quiet ? { inert: "" } : {};
  // 只开着右边的面板时，左边栏不跟着停：面板没盖住它，点另一项就该换过去。
  const whole = drawer ? {} : hidden;
  const rest = drawer ? hidden : {};
  return (
    <>
      <Roster
        ids={ids}
        current={current}
        here={here}
        ping={aside?.id ?? null}
        quiet={quiet}
        onPick={onStrip}
        setStrip={setStrip}
      />

      <div className="ui" {...whole}>
        <nav className="side in" aria-label={t("screens.nav.label")}>
          <button
            type="button"
            className="brand"
            data-testid="kaifan-station"
            onClick={onConnect}
            title={t("screens.home.changeStation")}
          >
            <i aria-hidden="true">
              <BrandLogo />
            </i>
            <div>
              <b>{station ?? t("screens.appName")}</b>
              <small>
                {t(
                  cond === "out"
                    ? "screens.nav.stationOut"
                    : cond === "off"
                      ? "screens.nav.stationOff"
                      : cond === "checking"
                        ? "screens.nav.stationChecking"
                        : "screens.nav.stationOk",
                )}
              </small>
            </div>
          </button>
          <button
            type="button"
            className="cta glass"
            onClick={() => (connected ? onSetup() : onConnect())}
          >
            {t(connected ? "screens.nav.add" : "screens.home.outGo")}
          </button>
          <a
            href="#home"
            className="first"
            aria-current={panel ? undefined : "page"}
            data-testid="kaifan-nav-home"
            onClick={(event) => {
              event.preventDefault();
              onHome();
            }}
          >
            <svg viewBox="0 0 24 24">
              <path d={ICONS.home} />
            </svg>
            {t("screens.nav.home")}
          </a>
          <a
            href="#image"
            aria-current={panel === "image" ? "page" : undefined}
            onClick={(event) => {
              event.preventDefault();
              onImage();
            }}
            data-testid="kaifan-nav-image"
          >
            <svg viewBox="0 0 24 24">
              <path d={ICONS.image} />
            </svg>
            {t("screens.nav.image")}
          </a>
          <a
            href="#ledger"
            aria-current={panel === "ledger" ? "page" : undefined}
            onClick={(event) => {
              event.preventDefault();
              onLedger();
            }}
            data-testid="kaifan-nav-ledger"
          >
            <svg viewBox="0 0 24 24">
              <path d={ICONS.ledger} />
            </svg>
            {t("screens.nav.ledger")}
            {claimableRewards > 0 && (
              <span
                className="n"
                data-testid="kaifan-nav-ledger-rewards"
                title={t("screens.rewards.badge", { count: claimableRewards })}
              >
                <span aria-hidden="true">
                  {claimableRewards > 9 ? "9+" : claimableRewards}
                </span>
                <span className="sr">
                  {t("screens.rewards.badge", { count: claimableRewards })}
                </span>
              </span>
            )}
          </a>
          <a
            href="#news"
            aria-current={panel === "news" ? "page" : undefined}
            onClick={(event) => {
              event.preventDefault();
              onNews();
            }}
            data-testid="kaifan-nav-news"
          >
            <svg viewBox="0 0 24 24">
              <path d={ICONS.news} />
            </svg>
            {t("screens.nav.news")}
            {unread > 0 && (
              <span
                className="n"
                title={t("screens.news.unread", { count: unread })}
              >
                <span aria-hidden="true">{unread > 9 ? "9+" : unread}</span>
                <span className="sr">
                  {t("screens.news.unread", { count: unread })}
                </span>
              </span>
            )}
          </a>
          <a
            href="#feedback"
            aria-current={panel === "feedback" ? "page" : undefined}
            onClick={(event) => {
              event.preventDefault();
              onFeedback();
            }}
            data-testid="kaifan-nav-feedback"
          >
            <svg viewBox="0 0 24 24">
              <path d={ICONS.feedback} />
            </svg>
            {t("screens.feedback.nav")}
          </a>
          <span className="sp" />
          {connected && (
            <div className="money">
              <span>{t("screens.nav.balance")}</span>
              <b>{state.balance ?? t("screens.nav.unseen")}</b>
              <span>{t("screens.nav.apps")}</span>
              <b>
                {state.connectedCount === null
                  ? t("screens.nav.unseen")
                  : t(
                      state.connectedPartial
                        ? "screens.nav.appsCountPartial"
                        : "screens.nav.appsCount",
                      { count: state.connectedCount },
                    )}
              </b>
            </div>
          )}
          <div className="side-foot">
            <a
              href="#settings"
              aria-current={panel === "settings" ? "page" : undefined}
              data-testid="kaifan-nav-settings"
              onClick={(event) => {
                event.preventDefault();
                onSettings();
              }}
            >
              <svg viewBox="0 0 24 24">
                <circle cx="12" cy="12" r="3" />
                <path d="M12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2" />
              </svg>
              {t("screens.nav.settings")}
              {updateReady && (
                <i className="dot" title={t("screens.nav.updateReady")} />
              )}
            </a>
            <a
              href="#recharge"
              className="recharge"
              data-testid="kaifan-nav-recharge"
              onClick={(event) => {
                event.preventDefault();
                onRecharge();
              }}
            >
              <svg viewBox="0 0 24 24">
                <path d="M12 2v20M17 6H9.5a3.5 3.5 0 0 0 0 7h5a3.5 3.5 0 0 1 0 7H6" />
              </svg>
              {t("screens.nav.recharge")}
            </a>
          </div>
        </nav>

        <main className="mid" {...rest}>
          <div className="chips in" style={{ ["--d" as string]: "300ms" }}>
            <h1 className="hero">
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M12 1c.7 6.2 4.8 10.3 11 11-6.2.7-10.3 4.800-11 11-.7-6.2-4.800-10.3-11-11 6.2-.7 10.3-4.800 11-11z" />
              </svg>
              <span data-testid="kaifan-hero">{copy.hero}</span>
              {copy.sub && <small>{copy.sub}</small>}
            </h1>
            <span className="fl" />
            {/* 站点和余额左边栏一直写着，站点出事时大标题也会说；这里只在余额要人留意时再写一遍。 */}
            {connected && (cond === "low" || !state.balance) && (
              <span className="chip bad">
                <i />
                {state.balance
                  ? t("screens.home.chipBalance", { balance: state.balance })
                  : t("screens.home.chipBalanceUnknown")}
              </span>
            )}
          </div>
          <section
            className="bar glass in"
            style={{ ["--d" as string]: "480ms" }}
          >
            <button
              type="button"
              className={hop ? "pet hop" : "pet"}
              key={hop}
              ref={pet}
              data-testid="kaifan-pet"
              aria-label={t("screens.home.poke", { name })}
              onClick={poke}
            >
              <img src={chibiOf(current, mood)} alt="" draggable={false} />
            </button>
            <small className="who">
              {name}
              {current !== "new" && <small>{who.brand}</small>}
            </small>
            <Says text={says} />
            <footer>
              {model ? (
                <button
                  type="button"
                  className="mdl"
                  data-testid="kaifan-model"
                  aria-label={t("screens.card.open", { name })}
                  title={model}
                  onClick={onCard}
                >
                  {models.length > 1
                    ? t("screens.home.modelsMore", {
                        model: modelDisplayName(model),
                        count: models.length,
                      })
                    : modelDisplayName(model)}
                </button>
              ) : (
                <span />
              )}
              <i />
              {copy.go2 && (
                <button
                  type="button"
                  className="go alt"
                  data-testid="kaifan-go-other"
                  onClick={onConnect}
                >
                  {copy.go2}
                </button>
              )}
              {copy.go && (
                <button
                  type="button"
                  className="go"
                  data-testid="kaifan-go"
                  disabled={cond === "off" && retrying}
                  onClick={primary}
                >
                  {copy.go}
                </button>
              )}
            </footer>
          </section>
          <div className="apps in" style={{ ["--d" as string]: "620ms" }}>
            {apps.map((app) => (
              <button
                key={app.id}
                type="button"
                className={app.worker ? "app ok" : "app"}
                data-testid={`kaifan-app-${app.id}`}
                title={t(
                  app.worker ? "screens.home.appOk" : "screens.home.appPending",
                  { app: app.fullName },
                )}
                onClick={() => (connected ? onSetup(app.id) : onConnect())}
              >
                {app.icon && <img src={app.icon} alt="" />}
                <span>
                  <b>{app.name}</b>
                  <i>
                    {app.worker
                      ? t(`roster.${app.worker}.name`)
                      : t("screens.home.appIdle")}
                  </i>
                </span>
              </button>
            ))}
          </div>
        </main>

        <div
          className={aside?.shown ? "tag show" : "tag"}
          style={{
            left: aside?.left ?? 0,
            top: "46%",
            ["--hc" as string]: aside ? ROSTER[aside.id].color : undefined,
          }}
          aria-hidden="true"
        >
          <b>{aside ? t(`roster.${aside.id}.name`) : ""}</b>
          <span>{aside?.text}</span>
        </div>
      </div>
    </>
  );
}

/** 打字机效果单独成一个小组件：每打一个字只重渲染这一段。 */
function Says({ text }: { text: string }) {
  const typed = useTyped(text);
  return (
    <p aria-live="polite" data-testid="kaifan-says">
      {typed}
    </p>
  );
}

interface RosterProps {
  ids: RosterId[];
  current: RosterId;
  here: (id: RosterId) => boolean;
  /** 正在插话的那位：她那一条亮一下。 */
  ping: RosterId | null;
  quiet: boolean;
  onPick: (id: RosterId) => void;
  setStrip: (id: RosterId, node: HTMLButtonElement | null) => void;
}

const Roster = memo(function Roster({
  ids,
  current,
  here,
  ping,
  quiet,
  onPick,
  setStrip,
}: RosterProps) {
  const { t } = useTranslation();
  const hidden = quiet ? { inert: "" } : {};
  return (
    <div
      className="roster"
      role="group"
      aria-label={t("screens.home.cast")}
      {...hidden}
    >
      <div className="rin">
        {ids.map((id) => {
          const character = ROSTER[id];
          const label = t(`roster.${id}.name`);
          return (
            <button
              key={id}
              type="button"
              ref={(node) => setStrip(id, node)}
              className={[
                "strip",
                id === current && "on",
                !here(id) && "none",
                ping === id && "ping",
              ]
                .filter(Boolean)
                .join(" ")}
              data-testid={`kaifan-strip-${id}`}
              aria-pressed={id === current}
              title={
                here(id)
                  ? undefined
                  : t("screens.home.notHereLabel", { name: label })
              }
              aria-label={
                here(id)
                  ? t("screens.home.stripLabel", {
                      name: label,
                      brand: character.brand,
                    })
                  : t("screens.home.notHereLabel", { name: label })
              }
              style={{
                ["--c" as string]: character.color,
                ["--fx" as string]: character.face[0],
                ["--fy" as string]: character.face[1],
              }}
              onClick={() => onPick(id)}
            >
              <img
                src={portraitOf(id)}
                alt=""
                draggable={false}
                decoding="async"
              />
              <span className="sl">
                {label}
                <small data-b={character.brand.toUpperCase()} />
              </span>
            </button>
          );
        })}
      </div>
    </div>
  );
});
