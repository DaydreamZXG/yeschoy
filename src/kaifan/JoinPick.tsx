import type { Dispatch, SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import type { ActivationToolId } from "../configuration/activation";
import type { ToolConnection } from "../configuration/connections";
import type { OpenResult } from "../configuration/launchApi";
import type { AccountLineId } from "../configuration/preview";
import { modelDisplayName } from "../model-profiles/profile";
import { joinModel, type CardPicks } from "./cardInfo";
import { JoinAlong } from "./JoinAlong";
import { JoinApps } from "./JoinApps";
import { JoinFooter } from "./JoinFooter";
import { JoinNotes } from "./JoinNotes";
import type { JoinActivate } from "./joinActivate";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import { OtherApps } from "./OtherApps";
import type { ProviderPreset } from "./providers";
import { ROSTER, chibiOf } from "./roster";
import { sound } from "./sound";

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
    modelOption,
    planName,
    withSaving,
    onlySaving,
    setChosenPlan,
    pickModel,
    pickWho,
  } = pricing;
  const { spotting, spot, pointOut } = activate;
  return (
    <>
      <h2>
        {t("kaifan.join.title")}
        <small>{t("kaifan.join.sub")}</small>
      </h2>
      <p className="lbl">
        <b>{t("kaifan.join.whichApp")}</b>
        {status === "loading" && t("kaifan.join.looking")}
        {status === "failed" && (
          <>
            {t("kaifan.join.lookFailed")}
            <button type="button" className="sm" onClick={() => void look()}>
              {t("kaifan.join.lookAgain")}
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
              {t("kaifan.join.byHandCli", { app: appName })}
              <button
                type="button"
                className="sm"
                disabled={spotting}
                onClick={() => void pointOut()}
              >
                {t("kaifan.join.pointOut")}
              </button>
              {spot && (
                <span role="alert">
                  {t(`kaifan.join.spot.${spot}`, { app: appName })}
                </span>
              )}
            </p>
          )}
        </>
      ) : (
        <>
          {options.length > 1 && (
            <p className="lbl pickat">
              <b>{t("kaifan.join.whichInstall")}</b>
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
            <b>{t("kaifan.join.whichOne")}</b>
            {ids && ids.length > 1 && modelId && (
              <select
                className="inp"
                aria-label={t("kaifan.join.model")}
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
                  aria-label={t("kaifan.card.plan")}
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
                {t("kaifan.join.onlyPlan", {
                  plan: planName(offered[0]),
                  saving: onlySaving,
                })}
              </small>
            )}
          </p>
          <div className="cards">
            {people.map((id, index) => {
              const here = !!cast[id];
              const on = id === who;
              return (
                <button
                  key={id}
                  type="button"
                  className="cd"
                  style={{ ["--c" as string]: ROSTER[id].color }}
                  aria-pressed={on}
                  disabled={!here}
                  onClick={() => {
                    pickWho(id);
                    sound.pop(500 + index * 45);
                  }}
                >
                  <img src={chibiOf(id, on ? "happy" : "idle")} alt="" />
                  {id === worker && <em>{t("kaifan.join.onDuty")}</em>}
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
                      : t("kaifan.join.notHere")}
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
            onOpen={onOpen}
            cursorppAllowed={cursorppAllowed}
            setCursorppAllowed={setCursorppAllowed}
          />
        </>
      )}
    </>
  );
}
