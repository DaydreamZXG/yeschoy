import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { prefersCalm } from "../platform/sound/sound";
import { BrandLogo } from "../shared/BrandLogo";

interface Props {
  /** 首屏数据是否已就绪；就绪后立即触发柔和淡出，最长不超过 0.8 秒。 */
  ready?: boolean;
  /** 兼容旧调用方的可选信息（不再做多步假开机播报）。 */
  station?: string | null;
  castCount?: number | null;
  onDone: () => void;
}

const MIN_MS = 260;
const MAX_MS = 560;
const FADE_MS = 220;

/**
 * 极简开机遮罩：一碗青菜 Logo 轻呼吸，首屏数据就绪立刻淡出，最长不超 0.8 秒。
 * 系统里关了动效的人直接跳过；按 Esc 可随时跳过。
 */
export function Boot({ ready = true, onDone }: Props) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const done = useRef(onDone);
  done.current = onDone;
  const minReached = useRef(false);
  const readyRef = useRef(ready);
  readyRef.current = ready;
  const startedFade = useRef(false);
  const fadeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const reveal = useRef(() => {
    if (startedFade.current) return;
    startedFade.current = true;
    setOpen(true);
    fadeTimer.current = setTimeout(() => done.current(), FADE_MS);
  });

  useEffect(() => {
    if (prefersCalm()) {
      done.current();
      return;
    }
    const minTimer = setTimeout(() => {
      minReached.current = true;
      if (readyRef.current) reveal.current();
    }, MIN_MS);
    const maxTimer = setTimeout(() => {
      reveal.current();
    }, MAX_MS);
    const skip = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (fadeTimer.current) clearTimeout(fadeTimer.current);
        startedFade.current = true;
        done.current();
      }
    };
    window.addEventListener("keydown", skip);
    return () => {
      clearTimeout(minTimer);
      clearTimeout(maxTimer);
      if (fadeTimer.current) clearTimeout(fadeTimer.current);
      window.removeEventListener("keydown", skip);
    };
  }, []);

  useEffect(() => {
    if (ready && minReached.current) reveal.current();
  }, [ready]);

  return (
    <div
      className={open ? "boot open" : "boot"}
      data-testid="kaifan-boot"
      aria-hidden="true"
    >
      <div className="veil" />
      <div className="boot-mark">
        <BrandLogo className="boot-logo" />
        <b className="boot-name">{t("screens.appName")}</b>
      </div>
    </div>
  );
}
