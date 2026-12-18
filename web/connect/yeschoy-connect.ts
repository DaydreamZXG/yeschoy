/**
 * YesChoy station connect — browser-side issue + deep-link navigation.
 * Bundled to `web/site/connect.js` for https://yeschoy.app/connect.js
 */

export const CONNECT_CODES_ISSUE_PATH = "/api/desktop/v2/connect-codes";

/** Documented station-hosted connect UI path (see docs/station-connect-page.md). */
export { STATION_CONNECT_PAGE_PATH } from "./stationConnectPage";

/** Public download page (not ergou update CDN). */
export const DEFAULT_DOWNLOAD_URL = "https://yeschoy.app/download";

export const GITHUB_RELEASES_URL =
  "https://github.com/DaydreamZXG/yeschoy/releases";

export type YeschoyConnectPhase =
  | "idle"
  | "issuing"
  | "opening"
  | "handed_off"
  | "missing_app";

export interface YeschoyConnectPhaseDetail {
  downloadUrl?: string;
}

export class YeschoyConnectError extends Error {
  readonly reasonCode: string;
  readonly httpStatus?: number;

  constructor(reasonCode: string, httpStatus?: number) {
    super(reasonCode);
    this.name = "YeschoyConnectError";
    this.reasonCode = reasonCode;
    this.httpStatus = httpStatus;
  }
}

/** Map station issue API codes to stable UI reason codes (see station-connect OpenAPI). */
export function normalizeConnectIssueReasonCode(
  code: string | undefined,
  httpStatus?: number,
): string {
  const raw = (code ?? "").trim();
  const upper = raw.toUpperCase();
  if (upper === "SESSION_REQUIRED" || upper === "AUTH_UNAUTHORIZED") {
    return "session_required";
  }
  if (httpStatus === 401) {
    return "session_required";
  }
  return raw || "issue_failed";
}

export interface YeschoyConnectOptions {
  /** Canonical HTTPS origin; defaults to current page origin. */
  origin?: string;
  /** Same-origin issue path. */
  issuePath?: string;
  /** Where to send users when the desktop app is likely not installed. */
  downloadUrl?: string;
  /** Ms to wait before download fallback after launching the deep link. */
  missingAppTimeoutMs?: number;
  fetchImpl?: typeof fetch;
}

export interface YeschoyConnectApi {
  readonly issuePath: string;
  readonly downloadUrl: string;
  open(options?: YeschoyConnectOptions): Promise<void>;
  bindAuto(root?: ParentNode): void;
}

export function pageHttpsOrigin(location: Pick<Location, "protocol" | "origin">): string | null {
  if (location.protocol !== "https:") {
    return null;
  }
  return location.origin;
}

function normalizeOrigin(origin: string): string {
  return origin.trim().replace(/\/+$/, "").toLowerCase();
}

export function safeDownloadUrl(
  raw: string | undefined,
  fallback = DEFAULT_DOWNLOAD_URL,
): string {
  const trimmed = (raw ?? "").trim();
  if (!trimmed || /[\u0000-\u001f\u007f]/.test(trimmed)) {
    return fallback;
  }
  if (trimmed.startsWith("/") && !trimmed.startsWith("//") && !trimmed.startsWith("/\\")) {
    return trimmed;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "https:" && !parsed.username && !parsed.password) {
      return parsed.toString();
    }
  } catch {
    return fallback;
  }
  return fallback;
}

export function buildConnectDeepLink(origin: string, code: string): string {
  const params = new URLSearchParams();
  params.set("origin", origin);
  params.set("code", code);
  return `yeschoy://connect?${params.toString()}`;
}

export interface IssueConnectCodeResult {
  code: string;
  origin: string;
}

export async function issueConnectCode(
  fetchImpl: typeof fetch,
  origin: string,
  issuePath: string,
): Promise<IssueConnectCodeResult> {
  const response = await fetchImpl(issuePath, {
    method: "POST",
    credentials: "include",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ origin }),
  });

  let body: unknown;
  try {
    body = await response.json();
  } catch {
    throw new YeschoyConnectError("issue_invalid_response", response.status);
  }

  if (!body || typeof body !== "object" || !("success" in body)) {
    throw new YeschoyConnectError("issue_invalid_response", response.status);
  }

  const envelope = body as { success: boolean; code?: string; data?: unknown };
  if (!envelope.success) {
    throw new YeschoyConnectError(
      normalizeConnectIssueReasonCode(envelope.code, response.status),
      response.status,
    );
  }

  const data = envelope.data;
  if (!data || typeof data !== "object") {
    throw new YeschoyConnectError("issue_invalid_response", response.status);
  }

  const record = data as { code?: unknown; origin?: unknown };
  if (
    typeof record.code !== "string" ||
    !record.code.trim() ||
    typeof record.origin !== "string"
  ) {
    throw new YeschoyConnectError("issue_invalid_response", response.status);
  }
  if (normalizeOrigin(record.origin) !== normalizeOrigin(origin)) {
    throw new YeschoyConnectError("connect_origin_mismatch", response.status);
  }

  return { code: record.code, origin: record.origin };
}

export interface NavigateDeepLinkOptions {
  missingAppTimeoutMs: number;
  onOpening?: () => void;
  onHandoff?: () => void;
  onFallbackDownload?: (downloadUrl: string) => void;
}

/**
 * Navigate to a custom-scheme deep link without auto-redirecting away on timeout.
 *
 * On Windows Chrome/Edge, the native external-protocol confirmation dialog often
 * keeps the page focused while the user reads and clicks "Open", so a timed
 * `location.assign` hijacks the tab mid-confirmation. Instead, surface a
 * non-navigating hint via `onFallbackDownload` and keep listening for `blur`
 * so a delayed confirmation still transitions to `handed_off`.
 */
export function navigateDeepLinkWithDownloadFallback(
  deepLink: string,
  downloadUrl: string,
  win: Pick<
    Window,
    "location" | "addEventListener" | "setTimeout" | "clearTimeout"
  > &
    Partial<Pick<Window, "removeEventListener">>,
  options: NavigateDeepLinkOptions,
): () => void {
  let handedOff = false;
  let cancelled = false;

  const safeFallbackUrl = safeDownloadUrl(downloadUrl);
  const timer = win.setTimeout(() => {
    if (handedOff || cancelled) return;
    options.onFallbackDownload?.(safeFallbackUrl);
  }, options.missingAppTimeoutMs);

  const onBlur = () => {
    if (handedOff || cancelled) return;
    handedOff = true;
    win.clearTimeout(timer);
    win.removeEventListener?.("blur", onBlur as EventListener);
    options.onHandoff?.();
  };

  win.addEventListener("blur", onBlur as EventListener);
  options.onOpening?.();
  win.location.href = deepLink;

  return () => {
    cancelled = true;
    win.clearTimeout(timer);
    win.removeEventListener?.("blur", onBlur as EventListener);
  };
}

export function createYeschoyConnect(
  defaults: {
    issuePath?: string;
    downloadUrl?: string;
    missingAppTimeoutMs?: number;
    getOrigin?: () => string | null;
    dispatchPhase?: (
      phase: YeschoyConnectPhase,
      detail?: YeschoyConnectPhaseDetail,
    ) => void;
  } = {},
): YeschoyConnectApi {
  const issuePath = defaults.issuePath ?? CONNECT_CODES_ISSUE_PATH;
  const downloadUrl = safeDownloadUrl(defaults.downloadUrl);
  const missingAppTimeoutMs = defaults.missingAppTimeoutMs ?? 2000;
  const getOrigin =
    defaults.getOrigin ??
    (() =>
      typeof window !== "undefined"
        ? pageHttpsOrigin(window.location)
        : null);
  const dispatchPhase = defaults.dispatchPhase ?? (() => {});
  let cancelPendingNavigation: (() => void) | null = null;

  async function open(options: YeschoyConnectOptions = {}): Promise<void> {
    const fetchImpl = options.fetchImpl ?? fetch;
    const origin = options.origin ?? getOrigin();
    if (!origin) {
      throw new YeschoyConnectError("connect_origin_not_https");
    }

    const path = options.issuePath ?? issuePath;
    const fallbackUrl = safeDownloadUrl(options.downloadUrl, downloadUrl);
    const timeoutMs = options.missingAppTimeoutMs ?? missingAppTimeoutMs;

    cancelPendingNavigation?.();
    cancelPendingNavigation = null;

    dispatchPhase("issuing");
    const issued = await issueConnectCode(fetchImpl, origin, path);
    const deepLink = buildConnectDeepLink(issued.origin, issued.code);

    if (typeof window === "undefined") {
      throw new YeschoyConnectError("browser_only");
    }

    cancelPendingNavigation = navigateDeepLinkWithDownloadFallback(
      deepLink,
      fallbackUrl,
      window,
      {
        missingAppTimeoutMs: timeoutMs,
        onOpening: () => dispatchPhase("opening"),
        onHandoff: () => {
          cancelPendingNavigation = null;
          dispatchPhase("handed_off");
        },
        onFallbackDownload: (safeUrl) =>
          dispatchPhase("missing_app", { downloadUrl: safeUrl }),
      },
    );
  }

  function bindAuto(root: ParentNode = document): void {
    const nodes = root.querySelectorAll<HTMLElement>("[data-yeschoy-connect]");
    nodes.forEach((el) => {
      if (el.dataset.yeschoyConnectBound === "1") return;
      el.dataset.yeschoyConnectBound = "1";
      el.addEventListener("click", (event) => {
        event.preventDefault();
        void open().catch((err) => {
          el.dispatchEvent(
            new CustomEvent("yeschoy-connect-error", {
              detail: err,
              bubbles: true,
            }),
          );
        });
      });
    });
  }

  return {
    issuePath,
    downloadUrl,
    open,
    bindAuto,
  };
}
