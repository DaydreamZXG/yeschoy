import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ReportedFault } from "../platform/diagnostics/faults";
import { faultText } from "../platform/diagnostics/format";

interface Props {
  /** 刚出的错；`null` 时什么都不画。 */
  fault: ReportedFault | null;
}

/**
 * 出错那句话下面的一行小字：错误码和「复制」。拷走的是这一个错误的几行
 * （客户端、哪个应用、原因码、时间，加上日志里它前面那几步），贴给开发就能对上。
 */
export function FaultNote({ fault }: Props) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState<"yes" | "no" | null>(null);
  useEffect(() => setCopied(null), [fault]);
  useEffect(() => {
    if (copied !== "yes") return;
    const timer = setTimeout(() => setCopied(null), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  if (!fault) return null;
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(await faultText(fault));
      setCopied("yes");
    } catch {
      setCopied("no");
    }
  };
  return (
    <p className="fault-note" data-testid="kaifan-fault">
      {t("screens.fault.code")}
      <code>{fault.code}</code>
      <button
        type="button"
        className="lnk"
        data-testid="kaifan-fault-copy"
        onClick={() => void copy()}
      >
        {t(
          copied === "yes"
            ? "screens.fault.copied"
            : copied === "no"
              ? "screens.fault.copyFailed"
              : "screens.fault.copy",
        )}
      </button>
    </p>
  );
}
