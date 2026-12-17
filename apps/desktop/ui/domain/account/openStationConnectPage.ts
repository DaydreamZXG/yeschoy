import {
  canonicalStationHttpsOrigin,
  lineIdForStationConnectOrigin,
  stationConnectPageUrl,
} from "../../../../../web/connect/stationConnectPage";
import type { AccountLineId } from "./lineId";
import {
  isOfficialDistribution,
  REFERENCE_STATION_ORIGIN,
} from "../distribution/identity";
import { invoke } from "../../platform/ipc/invoke";

export const STATION_ORIGIN_DRAFT_KEY = "kaifan.stationConnectOriginDraft";

/**
 * Initial home-field value: saved draft first.
 * Official builds may prefill the YesChoy reference origin; OSS / community
 * builds leave the field empty so a third-party station is never the silent default.
 */
export function readStationOriginDraftInitial(): string {
  try {
    const saved = localStorage.getItem(STATION_ORIGIN_DRAFT_KEY);
    if (saved) return saved;
  } catch {
    /* ignore */
  }
  return isOfficialDistribution() ? REFERENCE_STATION_ORIGIN : "";
}

export type OpenStationConnectPageResult =
  | { ok: true; origin: string; lineId: AccountLineId; pageUrl: string }
  | {
      ok: false;
      /**
       * `scheme_unregistered`：系统里没有 `yeschoy://` 的登记，补登也没成。
       * 网页做完授权一定送不回来，所以原生侧没有打开浏览器。
       */
      reason: "invalid_origin" | "browser_open_failed" | "scheme_unregistered";
    };

/**
 * 在浏览器里打开站点的连接页。
 *
 * `manual`：网页停在「打开桌面助手」按钮上等人点，不自己去拉起客户端。
 * 默认是网页一打开就自己拉 —— 省一下点击，但 Chrome、Edge 只放行一次不经人点的
 * 拉起，之后的会被悄悄拦下（没有弹窗）。所以重试时要传 `manual`。
 */
export async function openStationConnectPage(
  input: string,
  options: { manual?: boolean } = {},
): Promise<OpenStationConnectPageResult> {
  const origin = canonicalStationHttpsOrigin(input);
  if (!origin) {
    return { ok: false, reason: "invalid_origin" };
  }

  const lineId = lineIdForStationConnectOrigin(origin);
  const pageUrl = stationConnectPageUrl(origin);

  try {
    // 用户已经在表单里亲手输入并确认了这个站点，先记为信任，
    // 否则原生侧会拒绝为未确认的来源打开授权页。
    await invoke("station_origin_trust", { origin });
    await invoke("station_connect_page_open", {
      origin,
      manual: options.manual === true,
    });
    return { ok: true, origin, lineId, pageUrl };
  } catch (error) {
    return {
      ok: false,
      reason:
        error === "connect_scheme_unregistered"
          ? "scheme_unregistered"
          : "browser_open_failed",
    };
  }
}
