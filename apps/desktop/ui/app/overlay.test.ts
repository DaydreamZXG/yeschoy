import { describe, expect, it } from "vitest";
import type { Joined } from "../features/join/Join";
import { CLOSED, coverage, reduce, type Overlay } from "./overlay";

const joined = { toolId: "workbuddy", who: "gpt" } as unknown as Joined;
const drawerOnly = (patch: Partial<Overlay>): Overlay => ({
  ...CLOSED,
  ...patch,
});

describe("首页叠放的规矩", () => {
  it("抽屉只有一格：开面板收名片，开名片收面板", () => {
    const withCard = reduce(CLOSED, { type: "card", open: true });
    expect(reduce(withCard, { type: "panel", panel: "ledger" })).toMatchObject({
      panel: "ledger",
      card: false,
    });
    const withPanel = reduce(CLOSED, { type: "panel", panel: "news" });
    expect(reduce(withPanel, { type: "card", open: true })).toMatchObject({
      card: true,
      panel: null,
    });
  });

  it("面板之间一下换过去，不经过关闭", () => {
    const ledger = reduce(CLOSED, { type: "panel", panel: "ledger" });
    const settings = reduce(ledger, { type: "panel", panel: "settings" });
    expect(settings.panel).toBe("settings");
    expect(reduce(settings, { type: "panel", panel: "feedback" }).panel).toBe(
      "feedback",
    );
  });

  it("收起抽屉：名片和面板都收，整屏的纸不动", () => {
    const state = drawerOnly({
      card: true,
      panel: "ledger",
      connect: true,
      joined,
    });
    expect(reduce(state, { type: "home" })).toEqual({
      ...state,
      card: false,
      panel: null,
    });
  });

  it("打开连接站点：抽屉和接入都收起", () => {
    const state = drawerOnly({ panel: "settings", join: { app: undefined } });
    expect(reduce(state, { type: "connect" })).toMatchObject({
      connect: true,
      panel: null,
      card: false,
      join: null,
    });
  });

  it("关掉连接站点只关它自己", () => {
    const state = drawerOnly({ connect: true, joined });
    expect(reduce(state, { type: "connectClosed" })).toEqual({
      ...state,
      connect: false,
    });
  });

  it("打开接入：抽屉收起，记住从哪个应用点进来", () => {
    const state = drawerOnly({ card: true, panel: "news" });
    expect(reduce(state, { type: "setup", app: "workbuddy" })).toMatchObject({
      join: { app: "workbuddy" },
      card: false,
      panel: null,
    });
    expect(reduce(CLOSED, { type: "setup" }).join).toEqual({
      app: undefined,
    });
  });

  it("接好了：接入收起、换成登场，上一次没打开成的记号清掉", () => {
    const state = drawerOnly({ join: {}, openFailed: true });
    expect(reduce(state, { type: "joined", joined })).toEqual({
      ...CLOSED,
      joined,
      openFailed: false,
    });
  });

  it("登场里试着打开应用：只换结果；回首页只收登场，记号留到下一次接好才清", () => {
    const shown = reduce(CLOSED, { type: "joined", joined });
    const failed = reduce(shown, {
      type: "opened",
      joined: { ...joined, opened: false },
      failed: true,
    });
    expect(failed).toMatchObject({
      openFailed: true,
      joined: { opened: false },
    });
    const left = reduce(failed, { type: "revealLeft" });
    expect(left).toMatchObject({ joined: null, openFailed: true });
  });

  it("关掉接入、关掉名片：各管各的", () => {
    const state = drawerOnly({ join: {}, card: true });
    expect(reduce(state, { type: "joinClosed" })).toMatchObject({
      join: null,
      card: true,
    });
    expect(reduce(state, { type: "card", open: false })).toMatchObject({
      card: false,
      join: {},
    });
  });
});

describe("盖住首页的程度", () => {
  const idle = { booting: false, card: false, trusting: false };

  it("什么都没开：首页是活的", () => {
    expect(coverage(CLOSED, idle)).toEqual({ covered: false, drawer: false });
  });

  it("只开着抽屉：首页让位，但抽屉里的人还能点", () => {
    expect(coverage(drawerOnly({ panel: "ledger" }), idle)).toEqual({
      covered: true,
      drawer: true,
    });
    expect(coverage(CLOSED, { ...idle, card: true })).toEqual({
      covered: true,
      drawer: true,
    });
  });

  it("整屏的纸、开机动画、信任询问任何一个在，抽屉都不算开着", () => {
    const panel = drawerOnly({ panel: "news" });
    for (const state of [
      { ...panel, connect: true },
      { ...panel, join: {} },
      { ...panel, joined },
    ]) {
      expect(coverage(state, idle)).toEqual({ covered: true, drawer: false });
    }
    expect(coverage(panel, { ...idle, booting: true }).drawer).toBe(false);
    expect(coverage(panel, { ...idle, trusting: true }).drawer).toBe(false);
    expect(coverage(CLOSED, { ...idle, booting: true }).covered).toBe(true);
    expect(coverage(CLOSED, { ...idle, trusting: true }).covered).toBe(true);
    expect(coverage(panel, { ...idle, mandatoryUpdate: true })).toEqual({
      covered: true,
      drawer: false,
    });
  });
});
