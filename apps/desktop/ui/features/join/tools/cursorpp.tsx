import { useState } from "react";
import { useTranslation } from "react-i18next";
import { copyText } from "../../../platform/clipboard";
import type { JoinToolConsentProps, JoinToolExtras } from "./index";

function CursorppConsent({
  checked,
  onChange,
  installing,
}: JoinToolConsentProps) {
  const { t } = useTranslation();
  return (
    <label className="cl-note" data-testid="kaifan-join-cursorpp-consent">
      <input
        type="checkbox"
        checked={checked}
        onChange={(event) => onChange(event.target.checked)}
      />{" "}
      {t(
        installing
          ? "screens.join.cursorppInstallConsent"
          : "screens.join.cursorppConsent",
      )}
    </label>
  );
}

const CURSORPP_INSTALL = "npx @cometix/ccursor install";
const CURSORPP_UNINSTALL = "npx @cometix/ccursor uninstall";

/**
 * 没装 Cursor++ 时给出安装步骤。YesChoy 不替用户跑这条命令：它会改 Cursor
 * 自己的程序文件，装不装、担不担这个风险，得用户自己拿主意。
 */
function CursorppGuide() {
  const { t } = useTranslation();
  const [copied, setCopied] = useState<"ok" | "failed" | null>(null);
  const copy = async () => {
    setCopied((await copyText(CURSORPP_INSTALL)) ? "ok" : "failed");
  };

  return (
    <div
      className="oth cursorpp-guide"
      data-testid="kaifan-join-cursorpp-guide"
    >
      <ol>
        <li>{t("screens.join.cursorppGuide.node")}</li>
        <li>
          {t("screens.join.cursorppGuide.run")}
          <dl>
            <div>
              <dt>{t("screens.join.cursorppGuide.command")}</dt>
              <dd>
                <code title={CURSORPP_INSTALL}>{CURSORPP_INSTALL}</code>
                <button
                  type="button"
                  className="sm"
                  onClick={() => void copy()}
                >
                  {t(
                    copied === "ok"
                      ? "screens.join.other.copied"
                      : "screens.join.other.copy",
                  )}
                </button>
              </dd>
            </div>
          </dl>
        </li>
        <li>{t("screens.join.cursorppGuide.restart")}</li>
      </ol>
      {copied === "failed" && (
        <p className="mend" role="alert">
          {t("screens.join.other.copyFailed")}
        </p>
      )}
      <div className="mend" role="note" data-testid="kaifan-join-cursorpp-risk">
        <strong>{t("screens.join.cursorppGuide.riskTitle")}</strong>
        <ul>
          <li>{t("screens.join.cursorppGuide.riskPatch")}</li>
          <li>{t("screens.join.cursorppGuide.riskTerms")}</li>
          <li>{t("screens.join.cursorppGuide.riskUpdate")}</li>
          <li>
            {t("screens.join.cursorppGuide.riskUninstall", {
              command: CURSORPP_UNINSTALL,
            })}
          </li>
        </ul>
      </div>
    </div>
  );
}

/** Cursor++ 是用户自装的第三方插件：不自动找路径、不提供下载页、写配置前需勾选同意。 */
export const CURSORPP_EXTRAS: JoinToolExtras = {
  absentNeed: "cursorpp",
  noManualLocation: true,
  noInstallGuide: true,
  requiresConsent: true,
  Consent: CursorppConsent,
  AbsentGuide: CursorppGuide,
};
