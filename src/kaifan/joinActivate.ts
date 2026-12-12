import { useEffect, useRef, useState } from "react";
import type { ActivationToolId } from "../configuration/activation";
import type { ConnectionResponse } from "../configuration/connections";
import type { OpenResult } from "../configuration/launchApi";
import type { AccountLineId } from "../configuration/preview";
import { useActivationTask } from "../configuration/useActivationTask";
import type { InstallationProgress } from "../installation/api";
import {
  clearManualLocation,
  pickManualLocation,
  type ManualLocationOutcome,
} from "../installation/manualLocationApi";
import { installOutcome, joinOutcome, type JoinOutcome } from "./joinOutcome";
import type { JoinPricing } from "./joinPricing";
import type { JoinScan } from "./joinScan";
import type { RosterId } from "./roster";
import { sound } from "./sound";
import { undoFailed, undoKey, type UndoKey } from "./undo";
import { useInstall } from "./useInstall";

export interface Joined {
  toolId: ActivationToolId;
  who: RosterId;
  modelId: string;
  /** 应用有没有替用户打开。没打开时照实说，不说成「已经在用了」。 */
  opened: boolean;
  /** 打开的是终端窗口，不是应用窗口。 */
  terminal: boolean;
  /** 没能替用户打开时，后端说得出的具体原因。 */
  why?: string;
  /** 名单里这次没接上的型号（站点没让用）。有就要告诉用户，不能当作全成了。 */
  skipped: string[];
}

interface Input {
  open: boolean;
  lineId: AccountLineId;
  scan: JoinScan;
  pricing: JoinPricing;
  appName: string;
  onJoined: (result: Joined) => void;
  onReconnect: () => void;
  onUndo: (toolId: ActivationToolId) => Promise<ConnectionResponse>;
  onOpen?: (toolId: ActivationToolId) => Promise<OpenResult>;
  onSettled: () => void;
}

/**
 * 点下去之后的事：安装、接入、出了岔子怎么办、改回原样。
 * 唯一会让设置落盘的一块，所以每个动作都先看「正在办别的事」再动手。
 */
export function useJoinActivate({
  open,
  lineId,
  scan,
  pricing,
  appName,
  onJoined,
  onReconnect,
  onUndo,
  onOpen,
  onSettled,
}: Input) {
  const {
    app,
    install,
    installationId,
    absent,
    saved,
    claim,
    look,
    inTerminal,
  } = scan;
  const { who, modelId, billingGroup, gone, nextGroup, bindings } = pricing;
  const [reopening, setReopening] = useState(false);
  const [reopenFailed, setReopenFailed] = useState(false);
  const [outcome, setOutcome] = useState<JoinOutcome | null>(null);

  const settled = useRef(onSettled);
  settled.current = onSettled;
  const task = useActivationTask(() => settled.current());
  const applying = task.phase === "applying";
  const fetcher = useInstall();
  /** 正在装一个还没装的应用（装完会接着接入）。 */
  const [installing, setInstalling] = useState(false);
  /** 选中的这个没装的应用，客户端能怎么装（`null` 是还没问到）。 */
  const [mode, setMode] = useState<InstallationProgress["mode"] | null>(null);
  /** 安装包已经交给系统的安装窗口，在等用户在那边点完。 */
  const [waiting, setWaiting] = useState<InstallationProgress | null>(null);
  /** 用户自己指了应用在哪：正在等他选，以及没成时该说的那一句。 */
  const [spotting, setSpotting] = useState(false);
  const [spot, setSpot] = useState<ManualLocationOutcome | null>(null);
  /** 正在把选中的应用改回原样，以及改完之后该说的那一句。 */
  const [undoing, setUndoing] = useState(false);
  const [undone, setUndone] = useState<UndoKey | null>(null);
  const working = applying || installing;

  const peek = fetcher.peek;
  useEffect(() => {
    setMode(null);
    setSpot(null);
    if (!open || !absent) return;
    let live = true;
    void peek(app).then((now) => {
      if (!live || !now) return;
      setMode(now.mode);
      if (now.phase === "awaiting_system_confirmation") setWaiting(now);
    });
    return () => {
      live = false;
    };
  }, [open, absent, app, peek]);
  const selfInstall = mode === "automatic" || mode === "system_assisted";

  // 存过的方案站点不提供了：发出去只会被拒。先问要不要换，不自己换。
  const askPlan = (group: string) => {
    if (!gone || group !== billingGroup || !nextGroup) return false;
    setOutcome({ kind: "planGone", mood: "idle", action: "regroup" });
    return true;
  };

  const run = async (
    extra?: { restartRunningApp?: boolean; displaceClaudeLogin?: boolean },
    group = billingGroup,
    /** 刚装好的应用：用安装报回来的位置，并带上那次安装的凭证。 */
    fresh?: { installationId: string; installationJobId: string },
    /** 应用挪了地方：重新找到的那一处。 */
    moved?: string,
  ) => {
    const at = fresh?.installationId ?? moved ?? installationId;
    if (working || undoing || !modelId || !at) return;
    if (askPlan(group)) return;
    // 开始接了就算用户选定了这个应用：中途重新看电脑时不能把它换掉。
    claim();
    setOutcome(null);
    setUndone(null);
    sound.pop(620);
    const result = await task.run(
      {
        lineId,
        toolId: app,
        modelId,
        installationId: at,
        billingGroup: group,
        models: bindings(group),
        ...(fresh ? { installationJobId: fresh.installationJobId } : {}),
        ...(inTerminal(app, at) ? { opensInTerminal: true } : {}),
        ...extra,
      },
      {
        key: `${app}:${modelId}`,
        account: "",
        app: appName,
        model: modelId,
        group,
        line: lineId,
      },
    );
    if (!result) return;
    // 应用不在刚才那个位置了（升级过、挪过）：自己重新找一遍，找到了就接着接，
    // 不让用户回去重选。只找一次，找到的还是老地方就照实说没装。电脑上有好几份、
    // 这一份又是用户自己点名的：不替他换成另一份，照实说，让他回去重选。
    if (result.status === "tool_not_found" && !fresh && !moved) {
      const spots = (await look())
        ?.find((entry) => entry.toolId === app)
        ?.installations.filter((item) => item.supported);
      const spot = spots?.find((item) => item.recommended) ?? spots?.[0];
      if (spot && spot.installationId !== at && install !== at)
        return run(extra, group, undefined, spot.installationId);
    }
    // 应用已经装好，只是那次安装的凭证没用上（比如中途换了账户）：照常再接一次就行。
    const next: JoinOutcome =
      fresh && result.reasonCode === "installation_confirmation_required"
        ? { kind: "retry", mood: "panic", action: "retry" }
        : joinOutcome(result);
    if (next.kind === "done" || next.kind === "written") {
      onJoined({
        toolId: app,
        who,
        modelId,
        opened: next.kind === "done",
        terminal: inTerminal(app, at),
        why: next.why,
        skipped: [
          ...new Set((result.skipped ?? []).map((item) => item.modelId)),
        ],
      });
      return;
    }
    if (next.kind === "planBlocked") pricing.refuse(group);
    if (next.mood === "panic") sound.sad();
    setOutcome(next);
  };
  // 安装停下来了：没成的照实说；交给系统安装窗口的等用户点完；装好的接着接入。
  const afterInstall = async (
    result: InstallationProgress | null,
    group: string,
  ) => {
    const next = installOutcome(result);
    if (next === "waiting") return setWaiting(result);
    setWaiting(null);
    // 不管成没成，电脑上有什么可能变了：重新看一遍。
    await look();
    if (next === "stopped") return;
    if (next) {
      if (next.mood === "panic") sound.sad();
      return setOutcome(next);
    }
    if (result)
      await run(undefined, group, {
        installationId: result.installationId,
        installationJobId: result.jobId,
      });
  };
  // 没装的应用：下载官方安装包、核对、装好，然后接着接入，中间不用用户再点。
  const fetchAndJoin = async (group = billingGroup) => {
    if (working || undoing || !modelId) return;
    if (askPlan(group)) return;
    claim();
    setOutcome(null);
    setInstalling(true);
    sound.pop(620);
    try {
      await afterInstall(
        await fetcher.run(app, {
          lineId,
          modelId,
          billingGroup: group,
          models: bindings(group),
        }),
        group,
      );
    } finally {
      setInstalling(false);
    }
  };
  // 用户在系统的安装窗口里点完了：核对装好没有，装好了接着接入。
  const confirmInstall = async () => {
    if (working || !waiting || !modelId) return;
    setInstalling(true);
    sound.pop(620);
    try {
      await afterInstall(
        await fetcher.confirm(waiting, {
          lineId,
          modelId,
          billingGroup,
          models: bindings(billingGroup),
        }),
        billingGroup,
      );
    } finally {
      setInstalling(false);
    }
  };
  // 不等系统那边了：回到选的那一步。已经在系统里开始的安装不归我们取消。
  const giveUp = async () => {
    if (!waiting) return;
    const was = waiting;
    setWaiting(null);
    await fetcher.drop(was);
    void look(true);
  };
  // 自动找不到（免安装版、换过目录）：让用户在系统的选择框里指一下。路径不经过
  // 界面，后端按自动检测同一套规则验过才记住。
  const pointOut = async () => {
    if (spotting) return;
    setSpotting(true);
    setSpot(null);
    const result = await pickManualLocation(app);
    setSpotting(false);
    if (result === "saved") return void look();
    if (result !== "cancelled") setSpot(result);
  };
  // 指错了、或者后来装了新的一份：不再用指定的位置，改回自己找。
  const forget = async () => {
    if (spotting) return;
    setSpotting(true);
    setSpot(null);
    const result = await clearManualLocation(app);
    setSpotting(false);
    if (result === "cleared") return void look();
    setSpot(result);
  };
  // 退役的应用不能再接，接过的照样能打开。
  const reopen = async () => {
    if (!onOpen || reopening) return;
    setReopening(true);
    setReopenFailed(false);
    const result = await onOpen(app).catch(() => null);
    setReopening(false);
    setReopenFailed(result?.status !== "opened");
  };
  // 不接了，改回接入之前的样子。上次没做完的那一半也由这一步收掉。
  const undo = async () => {
    if (working || undoing || !saved) return;
    setOutcome(null);
    setUndone(null);
    setUndoing(true);
    let key: UndoKey;
    try {
      key = undoKey(await onUndo(app), saved.restoreMode, app);
    } catch {
      key = "restoreError";
    }
    if (undoFailed(key)) sound.sad();
    else sound.ok();
    setUndoing(false);
    setUndone(key);
  };
  const begin = (group = billingGroup) =>
    absent && selfInstall ? fetchAndJoin(group) : run(undefined, group);

  // 用户点头换方案：记下来（之后重启、再试都沿用它），马上用新方案去接。
  const regroup = () => {
    if (!nextGroup) return;
    pricing.approve(nextGroup);
    void begin(nextGroup);
  };

  const proceed = () => {
    if (!outcome) return;
    switch (outcome.action) {
      case "restart":
        return void run({ restartRunningApp: true });
      case "displace":
        return void run({ displaceClaudeLogin: true });
      case "retry":
        return void run();
      case "regroup":
        return regroup();
      case "install":
        return void fetchAndJoin();
      case "look":
        task.reset();
        return setOutcome(null);
      case "reconnect":
        return onReconnect();
      default:
        task.reset();
        setOutcome(null);
    }
  };

  // 断网没下成的：网一通就自己再下，不用回来再点一次。
  const again = useRef(proceed);
  again.current = proceed;
  const offline = open && outcome?.kind === "installOffline";
  useEffect(() => {
    if (!offline) return;
    const go = () => again.current();
    window.addEventListener("online", go);
    return () => window.removeEventListener("online", go);
  }, [offline]);

  /** 每次打开：回到「选」这一步，上一次的结果和提示都不留。 */
  const reset = task.reset;
  const restart = () => {
    setOutcome(null);
    setUndone(null);
    setWaiting(null);
    setSpot(null);
    reset();
  };

  return {
    outcome,
    setOutcome,
    undone,
    setUndone,
    undoing,
    waiting,
    installing,
    applying,
    working,
    mode,
    selfInstall,
    spotting,
    spot,
    reopening,
    reopenFailed,
    task,
    fetcher,
    run,
    fetchAndJoin,
    confirmInstall,
    giveUp,
    pointOut,
    forget,
    reopen,
    undo,
    regroup,
    proceed,
    restart,
  };
}

export type JoinActivate = ReturnType<typeof useJoinActivate>;
