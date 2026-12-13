import { useTranslation } from "react-i18next";
import { CursorppGuide } from "./CursorppGuide";
import type { JoinToolConsentProps, JoinToolExtras } from "./index";

function CursorppConsent({ checked, onChange }: JoinToolConsentProps) {
  const { t } = useTranslation();
  return (
    <label className="cl-note" data-testid="kaifan-join-cursorpp-consent">
      <input
        type="checkbox"
        checked={checked}
        onChange={(event) => onChange(event.target.checked)}
      />{" "}
      {t("screens.join.cursorppConsent")}
    </label>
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
