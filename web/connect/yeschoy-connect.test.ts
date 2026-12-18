import { describe, expect, it, vi } from "vitest";
import {
  buildConnectDeepLink,
  DEFAULT_DOWNLOAD_URL,
  issueConnectCode,
  navigateDeepLinkWithDownloadFallback,
  normalizeConnectIssueReasonCode,
  pageHttpsOrigin,
  safeDownloadUrl,
  YeschoyConnectError,
} from "./yeschoy-connect";

describe("pageHttpsOrigin", () => {
  it("accepts https origins", () => {
    expect(
      pageHttpsOrigin({ protocol: "https:", origin: "https://yeschoy.com" }),
    ).toBe("https://yeschoy.com");
  });

  it("rejects http", () => {
    expect(
      pageHttpsOrigin({ protocol: "http:", origin: "http://yeschoy.com" }),
    ).toBeNull();
  });
});

describe("buildConnectDeepLink", () => {
  it("encodes origin and code without tokens in query names", () => {
    const url = buildConnectDeepLink("https://example.com", "abc_def-123");
    expect(url).toBe(
      "yeschoy://connect?origin=https%3A%2F%2Fexample.com&code=abc_def-123",
    );
    expect(url).not.toMatch(/access_token|refresh_token|api_key/i);
  });
});

describe("normalizeConnectIssueReasonCode", () => {
  it("maps AUTH_UNAUTHORIZED and 401 to session_required", () => {
    expect(normalizeConnectIssueReasonCode("AUTH_UNAUTHORIZED", 401)).toBe(
      "session_required",
    );
    expect(normalizeConnectIssueReasonCode("session_required", 401)).toBe(
      "session_required",
    );
    expect(normalizeConnectIssueReasonCode(undefined, 401)).toBe(
      "session_required",
    );
  });

  it("preserves other documented issue failures", () => {
    expect(normalizeConnectIssueReasonCode("connect_origin_invalid", 400)).toBe(
      "connect_origin_invalid",
    );
    expect(normalizeConnectIssueReasonCode(undefined, 500)).toBe("issue_failed");
  });
});

describe("issueConnectCode", () => {
  it("posts same-origin JSON with credentials", async () => {
    const fetchImpl = vi.fn().mockResolvedValue({
      status: 200,
      json: async () => ({
        success: true,
        data: { code: "c1", origin: "https://station.test" },
      }),
    });

    const result = await issueConnectCode(
      fetchImpl,
      "https://station.test",
      "/api/desktop/v2/connect-codes",
    );

    expect(result).toEqual({ code: "c1", origin: "https://station.test" });
    expect(fetchImpl).toHaveBeenCalledWith("/api/desktop/v2/connect-codes", {
      method: "POST",
      credentials: "include",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ origin: "https://station.test" }),
    });
  });

  it("maps API errors to YeschoyConnectError", async () => {
    const fetchImpl = vi.fn().mockResolvedValue({
      status: 401,
      json: async () => ({ success: false, code: "session_required" }),
    });

    await expect(
      issueConnectCode(fetchImpl, "https://station.test", "/api/desktop/v2/connect-codes"),
    ).rejects.toMatchObject({
      reasonCode: "session_required",
      httpStatus: 401,
    });
  });

  it("normalizes live AUTH_UNAUTHORIZED to session_required", async () => {
    const fetchImpl = vi.fn().mockResolvedValue({
      status: 401,
      json: async () => ({
        success: false,
        code: "AUTH_UNAUTHORIZED",
        message: "Unauthorized, invalid access token",
      }),
    });

    await expect(
      issueConnectCode(fetchImpl, "https://yeschoy.com", "/api/desktop/v2/connect-codes"),
    ).rejects.toMatchObject({
      reasonCode: "session_required",
      httpStatus: 401,
    });
  });

  it("rejects mismatched origin returned by the issue endpoint", async () => {
    const fetchImpl = vi.fn().mockResolvedValue({
      status: 200,
      json: async () => ({
        success: true,
        data: { code: "c1", origin: "https://evil.test" },
      }),
    });

    await expect(
      issueConnectCode(fetchImpl, "https://station.test", "/api/desktop/v2/connect-codes"),
    ).rejects.toMatchObject({
      reasonCode: "connect_origin_mismatch",
      httpStatus: 200,
    });
  });
});

describe("safeDownloadUrl", () => {
  it("accepts https URLs and same-origin relative paths", () => {
    expect(safeDownloadUrl("https://yeschoy.app/download")).toBe(
      "https://yeschoy.app/download",
    );
    expect(safeDownloadUrl("/download/")).toBe("/download/");
  });

  it("rejects javascript:, http:, and protocol-relative URLs", () => {
    for (const unsafe of [
      "javascript:alert(1)",
      "data:text/html,<script>alert(1)</script>",
      "http://yeschoy.app/download",
      "//evil.example/download",
      "/\\evil.example/download",
      "https://user:pass@yeschoy.app/download",
    ]) {
      expect(safeDownloadUrl(unsafe)).toBe(DEFAULT_DOWNLOAD_URL);
    }
  });
});

// 只带用到的那几个成员的假窗口。
const asWindow = (fake: object) =>
  fake as unknown as Parameters<typeof navigateDeepLinkWithDownloadFallback>[2];

describe("navigateDeepLinkWithDownloadFallback", () => {
  it("opens deep link immediately", () => {
    const location = { href: "", assign: vi.fn() };
    const win = {
      location,
      addEventListener: vi.fn(),
      setTimeout: vi.fn(() => 1),
      clearTimeout: vi.fn(),
    };

    navigateDeepLinkWithDownloadFallback(
      "yeschoy://connect?origin=https%3A%2F%2Fa.com&code=x",
      "https://yeschoy.app/download",
      asWindow(win),
      { missingAppTimeoutMs: 2000 },
    );

    expect(location.href).toContain("yeschoy://connect");
  });

  it("notifies fallback without redirecting when blur has not fired yet, and still accepts a later blur", () => {
    const assign = vi.fn();
    const location = { href: "", assign };
    let blurHandler: (() => void) | undefined;
    let timeoutCb: (() => void) | undefined;
    const removeEventListener = vi.fn();
    const win = {
      location,
      addEventListener: vi.fn((_ev: string, handler: () => void) => {
        blurHandler = handler;
      }),
      removeEventListener,
      setTimeout: vi.fn((cb: () => void) => {
        timeoutCb = cb;
        return 1;
      }),
      clearTimeout: vi.fn(),
    };

    const onFallbackDownload = vi.fn();
    const onHandoff = vi.fn();
    navigateDeepLinkWithDownloadFallback(
      "yeschoy://connect?origin=https%3A%2F%2Fa.com&code=x",
      "https://yeschoy.app/download",
      asWindow(win),
      { missingAppTimeoutMs: 100, onFallbackDownload, onHandoff },
    );

    timeoutCb?.();
    expect(assign).not.toHaveBeenCalled();
    expect(onFallbackDownload).toHaveBeenCalledWith("https://yeschoy.app/download");
    expect(onFallbackDownload.mock.calls[0][0]).not.toContain("ergou");

    // Windows user clicks "Open" in browser dialog after the timeout elapsed
    blurHandler?.();
    expect(onHandoff).toHaveBeenCalledTimes(1);
    expect(removeEventListener).toHaveBeenCalledWith("blur", blurHandler);
  });

  it("cancels fallback on blur", () => {
    const assign = vi.fn();
    const location = { href: "", assign };
    let blurHandler: (() => void) | undefined;
    let timeoutCb: (() => void) | undefined;
    const win = {
      location,
      addEventListener: vi.fn((_ev: string, handler: () => void) => {
        blurHandler = handler;
      }),
      setTimeout: vi.fn((cb: () => void) => {
        timeoutCb = cb;
        return 1;
      }),
      clearTimeout: vi.fn(),
    };

    const onHandoff = vi.fn();
    const onFallbackDownload = vi.fn();
    navigateDeepLinkWithDownloadFallback(
      "yeschoy://connect?origin=https%3A%2F%2Fa.com&code=x",
      "https://yeschoy.app/download",
      asWindow(win),
      { missingAppTimeoutMs: 100, onHandoff, onFallbackDownload },
    );

    blurHandler?.();
    timeoutCb?.();
    expect(assign).not.toHaveBeenCalled();
    expect(onFallbackDownload).not.toHaveBeenCalled();
    expect(onHandoff).toHaveBeenCalledTimes(1);
  });

  it("replaces unsafe fallback URL with the default HTTPS download URL without redirecting", () => {
    const assign = vi.fn();
    const location = { href: "", assign };
    let timeoutCb: (() => void) | undefined;
    const win = {
      location,
      addEventListener: vi.fn(),
      setTimeout: vi.fn((cb: () => void) => {
        timeoutCb = cb;
        return 1;
      }),
      clearTimeout: vi.fn(),
    };

    const onFallbackDownload = vi.fn();
    navigateDeepLinkWithDownloadFallback(
      "yeschoy://connect?origin=https%3A%2F%2Fa.com&code=x",
      "javascript:alert(1)",
      asWindow(win),
      { missingAppTimeoutMs: 100, onFallbackDownload },
    );

    timeoutCb?.();
    expect(assign).not.toHaveBeenCalled();
    expect(onFallbackDownload).toHaveBeenCalledWith(DEFAULT_DOWNLOAD_URL);
  });

  it("cleanup cancels pending timer and blur listener", () => {
    const location = { href: "", assign: vi.fn() };
    let blurHandler: (() => void) | undefined;
    let timeoutCb: (() => void) | undefined;
    const removeEventListener = vi.fn();
    const clearTimeout = vi.fn();
    const win = {
      location,
      addEventListener: vi.fn((_ev: string, handler: () => void) => {
        blurHandler = handler;
      }),
      removeEventListener,
      setTimeout: vi.fn((cb: () => void) => {
        timeoutCb = cb;
        return 42;
      }),
      clearTimeout,
    };

    const onHandoff = vi.fn();
    const onFallbackDownload = vi.fn();
    const cancel = navigateDeepLinkWithDownloadFallback(
      "yeschoy://connect?origin=https%3A%2F%2Fa.com&code=x",
      "https://yeschoy.app/download",
      asWindow(win),
      { missingAppTimeoutMs: 100, onHandoff, onFallbackDownload },
    );

    cancel();
    timeoutCb?.();
    blurHandler?.();
    expect(clearTimeout).toHaveBeenCalledWith(42);
    expect(removeEventListener).toHaveBeenCalledWith("blur", blurHandler);
    expect(onFallbackDownload).not.toHaveBeenCalled();
    expect(onHandoff).not.toHaveBeenCalled();
  });
});

describe("YeschoyConnectError", () => {
  it("exposes reasonCode", () => {
    const err = new YeschoyConnectError("session_required", 401);
    expect(err.reasonCode).toBe("session_required");
    expect(err.httpStatus).toBe(401);
  });
});
