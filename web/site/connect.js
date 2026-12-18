(function() {
  "use strict";
  const CONNECT_CODES_ISSUE_PATH = "/api/desktop/v2/connect-codes";
  const DEFAULT_DOWNLOAD_URL = "https://yeschoy.app/download";
  class YeschoyConnectError extends Error {
    constructor(reasonCode, httpStatus) {
      super(reasonCode);
      this.name = "YeschoyConnectError";
      this.reasonCode = reasonCode;
      this.httpStatus = httpStatus;
    }
  }
  function normalizeConnectIssueReasonCode(code, httpStatus) {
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
  function pageHttpsOrigin(location) {
    if (location.protocol !== "https:") {
      return null;
    }
    return location.origin;
  }
  function normalizeOrigin(origin) {
    return origin.trim().replace(/\/+$/, "").toLowerCase();
  }
  function safeDownloadUrl(raw, fallback = DEFAULT_DOWNLOAD_URL) {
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
  function buildConnectDeepLink(origin, code) {
    const params = new URLSearchParams();
    params.set("origin", origin);
    params.set("code", code);
    return `yeschoy://connect?${params.toString()}`;
  }
  async function issueConnectCode(fetchImpl, origin, issuePath) {
    const response = await fetchImpl(issuePath, {
      method: "POST",
      credentials: "include",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ origin })
    });
    let body;
    try {
      body = await response.json();
    } catch {
      throw new YeschoyConnectError("issue_invalid_response", response.status);
    }
    if (!body || typeof body !== "object" || !("success" in body)) {
      throw new YeschoyConnectError("issue_invalid_response", response.status);
    }
    const envelope = body;
    if (!envelope.success) {
      throw new YeschoyConnectError(
        normalizeConnectIssueReasonCode(envelope.code, response.status),
        response.status
      );
    }
    const data = envelope.data;
    if (!data || typeof data !== "object") {
      throw new YeschoyConnectError("issue_invalid_response", response.status);
    }
    const record = data;
    if (typeof record.code !== "string" || !record.code.trim() || typeof record.origin !== "string") {
      throw new YeschoyConnectError("issue_invalid_response", response.status);
    }
    if (normalizeOrigin(record.origin) !== normalizeOrigin(origin)) {
      throw new YeschoyConnectError("connect_origin_mismatch", response.status);
    }
    return { code: record.code, origin: record.origin };
  }
  function navigateDeepLinkWithDownloadFallback(deepLink, downloadUrl, win, options) {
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
      win.removeEventListener?.("blur", onBlur);
      options.onHandoff?.();
    };
    win.addEventListener("blur", onBlur);
    options.onOpening?.();
    win.location.href = deepLink;
    return () => {
      cancelled = true;
      win.clearTimeout(timer);
      win.removeEventListener?.("blur", onBlur);
    };
  }
  function createYeschoyConnect(defaults = {}) {
    const issuePath = defaults.issuePath ?? CONNECT_CODES_ISSUE_PATH;
    const downloadUrl = safeDownloadUrl(defaults.downloadUrl);
    const missingAppTimeoutMs = defaults.missingAppTimeoutMs ?? 2e3;
    const getOrigin = defaults.getOrigin ?? (() => typeof window !== "undefined" ? pageHttpsOrigin(window.location) : null);
    const dispatchPhase = defaults.dispatchPhase ?? (() => {
    });
    let cancelPendingNavigation = null;
    async function open(options = {}) {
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
          onFallbackDownload: (safeUrl) => dispatchPhase("missing_app", { downloadUrl: safeUrl })
        }
      );
    }
    function bindAuto(root = document) {
      const nodes = root.querySelectorAll("[data-yeschoy-connect]");
      nodes.forEach((el) => {
        if (el.dataset.yeschoyConnectBound === "1") return;
        el.dataset.yeschoyConnectBound = "1";
        el.addEventListener("click", (event) => {
          event.preventDefault();
          void open().catch((err) => {
            el.dispatchEvent(
              new CustomEvent("yeschoy-connect-error", {
                detail: err,
                bubbles: true
              })
            );
          });
        });
      });
    }
    return {
      issuePath,
      downloadUrl,
      open,
      bindAuto
    };
  }
  const scriptEl = document.currentScript;
  const downloadOverride = scriptEl instanceof HTMLScriptElement ? scriptEl.dataset.downloadUrl?.trim() : void 0;
  const api = createYeschoyConnect({
    downloadUrl: downloadOverride || void 0,
    dispatchPhase: (phase, detail) => {
      if (phase === "handed_off" || phase === "missing_app") {
        const button = document.querySelector("[data-yeschoy-connect]");
        if (button) {
          button.hidden = false;
          button.removeAttribute("aria-hidden");
        }
      }
      document.dispatchEvent(
        new CustomEvent("yeschoy-connect-phase", {
          detail: { phase, ...detail }
        })
      );
    }
  });
  window.YeschoyConnect = api;
  function shouldAutoLaunchFromDesktop() {
    const params = new URLSearchParams(window.location.search);
    return params.get("auto") === "1";
  }
  function init() {
    api.bindAuto();
    if (!shouldAutoLaunchFromDesktop()) return;
    const button = document.querySelector("[data-yeschoy-connect]");
    if (button) {
      button.hidden = true;
      button.setAttribute("aria-hidden", "true");
    }
    document.dispatchEvent(new CustomEvent("yeschoy-connect-auto-start"));
    void api.open().catch((err) => {
      if (button) {
        button.hidden = false;
        button.removeAttribute("aria-hidden");
      }
      button?.dispatchEvent(
        new CustomEvent("yeschoy-connect-error", {
          detail: err,
          bubbles: true
        })
      );
    });
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
