import type { Dispatch, SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import type { ActivationToolId } from "../../domain/configuration/activation";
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
    broughtCountOf,
    modelOption,
    planName,
    withSaving,
    onlySaving,
    setChosenPlan,
    pickModel,
    pickWho,
  } = pricing;
  const { spotting, spot, pointOut } = activate;
  const nobodyHere = people.every((id) => !cast[id]);
  return (
    <>
      <h2>
        {t("screens.join.title")}
        <small>{t("screens.join.sub")}</small>
      </h2>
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
          <p className="lbl pickat">
            <b>
              {t(
                room === "one"
                  ? "screens.join.whichOne"
                  : "screens.join.whichDefault",
              )}
            </b>
            {ids && ids.length > 1 && modelId && (
              <select
                className="inp"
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
              (offered.length > 1 || (gone && offered.length > 0)) && (
                <select
                  className="inp"
                  aria-label={t("screens.card.plan")}
                  data-testid="kaifan-join-plan-select"
                  value={billingGroup}
                  onChange={(event) => setChosenPlan(event.target.value)}
                >
                  {gone && (
                    <option value={billingGroup} disabled>
                      {planName(billingGroup)}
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
            {people.map((id, index) => {
              const here = !!cast[id];
              const on = id === who;
              const extraCount = broughtCountOf(id);
              return (
                <button
                  key={id}
                  type="button"
                  className="cd"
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
                          joinModel(
                            id,
                            cast[id],
                            on ? saved : undefined,
                            picks,
                          ),
                        )
                      : t("screens.join.notHere")}
                  </span>
                </button>
              );
            })}
          </div>
          <JoinAlong pricing={pricing} retired={retired} appName={appName} />
          <JoinNotes
            preset={preset}
            scan={scan}
            pricing={pricing}
            activate={activate}
            appName={appName}
          />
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
          />
        </>
      )}
    </>
  );
}
