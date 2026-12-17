import { describe, expect, it, vi, beforeEach } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  openStationConnectPage,
  readStationOriginDraftInitial,
  STATION_ORIGIN_DRAFT_KEY,
} from "./openStationConnectPage";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

describe("readStationOriginDraftInitial", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.unstubAllEnvs();
  });

  it("prefers a saved draft over distribution defaults", () => {
    localStorage.setItem(
      STATION_ORIGIN_DRAFT_KEY,
      "https://partner.example.com",
    );
    vi.stubEnv("VITE_YESCHOY_DISTRIBUTION", "official");
    expect(readStationOriginDraftInitial()).toBe("https://partner.example.com");
  });

  it("defaults to the reference YesChoy origin on official builds", () => {
    vi.stubEnv("VITE_YESCHOY_DISTRIBUTION", "official");
    expect(readStationOriginDraftInitial()).toBe("https://yeschoy.com");
  });

  it("leaves the origin empty on OSS builds (no silent official default)", () => {
    vi.stubEnv("VITE_YESCHOY_DISTRIBUTION", "oss");
    expect(readStationOriginDraftInitial()).toBe("");
  });
});

describe("openStationConnectPage", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  it("opens the browser via Tauri with canonical origin", async () => {
    vi.mocked(invoke).mockResolvedValue(undefined);

    const result = await openStationConnectPage("ai.Example.com");

    expect(result).toEqual({
      ok: true,
      origin: "https://ai.example.com",
      lineId: "station_connect:https://ai.example.com",
      pageUrl: "https://ai.example.com/desktop/connect",
    });
    expect(invoke).toHaveBeenCalledWith("station_connect_page_open", {
      origin: "https://ai.example.com",
      manual: false,
    });
  });

  it("asks for the click-to-open page on a retry", async () => {
    vi.mocked(invoke).mockResolvedValue(undefined);

    await openStationConnectPage("ai.example.com", { manual: true });

    expect(invoke).toHaveBeenCalledWith("station_connect_page_open", {
      origin: "https://ai.example.com",
      manual: true,
    });
  });

  // Windows 上系统里没有 yeschoy:// 的登记时浏览器什么都不弹：原生侧不开网页，
  // 这里要把这个原因单独报出来，界面才说得清为什么改走密钥。
  it("reports an unregistered yeschoy:// scheme apart from a browser that will not open", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "station_connect_page_open")
        throw "connect_scheme_unregistered";
      return undefined;
    });
    expect(await openStationConnectPage("ai.example.com")).toEqual({
      ok: false,
      reason: "scheme_unregistered",
    });

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "station_connect_page_open")
        throw "connect_browser_open_failed";
      return undefined;
    });
    expect(await openStationConnectPage("ai.example.com")).toEqual({
      ok: false,
      reason: "browser_open_failed",
    });
  });

  it("rejects invalid origins without invoking", async () => {
    const result = await openStationConnectPage("http://bad.test");

    expect(result).toEqual({ ok: false, reason: "invalid_origin" });
    expect(invoke).not.toHaveBeenCalled();
  });
});
