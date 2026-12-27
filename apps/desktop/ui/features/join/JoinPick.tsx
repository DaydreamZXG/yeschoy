import type { Dispatch, SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import type { ActivationToolId } from "../../domain/configuration/activation";
import type { AutoImageMcpInput } from "../../domain/image-mcp/imageMcpApi";
import type { ToolConnection } from "../../domain/configuration/connections";
import type { OpenResult } from "../../domain/configuration/launchApi";
import type { AccountLineId } from "../../domain/account/lineId";
import { modelDisplayName } from "../../domain/model-profiles/profile";
import { joinModel, type CardPicks } from "../../domain/configuration/cardInfo";
import { JoinAlong } from "./JoinAlong";
import { JoinApps } from "./JoinApps";
import { JoinFooter } from "./JoinFooter";
import { JoinNotes } from "./JoinNotes";
import type { JoinActivate } from "./joinActivate";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import { OtherApps } from "./OtherApps";
import type { ProviderPreset } from "../../domain/station/providers";
import { ROSTER, chibiOf } from "../../domain/roster/roster";
import { sound } from "../../platform/sound/sound";

interface Props {
  lineId: AccountLineId;
  preset: ProviderPreset | null;
  connections: ToolConnection[];
  picks: CardPicks;
  scan: JoinScan;
  pricing: JoinPricing;
  activate: JoinActivate;
  appName: string;
  /** 她的名字。 */
  name: string;
  onReconnect: () => void;
  onOpen?: (toolId: ActivationToolId) => Promise<OpenResult>;
  other: boolean;
  setOther: (on: boolean) => void;
  moreApps: boolean;
  setMoreApps: Dispatch<SetStateAction<boolean>>;
  cursorppAllowed: boolean;
  setCursorppAllowed: Dispatch<SetStateAction<boolean>>;
  autoImageMcp: AutoImageMcpInput | null;
  injectImageMcp: boolean;
  setInjectImageMcp: Dispatch<SetStateAction<boolean>>;
}

/** 「选」这一步：挑应用、挑人、挑型号和方案，点一下接入。 */
export function JoinPick({
  lineId,
  preset,
  connections,
  picks,
  scan,
  pricing,
  activate,
  appName,
  name,
  onReconnect,
  onOpen,
  other,
  setOther,
  moreApps,
  setMoreApps,
  cursorppAllowed,
  setCursorppAllowed,
  autoImageMcp,
  injectImageMcp,
  setInjectImageMcp,
}: Props) {
  const { t } = useTranslation();
  const {
    status,
    look,
    byHand,
    options,
    installationId,
    setInstall,
    saved,
    retired,
  } = scan;
  const {
    ids,
    cast,
    people,
    who,
    modelId,
    offered,
    gone,
    billingGroup,
    worker,
    room,
    companions,
    recommendedCompanions,
    recommendedOn,
    allSelectableCompanions,
    allOn,
    broughtCountOf,
    modelOption,
    planName,
    withSaving,
    onlySaving,
    strategy,
    selectedVendors,
    vendorPicked,
    alongUnlocked,
    planChosenElsewhere,
    hasPriceChoices,
    applyStrategy,
    bringRecommended,
    bringAll,
    pickPlan,
    pickModel,
    pickWho,
  } = pricing;
  // 现在连的这一家只带得动一部分人（有人在、也有人不在）：给一条去换一家的路。
  const someoneMissing =
    people.some((id) => cast[id]) && people.some((id) => !cast[id]);
  const { spotting, spot, pointOut } = activate;
  const nobodyHere = people.every((id) => !cast[id]);
  // 这个站没有的同学不摆出来；一个都没有时照旧全摆着，旁边那句话带用户去授权。
  const shown = nobodyHere ? people : people.filter((id) => cast[id]);
  return (
    <>
      <header className="join-head">
        <h2>
          {t("screens.join.title")}
          <small>{t("screens.join.sub")}</small>
        </h2>
      </header>
      <div className="join-body">
        <p className="lbl">
          <b>{t("screens.join.whichApp")}</b>
          {status === "loading" && t("screens.join.looking")}
          {status === "failed" && (
            <>
              {t("screens.join.lookFailed")}
              <button type="button" className="sm" onClick={() => void look()}>
                {t("screens.join.lookAgain")}
              </button>
            </>
          )}
        </p>
        <JoinApps
          lineId={lineId}
          connections={connections}
          scan={scan}
          pricing={pricing}
          other={other}
          setOther={setOther}
          moreApps={moreApps}
          setMoreApps={setMoreApps}
        />
        {other || byHand ? (
          <>
            <OtherApps
              lineId={lineId}
              preset={preset}
              modelId={modelId ?? ""}
              viaKey={lineId.startsWith("station_key:")}
              byHand={other ? undefined : appName}
            />
            {!other && (
              // 命令行版装在我没找的地方：指给我，就能一键接。
              <p
                className="mend"
                role="note"
                data-testid="kaifan-join-byhand-cli"
              >
                {t("screens.join.byHandCli", { app: appName })}
                <button
                  type="button"
                  className="sm"
                  disabled={spotting}
                  onClick={() => void pointOut()}
                >
                  {t("screens.join.pointOut")}
                </button>
                {spot && (
                  <span role="alert">
                    {t(`screens.join.spot.${spot}`, { app: appName })}
                  </span>
                )}
              </p>
            )}
          </>
        ) : (
          <>
            {options.length > 1 && (
              <p className="lbl pickat">
                <b>{t("screens.join.whichInstall")}</b>
                {options.map((item) => (
                  <button
                    key={item.installationId}
                    type="button"
                    className="sm"
                    aria-pressed={item.installationId === installationId}
                    onClick={() => setInstall(item.installationId)}
                  >
                    {item.label}
                    {item.version && ` · ${item.version}`}
                  </button>
                ))}
              </p>
            )}
            {!retired && modelId && hasPriceChoices && (
              <div
                className="join-strategy"
                role="group"
                aria-label={t("screens.join.strategyTitle")}
                data-testid="kaifan-join-strategy"
              >
                <b className="join-strategy-label">
                  <span
                    className="join-step-num"
                    data-done=""
                    aria-hidden="true"
                  >
                    1
                  </span>
                  {t("screens.join.strategyTitle")}
                </b>
                <div className="join-strategy-pills">
                  <button
                    type="button"
                    className="strategy-pill is-cheap"
                    data-testid="kaifan-join-strategy-cheap"
                    aria-pressed={!gone && strategy === "cheap"}
                    onClick={() => {
                      sound.tick();
                      applyStrategy("cheap");
                    }}
                  >
                    <span>{t("screens.join.strategyCheap")}</span>
                    <small>{t("screens.join.strategyCheapHint")}</small>
                  </button>
                  <button
                    type="button"
                    className="strategy-pill is-value"
                    data-testid="kaifan-join-strategy-value"
                    aria-pressed={!gone && strategy === "value"}
                    onClick={() => {
                      sound.tick();
                      applyStrategy("value");
                    }}
                  >
                    <span>{t("screens.join.strategyValue")}</span>
                    <small>{t("screens.join.strategyValueHint")}</small>
                  </button>
                  <button
                    type="button"
                    className="strategy-pill is-quality"
                    data-testid="kaifan-join-strategy-quality"
                    aria-pressed={!gone && strategy === "quality"}
                    onClick={() => {
                      sound.tick();
                      applyStrategy("quality");
                    }}
                  >
                    <span>{t("screens.join.strategyQuality")}</span>
                    <small>{t("screens.join.strategyQualityHint")}</small>
                  </button>
                </div>
              </div>
            )}
            <p className="lbl pickat">
              <b>
                {!retired && modelId && (
                  <span
                    className="join-step-num"
                    data-done={vendorPicked ? "" : undefined}
                    aria-hidden="true"
                  >
                    {hasPriceChoices ? 2 : 1}
                  </span>
                )}
                {t(
                  room === "one"
                    ? "screens.join.whichOne"
                    : "screens.join.whichDefault",
                )}
              </b>
              {ids &&
                ids.length > 1 &&
                modelId &&
                (room === "one" || (!!saved && !vendorPicked)) && (
                  <select
                    className="inp join-select"
                    aria-label={t("screens.join.model")}
                    value={modelId}
                    onChange={(event) => pickModel(event.target.value)}
                  >
                    {ids.map((id) => (
                      <option key={id} value={id}>
                        {modelOption(id)}
                      </option>
                    ))}
                  </select>
                )}
              {modelId &&
                !planChosenElsewhere &&
                (offered.length > 1 || (gone && offered.length > 0)) && (
                  <select
                    className="inp join-select"
                    aria-label={t("screens.card.plan")}
                    data-testid="kaifan-join-plan-select"
                    data-gone={gone ? "" : undefined}
                    value={billingGroup}
                    onChange={(event) => pickPlan(event.target.value)}
                  >
                    {gone && (
                      <option value={billingGroup} disabled>
                        {t("screens.join.planUnavailableOption", {
                          plan: planName(billingGroup),
                        })}
                      </option>
                    )}
                    {offered.map((id) => (
                      <option key={id} value={id}>
                        {withSaving(planName(id), modelId, id)}
                      </option>
                    ))}
                  </select>
                )}
              {onlySaving && (
                <small className="sv" data-testid="kaifan-join-saving">
                  {t("screens.join.onlyPlan", {
                    plan: planName(offered[0]),
                    saving: onlySaving,
                  })}
                </small>
              )}
              {!retired &&
                room !== "one" &&
                companions.length > 0 &&
                (recommendedCompanions.length > 0 ||
                  allSelectableCompanions.length > 1) && (
                  <span className="join-presets">
                    {recommendedCompanions.length > 0 && (
                      <button
                        type="button"
                        className="sm"
                        data-testid="kaifan-join-preset-recommended"
                        aria-pressed={recommendedOn}
                        onClick={() => {
                          sound.tick();
                          bringRecommended();
                        }}
                      >
                        {t("screens.join.presetRecommended")}
                      </button>
                    )}
                    {allSelectableCompanions.length > 1 && (
                      <button
                        type="button"
                        className="sm"
                        data-testid="kaifan-join-preset-all"
                        aria-pressed={allOn}
                        onClick={() => {
                          sound.tick();
                          bringAll();
                        }}
                      >
                        {t("screens.join.presetAll", {
                          count: 1 + allSelectableCompanions.length,
                        })}
                      </button>
                    )}
                  </span>
                )}
            </p>
            {nobodyHere && (
              <p
                className="mend"
                role="note"
                data-testid="kaifan-join-auth-prompt"
              >
                {t("screens.join.authRequired")}
                <button
                  type="button"
                  className="sm"
                  onClick={() => onReconnect()}
                >
                  {t("screens.join.authGo")}
                </button>
              </p>
            )}
            <div className="cards">
              {shown.map((id, index) => {
                const here = !!cast[id];
                const on =
                  room === "one" ? id === who : selectedVendors.includes(id);
                const primary = id === who;
                const extraCount = broughtCountOf(id);
                return (
                  <button
                    key={id}
                    type="button"
                    className="cd"
                    data-who={id}
                    style={{ ["--c" as string]: ROSTER[id].color }}
                    aria-pressed={on}
                    data-brought={extraCount > 0 ? "" : undefined}
                    disabled={!here}
                    onClick={() => {
                      pickWho(id);
                      sound.pop(500 + index * 45);
                    }}
                  >
                    <img src={chibiOf(id, on ? "happy" : "idle")} alt="" />
                    {extraCount > 0 && (
                      <mark
                        className="card-extra"
                        data-testid={`kaifan-join-card-extra-${id}`}
                      >
                        {t("screens.join.cardBrought", { count: extraCount })}
                      </mark>
                    )}
                    {id === worker && <em>{t("screens.join.onDuty")}</em>}
                    <b>
                      {t(`roster.${id}.name`)}
                      <small>{ROSTER[id].brand.toUpperCase()}</small>
                    </b>
                    <span>
                      {here
                        ? modelDisplayName(
                            primary && modelId
                              ? modelId
                              : joinModel(id, cast[id], undefined, picks),
                          )
                        : t("screens.join.notHere")}
                    </span>
                  </button>
                );
              })}
            </div>
            {someoneMissing && (
              <p
                className="mend"
                role="note"
                data-testid="kaifan-join-switch-vendor"
              >
                {t("screens.join.switchVendor")}
                <button
                  type="button"
                  className="sm"
                  onClick={() => onReconnect()}
                >
                  {t("screens.join.switchVendorGo")}
                </button>
              </p>
            )}
            {alongUnlocked && (
              <JoinAlong
                pricing={pricing}
                retired={retired}
                appName={appName}
              />
            )}
            <JoinNotes
              preset={preset}
              scan={scan}
              pricing={pricing}
              activate={activate}
              appName={appName}
            />
          </>
        )}
      </div>
      {!(other || byHand) && (
        <JoinFooter
          scan={scan}
          pricing={pricing}
          activate={activate}
          appName={appName}
          name={name}
          onReconnect={onReconnect}
          onOpen={onOpen}
          cursorppAllowed={cursorppAllowed}
          setCursorppAllowed={setCursorppAllowed}
          autoImageMcp={autoImageMcp}
          injectImageMcp={injectImageMcp}
          setInjectImageMcp={setInjectImageMcp}
        />
      )}
    </>
  );
}
