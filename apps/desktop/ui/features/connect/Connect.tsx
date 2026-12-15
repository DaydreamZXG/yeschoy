import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import brandLogo from "../../assets/brand/yecai-logo.png";
import { openStationConnectPage } from "../../domain/account/openStationConnectPage";
import { connectWithKey } from "../../domain/account/session";
import {
  STATION_KEY_LINE_PREFIX,
  type AccountLineId,
} from "../../domain/account/lineId";
import { REFERENCE_STATION_ORIGIN } from "../../domain/distribution/identity";
import { openProviderKeyPage } from "../../platform/ipc/desktop";
import { BUILTIN_STATION_ORIGINS } from "../../domain/station/stationProbe";
import { appDisplayName, findApp } from "../../domain/workbench/appCatalog";
import {
  useProviderPresets,
  vendorFamilies,
  vendorName,
  type VendorFamily,
} from "../../domain/station/providers";
import { ROSTER, chibiOf, type Mood } from "../../domain/roster/roster";
import { sound } from "../../platform/sound/sound";
import {
  hostOf,
  hostOfLine,
  lookAtStation,
  normalizeStationInput,
} from "../../domain/station/station";
import type { LinkEvent } from "../../domain/station/useStationLink";
import { useTyped } from "../../shared/useTyped";
import { FaultNote } from "../../shared/FaultNote";
import { stationKind } from "../../domain/diagnostics/report";
import {
  reportFault,
  type FaultInput,
  type ReportedFault,
} from "../../platform/diagnostics/faults";

type Step =
  | "url"
  | "checking"
  | "trust"
  | "browser"
  | "key"
  | "vendor"
  | "working";

interface Props {
  open: boolean;
  /** 已经连着一个站点时可以关掉；一个站点都没连时没有别处可去，不给关。 */
  dismissible: boolean;
  /** 从首页直接点「野菜一键登录」进来：打开后立刻发起野菜授权，省掉再点一次。 */
  quickStart?: boolean;
  /** 浏览器授权那边传回来的最新进展。 */
  linkEvent: (LinkEvent & { at: number }) | null;
  onLineChange: (lineId: AccountLineId) => void;
  /** 连上了。viaKey：是粘贴密钥连的，余额这些不一定看得到。 */
  onConnected: (result: { host: string | null; viaKey: boolean }) => void;
  /** 面板没开着时有话要说（比如网页那边发起的连接没成），交给首页的角色说。 */
  onNotice: (text: string, mood?: Mood) => void;
  onClose: () => void;
}

/**
 * 连接站点：阿青带着走。顶置野菜 API 一键授权，也可以填自定义站点网址或直连 AI 厂商。
 *
 * 第一步分三层：顶部官方推荐（野菜 API 一键授权）；中间自定义中转站填网址；
 * 下方云厂商点名字粘贴密钥，不常用的厂商收在「还有几家」里。
 */
export function Connect({
  open,
  dismissible,
  quickStart = false,
  linkEvent,
  onLineChange,
  onConnected,
  onNotice,
  onClose,
}: Props) {
  const { t } = useTranslation();
  const guide = ROSTER.gpt;
  const [step, setStep] = useState<Step>("url");
  const [origin, setOrigin] = useState("");
  const [url, setUrl] = useState("");
  const [key, setKey] = useState("");
  const [line, setLine] = useState("");
  const [mood, setMood] = useState<Mood>("idle");
  const [busy, setBusy] = useState(false);
  const [ticks, setTicks] = useState(0);
  const run = useRef(0);
  const urlInput = useRef<HTMLInputElement>(null);
  const keyInput = useRef<HTMLInputElement>(null);
  const typed = useTyped(line);
  const families = vendorFamilies(useProviderPresets());
  const [vendor, setVendor] = useState<VendorFamily | null>(null);
  const [region, setRegion] = useState(0);
  const [moreCloud, setMoreCloud] = useState(false);
  const preset = step === "vendor" ? (vendor?.regions[region] ?? null) : null;
  /** 她说的那句是个错误时，话下面的错误码。说下一句时就收掉。 */
  const [fault, setFault] = useState<ReportedFault | null>(null);

  const say = useCallback(
    (text: string, face: Mood = "idle", failure?: ReportedFault) => {
      setLine(text);
      setMood(face);
      setFault(failure ?? null);
      if (face === "panic") sound.sad();
    },
    [],
  );
  // 记一个连站点的错误，带上是哪种站（不带网址）。
  const blame = (
    fault: Omit<FaultInput, "area">,
    lineId = `station_connect:${origin}`,
  ) =>
    reportFault({
      area: "connect",
      line: stationKind(lineId, preset),
      ...fault,
    });

  const toUrl = useCallback(() => {
    run.current += 1;
    setBusy(false);
    setStep("url");
    setKey("");
    setVendor(null);
    say(t("screens.connect.askUrl"));
  }, [say, t]);

  const toKey = useCallback(
    (text: string, face: Mood = "idle", failure?: ReportedFault) => {
      setStep("key");
      say(text, face, failure);
    },
    [say],
  );

  const openBrowser = useCallback(
    async (target: string) => {
      const current = ++run.current;
      setBusy(true);
      const result = await openStationConnectPage(target);
      if (current !== run.current) return;
      setBusy(false);
      if (!result.ok) {
        // 浏览器打不开时不让人卡在这里：密钥这条路照样能连。
        toKey(
          t("screens.connect.browserFailed"),
          "panic",
          reportFault({
            area: "connect",
            code: result.reason,
            line: stationKind(`station_connect:${target}`),
          }),
        );
        return;
      }
      // 线路等授权真做完了再换（`useStationLink` 收到结果时换）：现在就换的话，
      // 本机存的还是原来那个站，界面会被拉回去，授权成功了反而报失败。
      setStep("browser");
      say(t("screens.connect.inBrowser"), "happy");
    },
    [say, t, toKey],
  );

  const connectFeatured = useCallback(() => {
    sound.pop();
    setVendor(null);
    setKey("");
    setOrigin(REFERENCE_STATION_ORIGIN);
    void openBrowser(REFERENCE_STATION_ORIGIN);
  }, [openBrowser]);

  useEffect(() => {
    if (!open) return;
    sound.whoosh();
    if (quickStart) {
      setVendor(null);
      setKey("");
      setOrigin(REFERENCE_STATION_ORIGIN);
      void openBrowser(REFERENCE_STATION_ORIGIN);
      return;
    }
    toUrl();
  }, [open, openBrowser, quickStart, toUrl]);

  useEffect(() => {
    if (!open) return;
    if (step === "url") urlInput.current?.focus();
    if (step === "key" || step === "vendor") keyInput.current?.focus();
  }, [open, step]);

  const pickVendor = (family: VendorFamily, at = 0) => {
    const picked = family.regions[at];
    if (!picked) return;
    run.current += 1;
    setBusy(false);
    setVendor(family);
    setRegion(at);
    setOrigin(picked.origin);
    setStep("vendor");
    sound.pop();
    say(t("screens.connect.vendorAsk", { name: vendorName(picked, t) }));
  };

  const openKeyPage = async () => {
    if (!preset) return;
    try {
      await openProviderKeyPage(preset.id);
    } catch {
      say(
        t("screens.connect.keyPageFailed"),
        "panic",
        blame({ code: "key_page_open_failed" }),
      );
    }
  };

  const check = async () => {
    const target = normalizeStationInput(url);
    if (!url.trim()) return say(t("screens.connect.urlEmpty"), "panic");
    if (!target) return say(t("screens.connect.urlBad"), "panic");
    setOrigin(target);
    if (BUILTIN_STATION_ORIGINS.includes(target)) {
      // 内置的参考站点不用探测，但去浏览器之前一样先问一句。
      setStep("trust");
      return say(t("screens.connect.trust", { host: hostOf(target) }));
    }
    const current = ++run.current;
    setStep("checking");
    setTicks(0);
    say(t("screens.connect.looking", { host: hostOf(target) }));
    const outcome = await lookAtStation(target);
    if (current !== run.current) return;
    if (!outcome.ok) {
      setStep("url");
      say(
        t(`screens.connect.failed.${outcome.reason}`, {
          defaultValue: t("screens.connect.failed.unreachable"),
        }),
        "panic",
        blame({ status: "probe", code: outcome.reason }),
      );
      return;
    }
    setTicks(2);
    sound.ok();
    if (outcome.probe.desktopConnect) {
      setStep("trust");
      say(t("screens.connect.trust", { host: hostOf(target) }));
    } else toKey(t("screens.connect.askKey"));
  };

  const connectKey = async () => {
    const token = key.trim();
    if (!token) return say(t("screens.connect.keyEmpty"), "panic");
    const current = ++run.current;
    setBusy(true);
    say(t("screens.connect.trying"));
    // `key` 是该说哪一句，`fault` 是给开发看的原因码。
    const fail = (key: string, fault: Omit<FaultInput, "area">) => {
      setBusy(false);
      say(
        t(`screens.connect.key.${key}`),
        "panic",
        blame(fault, `station_key:${origin}`),
      );
    };
    // 云厂商不先探一遍：那一步问的是中转站才有的接口。连接本身就会核对密钥。
    if (!preset) {
      const outcome = await lookAtStation(origin, token);
      if (current !== run.current) return;
      if (!outcome.ok)
        return fail("error", { status: "probe", code: outcome.reason });
      const { tokenStatus } = outcome.probe;
      if (tokenStatus !== "valid")
        return fail(
          ["invalid", "no_quota"].includes(tokenStatus) ? tokenStatus : "error",
          { status: "probe", code: `token_${tokenStatus}` },
        );
    }
    let failure: [string, Omit<FaultInput, "area">] | null = null;
    try {
      const projection = await connectWithKey(origin, token);
      if (projection.status !== "signed_in")
        failure = [
          projection.status === "secure_storage_unavailable"
            ? "storage"
            : projection.reasonCode === "key_rejected"
              ? "rejected"
              : "failed",
          {
            status: projection.status,
            code: projection.reasonCode || projection.status,
          },
        ];
    } catch (error) {
      failure = [
        "failed",
        { code: error instanceof Error ? error.message : String(error) },
      ];
    }
    const left = current !== run.current;
    if (failure) return left ? undefined : fail(...failure);
    // 走到这里，本机已经存好新密钥、换到这个站了。中途关了面板或者点了上一步
    // 也一样要跟过去，不然界面还停在原来那个站上，和本机实际连的对不上。
    if (!left) {
      // 存好就从输入框里清掉，不在界面上露着。
      setKey("");
      setBusy(false);
    }
    onLineChange(`${STATION_KEY_LINE_PREFIX}${origin}`);
    onConnected({
      host: preset ? vendorName(preset, t) : hostOf(origin),
      viaKey: true,
    });
  };

  // 浏览器那边有结果了。
  const seen = useRef(0);
  useEffect(() => {
    if (!linkEvent || linkEvent.at === seen.current) return;
    seen.current = linkEvent.at;
    if (!open || (step !== "browser" && step !== "working")) {
      // 不是从这里发起的（比如在站点网页上点了「打开客户端」）：结果一样要让人看到。
      if (linkEvent.phase === "signed_in")
        return onConnected({
          host: linkEvent.lineId ? hostOfLine(linkEvent.lineId) : null,
          viaKey: false,
        });
      const failed = linkEvent.phase === "failed";
      const text = failed
        ? t(`stationConnect.reason.${linkEvent.reasonCode}`, {
            defaultValue: t("screens.connect.strayFailed"),
          })
        : t("screens.connect.trying");
      const fault = failed
        ? reportFault({
            area: "connect",
            status: "station_connect",
            code: linkEvent.reasonCode || "station_connect_failed",
          })
        : undefined;
      return open
        ? say(text, failed ? "panic" : "idle", fault)
        : onNotice(text, failed ? "panic" : undefined);
    }
    if (linkEvent.phase === "connecting") {
      setStep("working");
      say(t("screens.connect.trying"));
    } else if (linkEvent.phase === "signed_in") {
      onConnected({ host: hostOf(origin), viaKey: false });
    } else if (linkEvent.reasonCode === "connect_loopback_unavailable") {
      toKey(t("screens.connect.askKey"));
    } else {
      setStep("browser");
      say(
        t(`stationConnect.reason.${linkEvent.reasonCode}`, {
          defaultValue: t("screens.connect.browserRetry"),
        }),
        "panic",
        blame({
          status: "station_connect",
          code: linkEvent.reasonCode || "station_connect_failed",
        }),
      );
    }
  }, [linkEvent, onConnected, onNotice, open, origin, say, step, t, toKey]);

  const close = () => {
    run.current += 1;
    onClose();
  };
  const back = (
    <button
      type="button"
      className="go alt"
      // 确认站点这一步，回车默认是「不连」。
      autoFocus={step === "trust"}
      onClick={toUrl}
    >
      {t("screens.connect.back")}
    </button>
  );

  return (
    <div
      className={open ? "sheet on" : "sheet"}
      data-testid="kaifan-connect"
      data-step={step}
      aria-hidden={!open}
      onClick={(event) => {
        if (dismissible && event.target === event.currentTarget) close();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && dismissible) close();
      }}
    >
      <div
        className="panel glass cnp"
        role="dialog"
        aria-modal="true"
        aria-label={t("screens.connect.title")}
      >
        {dismissible && (
          <button
            type="button"
            className="x"
            aria-label={t("screens.close")}
            onClick={close}
          >
            ×
          </button>
        )}
        <header className="dh">
          <img src={chibiOf("gpt", mood)} alt="" />
          <div>
            <small className="who" style={{ ["--hc" as string]: guide.color }}>
              {t("roster.gpt.name")}
              <small>{guide.brand}</small>
            </small>
            <p aria-live="polite" data-testid="kaifan-connect-says">
              {typed}
            </p>
            <FaultNote fault={fault} />
          </div>
        </header>

        {step === "url" && (
          <>
            <section
              className="featured-station"
              aria-labelledby="kf-featured"
              data-testid="kaifan-connect-featured"
            >
              <div className="featured-station-info">
                <img
                  className="featured-station-logo"
                  src={brandLogo}
                  alt=""
                  draggable={false}
                />
                <div className="featured-station-copy">
                  <div className="featured-station-head">
                    <h3 id="kf-featured">
                      {t("screens.connect.featuredName")}
                    </h3>
                    <span className="featured-station-badge">
                      {t("screens.connect.featuredBadge")}
                    </span>
                  </div>
                  <p className="featured-station-desc">
                    {t("screens.connect.featuredDesc")}
                  </p>
                  <span className="featured-station-host">
                    {hostOf(REFERENCE_STATION_ORIGIN)}
                  </span>
                </div>
              </div>
              <button
                type="button"
                className="go featured-station-cta"
                data-testid="kaifan-connect-yeschoy"
                disabled={busy}
                onClick={connectFeatured}
              >
                {t("screens.connect.featuredGo")}
              </button>
            </section>
            <section className="grp" aria-labelledby="kf-relay">
              <h3 id="kf-relay">
                {t("screens.connect.groupRelay")}
                <small>{t("screens.connect.groupRelayNote")}</small>
              </h3>
              <form
                className="row"
                onSubmit={(event) => {
                  event.preventDefault();
                  void check();
                }}
              >
                <label htmlFor="kf-url" className="vh">
                  {t("screens.connect.urlLabel")}
                </label>
                <input
                  id="kf-url"
                  ref={urlInput}
                  className="inp"
                  value={url}
                  onChange={(event) => setUrl(event.target.value)}
                  placeholder={t("screens.connect.urlPlaceholder")}
                  autoComplete="off"
                  spellCheck={false}
                  disabled={busy}
                />
                <button type="submit" className="go alt" disabled={busy}>
                  {t("screens.connect.next")}
                </button>
              </form>
              <p className="hint">{t("screens.connect.urlHint")}</p>
            </section>
            {families.length > 0 && (
              <section className="grp" aria-labelledby="kf-cloud">
                <h3 id="kf-cloud">
                  {t("screens.connect.groupCloud")}
                  <small>{t("screens.connect.groupCloudNote")}</small>
                </h3>
                <div className="vds" data-testid="kaifan-connect-vendors">
                  {families
                    .filter((family) => moreCloud || family.common)
                    .map((family) => (
                      <button
                        key={family.family}
                        type="button"
                        className="vd"
                        onClick={() => pickVendor(family)}
                      >
                        <b>{vendorName(family.regions[0], t)}</b>
                        <small>
                          {t(
                            family.billing === "plan"
                              ? "screens.connect.tagPlan"
                              : "screens.connect.tagPayg",
                          )}
                        </small>
                      </button>
                    ))}
                </div>
                {families.some((family) => !family.common) && (
                  <button
                    type="button"
                    className="fold"
                    aria-expanded={moreCloud}
                    onClick={() => setMoreCloud((shown) => !shown)}
                  >
                    {moreCloud
                      ? t("screens.connect.less")
                      : t("screens.connect.more", {
                          count: families.filter((family) => !family.common)
                            .length,
                        })}
                  </button>
                )}
              </section>
            )}
          </>
        )}

        {step === "checking" && (
          <>
            <ol className="cl">
              <li className={ticks > 0 ? "ok" : undefined}>
                {t("screens.connect.stepFind")}
              </li>
              <li className={ticks > 1 ? "ok" : undefined}>
                {t("screens.connect.stepLogin")}
              </li>
            </ol>
            <div className="ft">
              {back}
              <i />
            </div>
          </>
        )}

        {step === "trust" && (
          <>
            <p className="quote">
              <b>{hostOf(origin)}</b>
              <br />
              {t("screens.connect.trustNote")}
            </p>
            <div className="ft">
              {back}
              <i />
              <button
                type="button"
                className="go"
                disabled={busy}
                onClick={() => void openBrowser(origin)}
              >
                {t("screens.connect.trustGo")}
              </button>
            </div>
          </>
        )}

        {(step === "browser" || step === "working") && (
          <>
            <ol className="cl">
              <li className="ok">{t("screens.connect.stepOpened")}</li>
              <li className={step === "working" ? "ok" : undefined}>
                {t("screens.connect.stepAllow")}
              </li>
              <li>{t("screens.connect.stepBack")}</li>
            </ol>
            <p className="hint">{t("screens.connect.browserHint")}</p>
            <div className="ft">
              {back}
              <i />
              <button
                type="button"
                className="go alt"
                onClick={() => toKey(t("screens.connect.askKeyInstead"))}
              >
                {t("screens.connect.useKey")}
              </button>
              <button
                type="button"
                className="go"
                disabled={busy}
                onClick={() => void openBrowser(origin)}
              >
                {t("screens.connect.reopen")}
              </button>
            </div>
          </>
        )}

        {step === "vendor" && vendor && preset && (
          <form
            style={{ display: "contents" }}
            onSubmit={(event) => {
              event.preventDefault();
              void connectKey();
            }}
          >
            {vendor.regions.length > 1 && (
              <p
                className="seg"
                role="group"
                aria-label={t("screens.connect.region")}
              >
                {vendor.regions.map((item, at) => (
                  <button
                    key={item.id}
                    type="button"
                    aria-pressed={at === region}
                    disabled={busy}
                    onClick={() => pickVendor(vendor, at)}
                  >
                    {t(`screens.connect.region_${item.region ?? "cn"}`)}
                  </button>
                ))}
              </p>
            )}
            <div>
              <label htmlFor="kf-key">{t("screens.connect.keyLabel")}</label>
              <input
                id="kf-key"
                ref={keyInput}
                className="inp"
                type="password"
                value={key}
                onChange={(event) => setKey(event.target.value)}
                placeholder={t("screens.connect.vendorKeyPlaceholder")}
                autoComplete="off"
                spellCheck={false}
                disabled={busy}
              />
            </div>
            {preset.billing === "plan" ? (
              <p
                className="quote warn"
                role="note"
                data-testid="kaifan-connect-risk"
              >
                <b>{t("screens.connect.planRiskTitle")}</b>
                <br />
                {t("screens.connect.planRisk", { name: vendorName(preset, t) })}
              </p>
            ) : (
              <p className="hint">{t("screens.connect.paygNote")}</p>
            )}
            {(preset.onlyTools.length > 0 || preset.unverifiable) && (
              <p className="hint" data-testid="kaifan-connect-limits">
                {preset.onlyTools.length > 0 &&
                  t("screens.connect.onlyTools", {
                    apps: preset.onlyTools
                      .map((tool) => {
                        const app = findApp(tool);
                        return app ? appDisplayName(app.id, app.name, t) : tool;
                      })
                      .join(t("screens.connect.listJoin")),
                  })}
                {preset.unverifiable && t("screens.connect.unverifiable")}
              </p>
            )}
            <div className="ft">
              {back}
              <i />
              <button
                type="button"
                className="go alt"
                onClick={() => void openKeyPage()}
              >
                {t("screens.connect.getKey")}
              </button>
              <button type="submit" className="go" disabled={busy}>
                {t(busy ? "screens.connect.connecting" : "screens.connect.go")}
              </button>
            </div>
          </form>
        )}

        {step === "key" && (
          <form
            style={{ display: "contents" }}
            onSubmit={(event) => {
              event.preventDefault();
              void connectKey();
            }}
          >
            <div>
              <label htmlFor="kf-key">{t("screens.connect.keyLabel")}</label>
              <input
                id="kf-key"
                ref={keyInput}
                className="inp"
                type="password"
                value={key}
                onChange={(event) => setKey(event.target.value)}
                placeholder={t("screens.connect.keyPlaceholder")}
                autoComplete="off"
                spellCheck={false}
                disabled={busy}
              />
            </div>
            <p className="hint">{t("screens.connect.keyHint")}</p>
            <div className="ft">
              {back}
              <i />
              <button type="submit" className="go" disabled={busy}>
                {t(busy ? "screens.connect.connecting" : "screens.connect.go")}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
