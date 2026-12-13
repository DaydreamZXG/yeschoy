import { describe, expect, it } from "vitest";
import {
  isAccountLineId,
  isStationConnectLineId,
  isStationKeyLineId,
} from "./lineId";

describe("线路 ID", () => {
  it("内置线路和两种站点线路都认，别的不认", () => {
    for (const id of [
      "mainland_optimized",
      "global_accelerated",
      "station_connect:https://example.com",
      "station_key:https://example.com",
    ])
      expect(isAccountLineId(id), id).toBe(true);
    for (const id of ["", "mainland", "station_connect", "Station_key:x"])
      expect(isAccountLineId(id), id).toBe(false);
  });

  it("站点线路按前缀区分，互不相认", () => {
    expect(isStationConnectLineId("station_connect:a")).toBe(true);
    expect(isStationConnectLineId("station_key:a")).toBe(false);
    expect(isStationKeyLineId("station_key:a")).toBe(true);
    expect(isStationKeyLineId("mainland_optimized")).toBe(false);
  });
});
