import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const realMatchMedia = window.matchMedia;

/** 假的系统外观：`flip` 换一次，像用户在系统设置里切了深浅色。 */
function fakeSystem(light: boolean) {
  const state = { light };
  const listeners: Array<() => void> = [];
  window.matchMedia = vi.fn(
    (query: string) =>
      ({
        media: query,
        get matches() {
          return state.light;
        },
        addEventListener: (_: string, listener: () => void) => {
          listeners.push(listener);
        },
        removeEventListener: () => {},
      }) as unknown as MediaQueryList,
  );
  return {
    flip(next: boolean) {
      state.light = next;
      for (const listener of listeners) listener();
    },
  };
}

/** 每个用例拿一份新模块：模块里记着「盯没盯系统」「上次告诉原生的是哪种」。 */
const fresh = async () => {
  vi.resetModules();
  return import("./theme");
};
const painted = () => document.documentElement.dataset.theme;

beforeEach(() => {
  localStorage.clear();
  delete document.documentElement.dataset.theme;
});
afterEach(async () => {
  window.matchMedia = realMatchMedia;
  // 通知原生侧是异步的：等上一个用例发出去的落定，免得记到下一个用例头上。
  await new Promise((resolve) => setTimeout(resolve, 30));
});

describe("界面外观", () => {
  it("没选过、记下的值认不出来，都是深色", async () => {
    const theme = await fresh();
    expect(theme.readTheme()).toBe("dark");
    localStorage.setItem(theme.THEME_KEY, "purple");
    expect(theme.readTheme()).toBe("dark");
    localStorage.setItem(theme.THEME_KEY, "light");
    expect(theme.readTheme()).toBe("light");
  });

  it("启动时把记下的那种涂到 <html> 上，并告诉原生侧", async () => {
    localStorage.setItem("kaifan.theme", "light");
    const theme = await fresh();
    expect(theme.startTheme()).toBe("light");
    expect(painted()).toBe("light");
    expect(theme.currentTheme()).toBe("light");
    expect(theme.currentPalette()).toBe("light");
    await vi.waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("app_ui_theme_set", {
        theme: "light",
      }),
    );
  });

  it("换外观先记下再涂", async () => {
    const theme = await fresh();
    theme.startTheme();
    expect(painted()).toBe("dark");
    expect(theme.chooseTheme("light")).toBe("light");
    expect(painted()).toBe("light");
    expect(localStorage.getItem("kaifan.theme")).toBe("light");
    expect(theme.currentTheme()).toBe("light");
  });

  it("跟随系统：系统换了就跟着换；改选固定的一种之后不再跟", async () => {
    const system = fakeSystem(false);
    const theme = await fresh();
    theme.startTheme();
    expect(theme.chooseTheme("system")).toBe("dark");
    system.flip(true);
    expect(painted()).toBe("light");
    system.flip(false);
    expect(painted()).toBe("dark");
    theme.chooseTheme("dark");
    system.flip(true);
    expect(painted()).toBe("dark");
  });

  it("颜色没变就不再打扰原生侧", async () => {
    fakeSystem(true);
    const theme = await fresh();
    theme.startTheme();
    theme.chooseTheme("light");
    theme.chooseTheme("system");
    theme.chooseTheme("light");
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ["app_ui_theme_set", { theme: "dark" }],
      ["app_ui_theme_set", { theme: "light" }],
    ]);
  });

  it("浏览器预览里原生侧不在，也照样换色", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("no native"));
    const theme = await fresh();
    expect(theme.chooseTheme("light")).toBe("light");
    expect(painted()).toBe("light");
  });
});
