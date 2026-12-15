import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { listen } from "@tauri-apps/api/event";
import {
  LOCALIZATION_EVENT,
  decodeLocalization,
  localizationAction,
  localizationBusy,
  type LocalizationProjection,
  type LocalizationToolId,
  type ToolLocalizationStatus,
} from "./api";

const DISMISS_STORAGE_KEY = "kaifan.l10nPromptDismissed";

export interface LocalizationController {
  projection: LocalizationProjection | null;
  busy: boolean;
  checking: boolean;
  errorCode: string | null;
  activeTool: "" | LocalizationToolId;
  /** Installed & supported tools that are not yet localized (or need reapply after app update). */
  unlocalizedTools: ToolLocalizationStatus[];
  promptDismissed: boolean;
  dismissPrompt: () => void;
  toolStatus: (toolId: LocalizationToolId) => ToolLocalizationStatus | null;
  inspect: () => Promise<void>;
  checkUpdates: () => Promise<void>;
  apply: (toolId: LocalizationToolId) => Promise<void>;
  applyAll: (toolIds: LocalizationToolId[]) => Promise<void>;
  restore: (toolId: LocalizationToolId) => Promise<void>;
  cancel: () => Promise<void>;
}

const LocalizationContext = createContext<LocalizationController | null>(null);

function readDismissSignature(): string {
  try {
    return window.localStorage.getItem(DISMISS_STORAGE_KEY) ?? "";
  } catch {
    return "";
  }
}

function writeDismissSignature(signature: string) {
  try {
    window.localStorage.setItem(DISMISS_STORAGE_KEY, signature);
  } catch {
    // Ignore storage errors (private mode / restricted env).
  }
}

function promptSignature(tools: ToolLocalizationStatus[]): string {
  return tools
    .map((item) => `${item.toolId}@${item.appVersion || "0"}:${item.state}`)
    .sort()
    .join("|");
}

export function LocalizationProvider({
  enabled,
  children,
}: {
  enabled: boolean;
  children: ReactNode;
}) {
  const [projection, setProjection] = useState<LocalizationProjection | null>(
    null,
  );
  const [checking, setChecking] = useState(false);
  const [errorCode, setErrorCode] = useState<string | null>(null);
  const [dismissedSig, setDismissedSig] = useState<string>(() =>
    readDismissSignature(),
  );
  const queueRef = useRef<LocalizationToolId[]>([]);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const inspect = useCallback(async () => {
    try {
      const next = await localizationAction("inspect");
      if (!mountedRef.current) return;
      setProjection(next);
      if (next.phase === "failed" && next.reasonCode !== "none") {
        setErrorCode(next.reasonCode);
      }
    } catch {
      // Startup inspection is best-effort and non-blocking.
    }
  }, []);

  // Read-only startup inspection once home screen is ready.
  useEffect(() => {
    if (!enabled) return;
    void inspect();
  }, [enabled, inspect]);

  // Listen to native localization progress events (`yeschoy://l10n-progress`).
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void listen<unknown>(LOCALIZATION_EVENT, (event) => {
      const decoded = decodeLocalization(event.payload);
      if (!decoded || !mountedRef.current) return;
      setProjection(decoded);
      if (decoded.phase === "failed" && decoded.reasonCode !== "none") {
        setErrorCode(decoded.reasonCode);
        queueRef.current = [];
      } else if (decoded.phase === "cancelled") {
        queueRef.current = [];
      } else if (decoded.phase === "done") {
        setErrorCode(null);
        const nextTool = queueRef.current.shift();
        if (nextTool) {
          void localizationAction("apply", nextTool).then(
            (res) => {
              if (mountedRef.current) setProjection(res);
            },
            (err) => {
              queueRef.current = [];
              if (mountedRef.current) {
                setErrorCode(
                  err instanceof Error ? err.message : "localization_failed",
                );
              }
            },
          );
        }
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Non-Tauri browser preview (mockIpc) has no native event bus.
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const busy = localizationBusy(projection);

  // Polling fallback while an operation is active (covers browser mock & missed events).
  useEffect(() => {
    if (!busy) return;
    const timer = window.setInterval(() => {
      void inspect();
    }, 600);
    return () => window.clearInterval(timer);
  }, [busy, inspect]);

  const checkUpdates = useCallback(async () => {
    setChecking(true);
    setErrorCode(null);
    try {
      const next = await localizationAction("check_updates");
      if (!mountedRef.current) return;
      setProjection(next);
      if (next.phase === "failed" && next.reasonCode !== "none") {
        setErrorCode(next.reasonCode);
      }
    } catch (err) {
      if (mountedRef.current) {
        setErrorCode(
          err instanceof Error ? err.message : "network_unavailable",
        );
      }
    } finally {
      if (mountedRef.current) setChecking(false);
    }
  }, []);

  const apply = useCallback(async (toolId: LocalizationToolId) => {
    queueRef.current = [];
    setErrorCode(null);
    try {
      const next = await localizationAction("apply", toolId);
      if (!mountedRef.current) return;
      setProjection(next);
      if (next.phase === "failed" && next.reasonCode !== "none") {
        setErrorCode(next.reasonCode);
      }
    } catch (err) {
      if (mountedRef.current) {
        setErrorCode(
          err instanceof Error ? err.message : "localization_failed",
        );
      }
    }
  }, []);

  const applyAll = useCallback(async (toolIds: LocalizationToolId[]) => {
    if (toolIds.length === 0) return;
    const [first, ...rest] = toolIds;
    queueRef.current = [...rest];
    setErrorCode(null);
    try {
      const next = await localizationAction("apply", first!);
      if (!mountedRef.current) return;
      setProjection(next);
      if (next.phase === "failed" && next.reasonCode !== "none") {
        setErrorCode(next.reasonCode);
        queueRef.current = [];
      } else if (next.phase === "done" && rest.length > 0) {
        // Synchronous mock mode: drain queued tools directly.
        const remaining = queueRef.current.splice(0);
        for (const id of remaining) {
          const res = await localizationAction("apply", id);
          if (!mountedRef.current) return;
          setProjection(res);
          if (res.phase === "failed") {
            setErrorCode(res.reasonCode);
            break;
          }
        }
      }
    } catch (err) {
      queueRef.current = [];
      if (mountedRef.current) {
        setErrorCode(
          err instanceof Error ? err.message : "localization_failed",
        );
      }
    }
  }, []);

  const restore = useCallback(async (toolId: LocalizationToolId) => {
    queueRef.current = [];
    setErrorCode(null);
    try {
      const next = await localizationAction("restore", toolId);
      if (!mountedRef.current) return;
      setProjection(next);
      if (next.phase === "failed" && next.reasonCode !== "none") {
        setErrorCode(next.reasonCode);
      }
    } catch (err) {
      if (mountedRef.current) {
        setErrorCode(err instanceof Error ? err.message : "restore_failed");
      }
    }
  }, []);

  const cancel = useCallback(async () => {
    queueRef.current = [];
    try {
      const next = await localizationAction("cancel");
      if (mountedRef.current) setProjection(next);
    } catch {
      // Ignore cancel race if operation already finished.
    }
  }, []);

  const unlocalizedTools = useMemo(
    () =>
      (projection?.tools ?? []).filter(
        (item) =>
          item.installed &&
          item.supported &&
          (item.state === "not_localized" || item.state === "needs_reapply"),
      ),
    [projection],
  );

  const currentSig = useMemo(
    () => promptSignature(unlocalizedTools),
    [unlocalizedTools],
  );

  const dismissPrompt = useCallback(() => {
    if (!currentSig) return;
    setDismissedSig(currentSig);
    writeDismissSignature(currentSig);
  }, [currentSig]);

  const toolStatus = useCallback(
    (toolId: LocalizationToolId) =>
      projection?.tools.find((item) => item.toolId === toolId) ?? null,
    [projection],
  );

  const value = useMemo<LocalizationController>(
    () => ({
      projection,
      busy,
      checking,
      errorCode,
      activeTool: projection?.activeToolId ?? "",
      unlocalizedTools,
      promptDismissed: currentSig.length > 0 && dismissedSig === currentSig,
      dismissPrompt,
      toolStatus,
      inspect,
      checkUpdates,
      apply,
      applyAll,
      restore,
      cancel,
    }),
    [
      projection,
      busy,
      checking,
      errorCode,
      unlocalizedTools,
      currentSig,
      dismissedSig,
      dismissPrompt,
      toolStatus,
      inspect,
      checkUpdates,
      apply,
      applyAll,
      restore,
      cancel,
    ],
  );

  return (
    <LocalizationContext.Provider value={value}>
      {children}
    </LocalizationContext.Provider>
  );
}

const NOOP_CONTROLLER: LocalizationController = {
  projection: null,
  busy: false,
  checking: false,
  errorCode: null,
  activeTool: "",
  unlocalizedTools: [],
  promptDismissed: true,
  dismissPrompt: () => {},
  toolStatus: () => null,
  inspect: async () => {},
  checkUpdates: async () => {},
  apply: async () => {},
  applyAll: async () => {},
  restore: async () => {},
  cancel: async () => {},
};

export function useLocalization(): LocalizationController {
  return useContext(LocalizationContext) ?? NOOP_CONTROLLER;
}
