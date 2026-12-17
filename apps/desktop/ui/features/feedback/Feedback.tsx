import { useEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import {
  FEEDBACK_KINDS,
  FEEDBACK_LIMITS,
  submitFeedback,
  type FeedbackKind,
} from "../../domain/feedback/feedback";
import {
  drawerSpeaker,
  type Mood,
  type RosterId,
} from "../../domain/roster/roster";
import {
  reportFault,
  type ReportedFault,
} from "../../platform/diagnostics/faults";
import { isReasonCode } from "../../platform/ipc/contract";
import { openFeedback } from "../../platform/ipc/desktop";
import { sound } from "../../platform/sound/sound";
import { Drawer } from "../../shared/Drawer";
import { FaultNote } from "../../shared/FaultNote";

interface Props {
  open: boolean;
  who: RosterId;
  /** 当场收集脱敏后的诊断信息（和设置页共用同一套收集逻辑）。 */
  onDiagnose: () => Promise<string>;
  onClose: () => void;
}

interface SubmitError {
  code: string;
  fault: ReportedFault;
}

interface Receipt {
  issueNumber: number;
  kind: FeedbackKind;
}

/**
 * 反馈抽屉：应用内直接提交 Bug 反馈或体验建议，无需 GitHub 账号。
 *
 * 提交失败或用户想在公开仓库讨论时，也保留在浏览器里打开 GitHub 的退路。
 */
export function Feedback({ open, who, onDiagnose, onClose }: Props) {
  const { t } = useTranslation();
  const [kind, setKind] = useState<FeedbackKind>("bug");
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [contact, setContact] = useState("");
  const [attachDiag, setAttachDiag] = useState(true);
  const diagTouched = useRef(false);
  const [diag, setDiag] = useState<{ busy: boolean; text: string }>({
    busy: false,
    text: "",
  });
  const [submitting, setSubmitting] = useState(false);
  const [submitted, setSubmitted] = useState<Receipt | null>(null);
  const [error, setError] = useState<SubmitError | null>(null);
  const [browserFailed, setBrowserFailed] = useState(false);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    if (open) return;
    setError(null);
    setBrowserFailed(false);
    setDiag({ busy: false, text: "" });
    setSubmitted(null);
  }, [open]);

  const chooseKind = (next: FeedbackKind) => {
    if (submitting || next === kind) return;
    setKind(next);
    setError(null);
    setBrowserFailed(false);
    // 用户没手动拨过诊断开关时：Bug 默认附带，体验建议默认不附带。
    if (!diagTouched.current) setAttachDiag(next === "bug");
  };

  const loadDiag = async (): Promise<string> => {
    if (diag.text) return diag.text;
    setDiag((now) => ({ ...now, busy: true }));
    const collected = await onDiagnose().catch(() => "");
    if (alive.current) setDiag({ busy: false, text: collected });
    return collected;
  };

  const canSubmit =
    !submitting && title.trim().length > 0 && body.trim().length > 0;
  const dirty =
    !submitted &&
    (title.trim().length > 0 ||
      body.trim().length > 0 ||
      contact.trim().length > 0);

  const send = async () => {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    setBrowserFailed(false);
    try {
      const diagnostics = attachDiag ? await loadDiag() : "";
      const receipt = await submitFeedback({
        kind,
        title,
        body,
        contact,
        diagnostics: diagnostics || undefined,
      });
      if (!alive.current) return;
      sound.pop(660);
      setSubmitted({ issueNumber: receipt.issueNumber, kind });
      setTitle("");
      setBody("");
      setContact("");
      setDiag({ busy: false, text: "" });
    } catch (caught) {
      if (!alive.current) return;
      const code = isReasonCode(caught) ? caught : "unknown_error";
      setError({
        code,
        fault: reportFault({ area: "feedback", code }),
      });
    } finally {
      if (alive.current) setSubmitting(false);
    }
  };

  const onFormSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void send();
  };

  const openGitHub = async () => {
    setBrowserFailed(false);
    try {
      await openFeedback(kind);
    } catch {
      if (alive.current) setBrowserFailed(true);
    }
  };

  const resetForAnother = () => {
    setSubmitted(null);
    setError(null);
    setBrowserFailed(false);
    setDiag({ busy: false, text: "" });
  };

  const current: { text: string; mood: Mood } = submitting
    ? { text: t("screens.feedback.saysSubmitting"), mood: "idle" }
    : submitted
      ? {
          text: t("screens.feedback.saysDone", {
            number: submitted.issueNumber,
          }),
          mood: "happy",
        }
      : error
        ? {
            text: t(`screens.feedback.fail.${error.code}`, {
              defaultValue: t("screens.feedback.fail.generic"),
            }),
            mood: "panic",
          }
        : {
            text: t(`screens.feedback.says.${kind}`),
            mood: "happy",
          };

  const foot = submitted ? (
    <div className="feedback-actions">
      <button
        type="button"
        className="sb"
        data-testid="kaifan-feedback-another"
        onClick={resetForAnother}
      >
        {t("screens.feedback.another")}
      </button>
      <button
        type="button"
        className="go"
        data-testid="kaifan-feedback-done"
        onClick={onClose}
      >
        {t("screens.feedback.done")}
      </button>
    </div>
  ) : (
    <button
      type="button"
      className="go feedback-submit"
      data-testid="kaifan-feedback-submit"
      disabled={!canSubmit}
      onClick={() => void send()}
    >
      {t(
        submitting ? "screens.feedback.submitting" : "screens.feedback.submit",
      )}
    </button>
  );

  return (
    <Drawer
      open={open}
      testId="kaifan-feedback"
      label={t("screens.feedback.nav")}
      {...drawerSpeaker(who, current.mood, t)}
      says={current.text}
      dismissOnBackdrop={!dirty && !submitting}
      foot={foot}
      onClose={onClose}
    >
      <FaultNote fault={error?.fault ?? null} />
      {submitted ? (
        <section
          className="feedback-done"
          data-testid="kaifan-feedback-receipt"
        >
          <div className="feedback-done-head">
            <i className="mk" aria-hidden="true">
              ✓
            </i>
            <div>
              <b>{t("screens.feedback.doneTitle")}</b>
              <small>
                {t("screens.feedback.receipt", {
                  number: submitted.issueNumber,
                })}
              </small>
            </div>
          </div>
          <p className="nt">{t("screens.feedback.doneNote")}</p>
        </section>
      ) : (
        <form
          id="kaifan-feedback-form"
          className="feedback-form"
          onSubmit={onFormSubmit}
        >
          <section>
            <h4>{t("screens.feedback.kindLabel")}</h4>
            <div
              className="feedback-kinds"
              role="group"
              aria-label={t("screens.feedback.kindLabel")}
            >
              {FEEDBACK_KINDS.map((item) => (
                <button
                  key={item}
                  type="button"
                  className="feedback-kind"
                  data-testid={`kaifan-feedback-${item}`}
                  aria-pressed={kind === item}
                  disabled={submitting}
                  onClick={() => chooseKind(item)}
                >
                  <b>{t(`screens.feedback.${item}`)}</b>
                  <small>{t(`screens.feedback.${item}Hint`)}</small>
                </button>
              ))}
            </div>
          </section>

          <section className="feedback-fields">
            <label className="feedback-field">
              <span className="feedback-label-row">
                <span>{t("screens.feedback.titleLabel")}</span>
                <small className="feedback-count">
                  {title.length}/{FEEDBACK_LIMITS.title}
                </small>
              </span>
              <input
                type="text"
                className="feedback-input"
                data-testid="kaifan-feedback-title"
                maxLength={FEEDBACK_LIMITS.title}
                placeholder={t(`screens.feedback.${kind}TitlePlaceholder`)}
                value={title}
                disabled={submitting}
                onChange={(event) => {
                  setTitle(event.target.value);
                  if (error) setError(null);
                }}
              />
            </label>

            <label className="feedback-field">
              <span className="feedback-label-row">
                <span>{t("screens.feedback.bodyLabel")}</span>
                <small className="feedback-count">
                  {body.length}/{FEEDBACK_LIMITS.body}
                </small>
              </span>
              <textarea
                className="feedback-textarea"
                data-testid="kaifan-feedback-body"
                rows={5}
                maxLength={FEEDBACK_LIMITS.body}
                placeholder={t(`screens.feedback.${kind}BodyPlaceholder`)}
                value={body}
                disabled={submitting}
                onChange={(event) => {
                  setBody(event.target.value);
                  if (error) setError(null);
                }}
              />
            </label>

            <label className="feedback-field">
              <span className="feedback-label-row">
                <span>{t("screens.feedback.contactLabel")}</span>
                <small className="feedback-count">
                  {t("screens.feedback.optional")}
                </small>
              </span>
              <input
                type="text"
                className="feedback-input"
                data-testid="kaifan-feedback-contact"
                maxLength={FEEDBACK_LIMITS.contact}
                placeholder={t("screens.feedback.contactPlaceholder")}
                value={contact}
                disabled={submitting}
                onChange={(event) => setContact(event.target.value)}
              />
            </label>
          </section>

          <section>
            <div className="set feedback-diag-row">
              <span>
                {t("screens.feedback.diagLabel")}
                <small>{t("screens.feedback.diagNote")}</small>
              </span>
              <button
                type="button"
                className="tg"
                role="switch"
                aria-checked={attachDiag}
                aria-label={t("screens.feedback.diagLabel")}
                data-testid="kaifan-feedback-diag-switch"
                disabled={submitting}
                onClick={() => {
                  diagTouched.current = true;
                  setAttachDiag((value) => !value);
                }}
              />
            </div>
            {attachDiag && (
              <details
                className="diag-preview"
                onToggle={(event) => {
                  if (event.currentTarget.open && !diag.text && !diag.busy)
                    void loadDiag();
                }}
              >
                <summary className="lnk">
                  {t("screens.feedback.diagPreview")}
                </summary>
                {diag.busy ? (
                  <p className="nt">{t("screens.feedback.diagLoading")}</p>
                ) : (
                  diag.text && (
                    <pre data-testid="kaifan-feedback-diag-text">
                      {diag.text}
                    </pre>
                  )
                )}
              </details>
            )}
          </section>

          <div className="feedback-fallback">
            <p className="nt">
              {t("screens.feedback.note")}{" "}
              <button
                type="button"
                className="lnk"
                data-testid="kaifan-feedback-github"
                disabled={submitting}
                onClick={() => void openGitHub()}
              >
                {t("screens.feedback.openGithub")}
              </button>
            </p>
            {browserFailed && (
              <p className="nt feedback-bad" role="alert">
                {t("screens.feedback.browserFailed")}
              </p>
            )}
          </div>
        </form>
      )}
    </Drawer>
  );
}
