import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  canonicalStationHttpsOrigin,
  lineIdForStationConnectOrigin,
  REFUSED_STATION_HOSTS,
  stationConnectPageUrl,
  stationHostIsRefused,
  STATION_CONNECT_PAGE_PATH,
} from "./stationConnectPage";

describe("STATION_CONNECT_PAGE_PATH", () => {
  it("is the documented fixed path", () => {
    expect(STATION_CONNECT_PAGE_PATH).toBe("/desktop/connect");
  });
});

describe("stationConnectPageUrl", () => {
  it("appends the connect page path to the origin", () => {
    expect(stationConnectPageUrl("https://example.com")).toBe(
      "https://example.com/desktop/connect",
    );
  });
});

describe("lineIdForStationConnectOrigin", () => {
  it("prefixes the canonical origin", () => {
    expect(lineIdForStationConnectOrigin("https://ai.example.com")).toBe(
      "station_connect:https://ai.example.com",
    );
  });
});

describe("canonicalStationHttpsOrigin", () => {
  it("accepts bare domains", () => {
    expect(canonicalStationHttpsOrigin("Example.COM")).toBe(
      "https://example.com",
    );
  });

  it("accepts https URLs and strips paths for convenience", () => {
    expect(canonicalStationHttpsOrigin("https://station.test/login")).toBe(
      "https://station.test",
    );
    expect(
      canonicalStationHttpsOrigin("https://station.test/desktop/connect"),
    ).toBe("https://station.test");
  });

  it("rejects http and literal IPs", () => {
    expect(canonicalStationHttpsOrigin("http://yeschoy.com")).toBeNull();
    expect(canonicalStationHttpsOrigin("https://127.0.0.1")).toBeNull();
    expect(canonicalStationHttpsOrigin("192.168.0.2")).toBeNull();
  });

  it("rejects non-default ports", () => {
    expect(canonicalStationHttpsOrigin("https://host:8443")).toBeNull();
  });

  it("rejects the refused station and its subdomains, like the native check", () => {
    for (const refused of [
      "https://open-design.ai",
      "open-design.ai",
      "https://api.open-design.ai",
      "https://a.b.open-design.ai/login",
      "OPEN-DESIGN.AI",
      "https://open-design.ai.",
    ]) {
      expect(canonicalStationHttpsOrigin(refused), refused).toBeNull();
    }
    expect(stationHostIsRefused("Api.Open-Design.AI.")).toBe(true);
    // 只是名字里带着这几个字的别家站点照常能连。
    for (const other of [
      "https://not-open-design.ai",
      "https://open-design.ai.example.com",
    ]) {
      expect(canonicalStationHttpsOrigin(other), other).toBe(other);
    }
  });
});

describe("REFUSED_STATION_HOSTS", () => {
  it("matches the list in origin_rules.rs", () => {
    const rust = readFileSync(
      resolve(process.cwd(), "crates/yeschoy-platform/src/origin_rules.rs"),
      "utf8",
    );
    const literal = rust.match(
      /const REFUSED_STATION_HOSTS: &\[&str\] = &\[([^\]]*)\];/,
    );
    expect(literal, "REFUSED_STATION_HOSTS literal not found").not.toBeNull();
    const hosts = [...(literal?.[1] ?? "").matchAll(/"([^"]+)"/g)].map(
      (m) => m[1],
    );
    expect(hosts).toEqual([...REFUSED_STATION_HOSTS]);
  });
});
