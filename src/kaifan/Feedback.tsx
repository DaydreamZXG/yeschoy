import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

const KINDS = ["bug", "experience"] as const;
type FeedbackKind = (typeof KINDS)[number];

/** 左下角的反馈：两种反馈各一个按钮，点了在浏览器里打开预填好的 GitHub issue。 */
export function Feedback() {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [failed, setFailed] = useState(false);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const away = (event: PointerEvent) => {
      if (!box.current?.contains(event.target as Node)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", away);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", away);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  const send = async (kind: FeedbackKind) => {
    try {
      await invoke("open_feedback_v1", { kind });
      setFailed(false);
      setOpen(false);
    } catch {
      setFailed(true);
    }
  };

  return (
    <div className="fb" ref={box}>
      <a
        href="#feedback"
        data-testid="kaifan-nav-feedback"
        aria-expanded={open}
        onClick={(event) => {
          event.preventDefault();
          setFailed(false);
          setOpen((value) => !value);
        }}
      >
        <svg viewBox="0 0 24 24">
          <path d="M4 5h16v11H9l-5 4z" />
        </svg>
        {t("kaifan.feedback.nav")}
      </a>
      {open && (
        <div
          className="fb-pop"
          role="dialog"
          aria-label={t("kaifan.feedback.nav")}
        >
          {KINDS.map((kind) => (
            <button
              key={kind}
              type="button"
              data-testid={`kaifan-feedback-${kind}`}
              onClick={() => void send(kind)}
            >
              <b>{t(`kaifan.feedback.${kind}`)}</b>
              <small>{t(`kaifan.feedback.${kind}Hint`)}</small>
            </button>
          ))}
          <p className={failed ? "bad" : undefined}>
            {t(failed ? "kaifan.feedback.failed" : "kaifan.feedback.note")}
          </p>
        </div>
      )}
    </div>
  );
}
