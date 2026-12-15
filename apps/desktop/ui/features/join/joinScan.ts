import { useCallback, useRef, useState } from "react";
import {
  scanActivationTargets,
  type ActivationTarget,
  type ActivationToolId,
} from "../../domain/configuration/activation";
import type { ToolConnection } from "../../domain/configuration/connections";
import type { AccountLineId } from "../../domain/account/lineId";
import {
  WORKBENCH_APPS,
  isRetiredApp,
} from "../../domain/workbench/appCatalog";
import { usesTerminal } from "./joinOutcome";
import type { ProviderPreset } from "../../domain/station/providers";
import {
  isConnected,
  onOtherStation,
} from "../../domain/configuration/connectionState";

export type ScanStatus = "loading" | "ready" | "failed";

/** 这个应用要修：上次没做完（`unfinished`），或者设置被别的工具改过（`changed`）。 */
export const brokenOf = (state: ToolConnection["state"] | undefined) =>
  state === "recovery_pending"
    ? "unfinished"
    : state === "changed"
      ? "changed"
      : null;

interface Input {
  connections: ToolConnection[];
  lineId: AccountLineId;
  /** 现在连的是一家内置的云厂商时，是哪一家。 */
  preset: ProviderPreset | null;
}

/**
 * 电脑上有哪些应用、现在选中的是哪一个、它装了几份、它在站点上接得怎么样。
 * 只读：扫描不写任何设置。
 */
export function useJoinScan({ connections, lineId, preset }: Input) {
  const only = preset?.onlyTools ?? [];
  const [app, setApp] = useState<ActivationToolId>(WORKBENCH_APPS[0].id);
  const [install, setInstall] = useState("");
  const [status, setStatus] = useState<ScanStatus>("loading");
  const [targets, setTargets] = useState<ActivationTarget[]>([]);

  const touched = useRef(false);
  // 找应用是异步的：找完那一下要看的是当时最新的接入情况。
  const joined = useRef({ connections, only });
  joined.current = { connections, only };
  // 同一个应用可能两种都有（Codex 的桌面版和命令行版）：看挑中的是哪一份。
  const seen = useRef<ActivationTarget[]>([]);
  const inTerminal = (toolId: ActivationToolId, installationId: string) =>
    usesTerminal(toolId) ||
    !!seen.current
      .find((entry) => entry.toolId === toolId)
      ?.installations.find((item) => item.installationId === installationId)
      ?.terminal;
  /** `quiet`：用户没点、是我们自己顺手再看一遍，不闪「正在找」，没看成也不报。 */
  const look = useCallback(async (quiet = false) => {
    if (!quiet) setStatus("loading");
    try {
      const found = (await scanActivationTargets()).targets;
      seen.current = found;
      setTargets(found);
      setStatus("ready");
      // 用户还没自己选过应用时，先选中电脑上已经装了的第一个；
      // 装了的里面有还没接的，就先选没接的：点「接入新应用」不该落在接好的上面。
      const installed = WORKBENCH_APPS.filter((item) =>
        found.some(
          (entry) =>
            entry.toolId === item.id &&
            // 装了好几份的也是装了，只是待会儿要挑一份。
            (entry.status === "available" ||
              entry.status === "selection_required"),
        ),
      );
      // 这一家不认的应用不先选：选中了也接不了，还得用户自己换一个。
      const { connections: now, only } = joined.current;
      const allowed = installed.filter(
        (item) => only.length === 0 || only.includes(item.id),
      );
      const first =
        allowed.find((item) => {
          const was = now.find((entry) => entry.toolId === item.id);
          return !was || was.state === "not_connected";
        }) ??
        allowed[0] ??
        installed[0];
      if (!touched.current && first) setApp(first.id);
      return found;
    } catch {
      if (!quiet) setStatus("failed");
      return null;
    }
  }, []);

  /** 开始接了、或者用户点过应用，就算他选定了：中途重新看电脑时不能把它换掉。 */
  const claim = () => {
    touched.current = true;
  };
  const choose = (id: ActivationToolId) => {
    claim();
    setApp(id);
    setInstall("");
  };
  /** 每次打开：回到初始的选择，重新看一遍电脑上有什么由调用方接着做。 */
  const restart = (initialApp?: ActivationToolId) => {
    touched.current = !!initialApp;
    setApp(initialApp ?? WORKBENCH_APPS[0].id);
    setInstall("");
  };

  const saved = connections.find((item) => item.toolId === app);
  const target = targets.find((item) => item.toolId === app);
  const options = target?.installations.filter((item) => item.supported) ?? [];
  const installationId =
    options.find((item) => item.installationId === install)?.installationId ??
    options.find((item) => item.recommended)?.installationId ??
    options[0]?.installationId ??
    "";
  const missing =
    status === "ready" &&
    (!target ||
      target.status === "not_found" ||
      target.status === "missing_runtime");
  // 没装的应用：问一下后端能怎么装（官方有可核对的安装包才能由客户端装）。
  // 上次装到一半、还停在系统安装窗口那一步的，直接接着那一步。
  const absent =
    status === "ready" && (!target || target.status === "not_found");
  // 装了，但只装在编辑器里：一键接不了，给出要手填的地址。
  const byHand = status === "ready" && target?.status === "manual_only";

  // 退役的应用只能「放回去」，不能再接。
  const retired = isRetiredApp(app);
  const kept = !!saved && saved.state !== "not_connected";
  const broken = brokenOf(saved?.state);
  const elsewhere =
    !broken && isConnected(saved?.state) && onOtherStation(saved, lineId);
  // 这一家只认某几个应用，而现在选的不在里面：后端也会拦，这里先说清楚。
  const barred = !!preset && only.length > 0 && !only.includes(app);

  return {
    app,
    status,
    targets,
    look,
    claim,
    choose,
    restart,
    inTerminal,
    install,
    setInstall,
    saved,
    target,
    options,
    installationId,
    missing,
    absent,
    byHand,
    retired,
    kept,
    broken,
    elsewhere,
    barred,
  };
}

export type JoinScan = ReturnType<typeof useJoinScan>;
