import { invoke } from "@tauri-apps/api/core";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { openStationConnectPage } from "../../domain/account/openStationConnectPage";
import { connectWithKey } from "../../domain/account/session";
import { Connect } from "./Connect";
import { resetProviderPresetsForTest } from "../../domain/station/providers";
import { lookAtStation } from "../../domain/station/station";
import { isMac } from "../../platform/os";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
// 浏览器授权第一次要不要人点，macOS 和别的系统不一样；默认按 macOS 测，个别用例切过去。
vi.mock("../../platform/os", () => ({ isMac: vi.fn(() => true) }));
vi.mock("../../domain/account/openStationConnectPage", () => ({
  openStationConnectPage: vi.fn(),
}));
vi.mock("../../domain/account/session", async (original) => ({
  ...(await original<typeof import("../../domain/account/session")>()),
  connectWithKey: vi.fn(),
}));
vi.mock("../../domain/station/station", async (original) => ({
  ...(await original<typeof import("../../domain/station/station")>()),
  lookAtStation: vi.fn(),
}));
// 关掉打字机和声音：这里只看流程。
vi.mock("../../platform/sound/sound", async (original) => ({
  ...(await original<typeof import("../../platform/sound/sound")>()),
  prefersCalm: () => true,
}));

const look = vi.mocked(lookAtStation);
const connect = vi.mocked(connectWithKey);
const openPage = vi.mocked(openStationConnectPage);
const ipc = vi.mocked(invoke);
const preset = (patch: Record<string, unknown>) => ({
  region: null,
  billing: "plan",
  keyCheck: "models",
  onlyTools: [],
  keyPage: "https://example.com/keys",
  common: true,
  openaiPath: "/v1",
  anthropicPath: null,
  ...patch,
});
const PRESETS = [
  preset({
    id: "kimi_code_cn",
    family: "kimi_code",
    region: "cn",
    name: "Kimi Code",
    origin: "https://api.kimi.com",
  }),
  preset({
    id: "kimi_code_global",
    family: "kimi_code",
    region: "global",
    name: "Kimi Code",
    origin: "https://api.kimi.ai",
  }),
  preset({
    id: "deepseek",
    family: "deepseek",
    name: "DeepSeek",
    origin: "https://api.deepseek.com",
    billing: "pay_as_you_go",
  }),
  preset({
    id: "bailian_coding",
    family: "bailian_coding",
    name: "阿里云百炼 Coding Plan",
    origin: "https://coding.dashscope.aliyuncs.com",
    keyCheck: "unverifiable",
    common: false,
  }),
  preset({
    id: "opencode_go",
    family: "opencode_go",
    name: "OpenCode Go",
    origin: "https://opencode.ai",
    onlyTools: [
      "opencode",
      "codex_desktop",
      "claude_desktop",
      "claude_code",
      "pi",
    ],
    common: false,
  }),
];
/** 原生侧给了厂商表。 */
const withVendors = () =>
  ipc.mockImplementation(async (command) =>
    command === "provider_presets_read" ? PRESETS : null,
  );
const vendor = (name: RegExp) => screen.findByRole("button", { name });
const KEY = "sk-test-0000000000000000";

const station = (patch: Record<string, unknown> = {}) =>
  ({
    ok: true,
    probe: {
      status: "ok",
      desktopConnect: false,
      tokenStatus: "not_provided",
      ...patch,
    },
  }) as Awaited<ReturnType<typeof lookAtStation>>;

function setup(linkEvent: Parameters<typeof Connect>[0]["linkEvent"] = null) {
  const props = {
    open: true,
    dismissible: false,
    linkEvent,
    onLineChange: vi.fn(),
    onConnected: vi.fn(),
    onNotice: vi.fn(),
    onClose: vi.fn(),
  };
  const view = render(<Connect {...props} />);
  return { ...props, ...view };
}
/** 已经连着一个站时打开的面板：能关。 */
function setupDismissible() {
  const props = {
    onLineChange: vi.fn(),
    onConnected: vi.fn(),
    onNotice: vi.fn(),
    onClose: vi.fn(),
  };
  const view = render(<Connect open dismissible linkEvent={null} {...props} />);
  return { ...props, ...view };
}
const step = () => screen.getByTestId("kaifan-connect").dataset.step;
/** 在面板外面的空白处完整地点一下（按下、松开都在外面）。 */
const pressOutside = () => {
  const sheet = screen.getByTestId("kaifan-connect");
  fireEvent.mouseDown(sheet);
  fireEvent.mouseUp(sheet);
  fireEvent.click(sheet);
};
const says = () => screen.getByTestId("kaifan-connect-says").textContent;
const clickYeschoy = () =>
  fireEvent.click(screen.getByTestId("kaifan-connect-yeschoy"));
const openYeschoyKey = async () => {
  openPage.mockResolvedValueOnce({ ok: false, reason: "browser_open_failed" });
  clickYeschoy();
  await waitFor(() => expect(step()).toBe("key"));
};
const typeKey = (value: string) => {
  fireEvent.change(screen.getByLabelText("密钥"), { target: { value } });
  fireEvent.click(screen.getByRole("button", { name: /^连接/ }));
};

describe("连接站点", () => {
  beforeEach(() => {
    look.mockReset();
    connect.mockReset();
    openPage.mockReset();
    // 默认读不到厂商表：野菜 API 一键授权照旧能用。
    ipc.mockReset();
    ipc.mockRejectedValue(new Error("unavailable"));
    resetProviderPresetsForTest();
  });

  it("不展示其他站点网址输入框", () => {
    setup();
    expect(screen.queryByLabelText("站点网址")).toBeNull();
    expect(screen.queryByRole("heading", { name: /^其他站点/ })).toBeNull();
  });

  it("密钥连上：切到野菜密钥线路，回首页，输入框里不留密钥", async () => {
    look.mockResolvedValueOnce(station({ tokenStatus: "valid" }));
    connect.mockResolvedValue({ status: "signed_in" } as never);
    const { onLineChange, onConnected, container } = setup();
    await openYeschoyKey();
    typeKey(`  ${KEY} `);
    await waitFor(() => expect(onConnected).toHaveBeenCalled());
    expect(connect).toHaveBeenCalledWith("https://yeschoy.com", KEY);
    expect(onLineChange).toHaveBeenCalledWith(
      "station_key:https://yeschoy.com",
    );
    expect(onConnected).toHaveBeenCalledWith({
      host: "yeschoy.com",
      viaKey: true,
    });
    expect(screen.getByLabelText("密钥")).toHaveValue("");
    expect(container.innerHTML).not.toContain(KEY);
    expect(
      JSON.stringify({ ...localStorage, ...sessionStorage }),
    ).not.toContain(KEY);
  });

  it("密钥正在存的时候关了面板：存成了照样切到这个站", async () => {
    look.mockResolvedValueOnce(station({ tokenStatus: "valid" }));
    let done: (value: unknown) => void = () => undefined;
    connect.mockReturnValue(
      new Promise((resolve) => (done = resolve)) as never,
    );
    const props = {
      onLineChange: vi.fn(),
      onConnected: vi.fn(),
      onNotice: vi.fn(),
      onClose: vi.fn(),
    };
    render(<Connect open dismissible linkEvent={null} {...props} />);
    await openYeschoyKey();
    typeKey(KEY);
    await waitFor(() => expect(connect).toHaveBeenCalled());
    fireEvent.keyDown(screen.getByTestId("kaifan-connect"), { key: "Escape" });
    expect(props.onClose).toHaveBeenCalled();
    done({ status: "signed_in" });
    await waitFor(() =>
      expect(props.onLineChange).toHaveBeenCalledWith(
        "station_key:https://yeschoy.com",
      ),
    );
    expect(props.onConnected).toHaveBeenCalledWith({
      host: "yeschoy.com",
      viaKey: true,
    });
  });

  it.each([
    ["invalid", "这把密钥不对"],
    ["no_quota", "额度用光啦"],
  ])("密钥 %s：不保存，告诉用户怎么办", async (tokenStatus, words) => {
    look.mockResolvedValueOnce(station({ tokenStatus }));
    const { onConnected } = setup();
    await openYeschoyKey();
    typeKey(KEY);
    await waitFor(() => expect(says()).toContain(words));
    expect(connect).not.toHaveBeenCalled();
    expect(onConnected).not.toHaveBeenCalled();
    expect(step()).toBe("key");
  });

  it("系统密码库用不了：照实说没连", async () => {
    look.mockResolvedValueOnce(station({ tokenStatus: "valid" }));
    connect.mockResolvedValue({
      status: "secure_storage_unavailable",
    } as never);
    const { onConnected } = setup();
    await openYeschoyKey();
    typeKey(KEY);
    await waitFor(() => expect(says()).toContain("系统密码库"));
    expect(onConnected).not.toHaveBeenCalled();
  });

  it("野菜一键授权：去浏览器；浏览器那边登好了就回首页", async () => {
    openPage.mockResolvedValue({
      ok: true,
      origin: "https://yeschoy.com",
      lineId: "station_connect:https://yeschoy.com",
      pageUrl: "",
    });
    const { onLineChange, onConnected, rerender, ...props } = setup();
    clickYeschoy();
    await waitFor(() => expect(step()).toBe("browser"));
    // 浏览器里还没点「允许」：线路不动，免得界面和本机存的那个站对不上。
    expect(onLineChange).not.toHaveBeenCalled();
    rerender(
      <Connect
        {...props}
        onLineChange={onLineChange}
        onConnected={onConnected}
        linkEvent={{ phase: "signed_in", at: 1 }}
      />,
    );
    await waitFor(() =>
      expect(onConnected).toHaveBeenCalledWith({
        host: "yeschoy.com",
        viaKey: false,
      }),
    );
  });

  it("网页那边发起的连接成了：不管面板停在哪一步，都回首页", async () => {
    const { onConnected, onNotice, rerender, ...props } = setup();
    expect(step()).toBe("url");
    rerender(
      <Connect
        {...props}
        onConnected={onConnected}
        onNotice={onNotice}
        linkEvent={{
          phase: "signed_in",
          lineId: "station_connect:https://web.example.com",
          at: 1,
        }}
      />,
    );
    await waitFor(() =>
      expect(onConnected).toHaveBeenCalledWith({
        host: "web.example.com",
        viaKey: false,
      }),
    );
  });

  it("网页那边发起的连接没成：面板开着就在面板里说", async () => {
    const { onNotice, rerender, ...props } = setup();
    rerender(
      <Connect
        {...props}
        onNotice={onNotice}
        linkEvent={{ phase: "failed", reasonCode: "whatever", at: 1 }}
      />,
    );
    await waitFor(() => expect(says()).toContain("网页那边发起的连接没成"));
    expect(step()).toBe("url");
    expect(onNotice).not.toHaveBeenCalled();
  });

  it("网页那边发起的连接没成：面板没开就交给首页的角色说", async () => {
    const { onNotice, rerender, ...props } = setup();
    rerender(
      <Connect
        {...props}
        open={false}
        onNotice={onNotice}
        linkEvent={{ phase: "failed", reasonCode: "whatever", at: 1 }}
      />,
    );
    await waitFor(() =>
      expect(onNotice).toHaveBeenCalledWith(
        expect.stringContaining("网页那边发起的连接没成"),
        "panic",
      ),
    );
  });

  it("浏览器打不开：不卡住，换到密钥并记录错误码", async () => {
    openPage.mockResolvedValue({ ok: false, reason: "browser_open_failed" });
    setup();
    clickYeschoy();
    await waitFor(() => expect(step()).toBe("key"));
    expect(says()).toContain("浏览器没弹出来");
    expect(screen.getByTestId("kaifan-fault")).toHaveTextContent(
      "browser_open_failed",
    );
  });

  it("一个站点都没连时关不掉；已经连着时 Esc 能关", () => {
    const first = setup();
    expect(screen.queryByRole("button", { name: "关闭" })).toBeNull();
    fireEvent.keyDown(screen.getByTestId("kaifan-connect"), { key: "Escape" });
    expect(first.onClose).not.toHaveBeenCalled();
    first.unmount();

    const onClose = vi.fn();
    render(
      <Connect
        open
        dismissible
        linkEvent={null}
        onLineChange={vi.fn()}
        onConnected={vi.fn()}
        onNotice={vi.fn()}
        onClose={onClose}
      />,
    );
    fireEvent.keyDown(screen.getByTestId("kaifan-connect"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    pressOutside();
    expect(onClose).toHaveBeenCalledTimes(2);
    // 点弹窗内部不会误关。
    fireEvent.click(screen.getByRole("dialog"));
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  // Windows 上的现象：填着填着整个面板没了。人去浏览器复制密钥再点回窗口、
  // 或者拖选网址时在面板外松手，都会落成一次「点了面板外面」。
  describe("填到一半的时候面板不会自己没了", () => {
    const fillRelay = () => {
      fireEvent.click(screen.getByTestId("kaifan-connect-custom-relay"));
      fireEvent.change(screen.getByLabelText("中转站地址（URL）"), {
        target: { value: "https://relay.example.com" },
      });
      fireEvent.change(screen.getByLabelText("API Key"), {
        target: { value: KEY },
      });
    };

    it("填网址和密钥的那一步：点面板外面不关，填的东西还在", () => {
      const { onClose } = setupDismissible();
      fillRelay();
      pressOutside();
      expect(onClose).not.toHaveBeenCalled();
      expect(step()).toBe("relay");
      expect(screen.getByLabelText("中转站地址（URL）")).toHaveValue(
        "https://relay.example.com",
      );
      expect(screen.getByLabelText("API Key")).toHaveValue(KEY);
    });

    it("在输入框里按下、拖到面板外面才松手：第一步也不关", () => {
      const { onClose } = setupDismissible();
      const sheet = screen.getByTestId("kaifan-connect");
      fireEvent.mouseDown(screen.getByRole("dialog"));
      fireEvent.mouseUp(sheet);
      fireEvent.click(sheet);
      expect(onClose).not.toHaveBeenCalled();
    });

    it("把窗口从后台点回来的那一下落在面板外面：不关", () => {
      const { onClose } = setupDismissible();
      fireEvent.focus(window);
      pressOutside();
      expect(onClose).not.toHaveBeenCalled();
    });

    it("输入法组字时按 Esc 是取消候选词，不关面板", () => {
      const { onClose } = setupDismissible();
      fillRelay();
      fireEvent.keyDown(screen.getByLabelText("中转站地址（URL）"), {
        key: "Escape",
        isComposing: true,
      });
      expect(onClose).not.toHaveBeenCalled();
      // 不在组字时的 Esc 照旧是关。
      fireEvent.keyDown(screen.getByLabelText("中转站地址（URL）"), {
        key: "Escape",
      });
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });

  // Chrome、Edge 只放行一次不经人点的拉起：重试还让网页自己拉，就是一直没有弹窗。
  describe("浏览器授权没跳回来时的重试", () => {
    const opened = {
      ok: true as const,
      origin: "",
      lineId: "" as never,
      pageUrl: "",
    };

    // Windows、Linux 的默认浏览器都是 Chromium 一系：第一次也不让网页自己拉，
    // 否则被拦下时没有弹窗、两秒后跳去下载页。
    it("不是 macOS：第一次就停在按钮上等人点，话里说清要点「打开桌面助手」", async () => {
      vi.mocked(isMac).mockReturnValue(false);
      openPage.mockResolvedValue(opened);
      setupDismissible();
      clickYeschoy();
      await waitFor(() => expect(step()).toBe("browser"));
      expect(openPage).toHaveBeenLastCalledWith("https://yeschoy.com", {
        manual: true,
      });
      await waitFor(() =>
        expect(says()).toContain(
          "浏览器已经打开了。在网页上点一下「打开桌面助手」",
        ),
      );
      vi.mocked(isMac).mockReturnValue(true);
    });

    // 系统里没有 yeschoy:// 的登记、补也补不上：网页一定送不回来，直接带去贴密钥。
    it("yeschoy:// 登记不上：不开网页，说清原因并改走密钥", async () => {
      openPage.mockResolvedValue({ ok: false, reason: "scheme_unregistered" });
      setupDismissible();
      clickYeschoy();
      await waitFor(() => expect(step()).toBe("key"));
      await waitFor(() =>
        expect(says()).toContain("没让我登记 yeschoy:// 链接"),
      );
    });

    it("第一次让网页自己拉起客户端；再开的都停在按钮上等人点，并说清要点哪里", async () => {
      openPage.mockResolvedValue(opened);
      setupDismissible();
      clickYeschoy();
      await waitFor(() => expect(step()).toBe("browser"));
      expect(openPage).toHaveBeenLastCalledWith("https://yeschoy.com", {
        manual: false,
      });
      await waitFor(() => expect(says()).toContain("点完会自动跳回来"));

      fireEvent.click(screen.getByRole("button", { name: "重新打开浏览器" }));
      await waitFor(() => expect(openPage).toHaveBeenCalledTimes(2));
      expect(openPage).toHaveBeenLastCalledWith("https://yeschoy.com", {
        manual: true,
      });
      await waitFor(() => expect(says()).toContain("点一下「打开桌面助手」"));

      // 退回第一步再点一键授权，也算重试。
      fireEvent.click(screen.getByRole("button", { name: "上一步" }));
      clickYeschoy();
      await waitFor(() => expect(openPage).toHaveBeenCalledTimes(3));
      expect(openPage).toHaveBeenLastCalledWith("https://yeschoy.com", {
        manual: true,
      });
    });
  });

  it("顶部置顶野菜 API 主卡：点一键授权登录直接打开 https://yeschoy.com", async () => {
    openPage.mockResolvedValue({
      ok: true,
      origin: "https://yeschoy.com",
      lineId: "station_connect:https://yeschoy.com",
      pageUrl: "https://yeschoy.com/desktop/connect",
    });
    setup();
    expect(screen.getByTestId("kaifan-connect-featured")).toHaveTextContent(
      "野菜 API",
    );
    fireEvent.click(screen.getByTestId("kaifan-connect-yeschoy"));
    await waitFor(() => expect(step()).toBe("browser"));
    expect(openPage).toHaveBeenCalledWith("https://yeschoy.com", {
      manual: false,
    });
    expect(look).not.toHaveBeenCalled();
  });

  it("quickStart=true（首页快捷入口）：打开即发起野菜一键授权", async () => {
    openPage.mockResolvedValue({
      ok: true,
      origin: "https://yeschoy.com",
      lineId: "station_connect:https://yeschoy.com",
      pageUrl: "https://yeschoy.com/desktop/connect",
    });
    render(
      <Connect
        open
        dismissible
        quickStart
        linkEvent={null}
        onLineChange={vi.fn()}
        onConnected={vi.fn()}
        onNotice={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    await waitFor(() => expect(step()).toBe("browser"));
    expect(openPage).toHaveBeenCalledWith("https://yeschoy.com", {
      manual: false,
    });
  });

  describe("第三方中转站", () => {
    it("点第三方中转站卡片，填 URL 和 API Key 后连上并切到密钥线路", async () => {
      look.mockResolvedValueOnce(station({ tokenStatus: "valid" }));
      connect.mockResolvedValue({ status: "signed_in" } as never);
      const { onLineChange, onConnected, container } = setup();
      fireEvent.click(screen.getByTestId("kaifan-connect-custom-relay"));
      expect(step()).toBe("relay");

      // 空 URL 与非法 URL 会就地拦下
      fireEvent.click(screen.getByRole("button", { name: /^连接/ }));
      expect(says()).toContain("网址还是空的");
      fireEvent.change(screen.getByLabelText("中转站地址（URL）"), {
        target: { value: "not a url" },
      });
      fireEvent.click(screen.getByRole("button", { name: /^连接/ }));
      expect(says()).toContain("没认出来");

      // 带路径的中转站地址自动归一化为根地址
      fireEvent.change(screen.getByLabelText("中转站地址（URL）"), {
        target: { value: "api.relay.example/v1" },
      });
      fireEvent.change(screen.getByLabelText("API Key"), {
        target: { value: `  ${KEY} ` },
      });
      fireEvent.click(screen.getByRole("button", { name: /^连接/ }));

      await waitFor(() => expect(onConnected).toHaveBeenCalled());
      expect(look).toHaveBeenCalledWith("https://api.relay.example", KEY);
      expect(connect).toHaveBeenCalledWith("https://api.relay.example", KEY);
      expect(onLineChange).toHaveBeenCalledWith(
        "station_key:https://api.relay.example",
      );
      expect(onConnected).toHaveBeenCalledWith({
        host: "api.relay.example",
        viaKey: true,
      });
      expect(screen.getByLabelText("API Key")).toHaveValue("");
      expect(container.innerHTML).not.toContain(KEY);
    });

    it("站点探不通时说清原因并留在当前表单", async () => {
      look.mockResolvedValueOnce({ ok: false, reason: "unreachable" });
      setup();
      fireEvent.click(screen.getByTestId("kaifan-connect-custom-relay"));
      fireEvent.change(screen.getByLabelText("中转站地址（URL）"), {
        target: { value: "https://down.relay.example" },
      });
      fireEvent.change(screen.getByLabelText("API Key"), {
        target: { value: KEY },
      });
      fireEvent.click(screen.getByRole("button", { name: /^连接/ }));
      await waitFor(() => expect(says()).toContain("敲了两次门都没回应"));
      expect(step()).toBe("relay");
      expect(connect).not.toHaveBeenCalled();
    });
  });

  describe("云厂商", () => {
    it("读不到厂商表：第三方中转站和野菜一键登录照旧可用", async () => {
      setup();
      await waitFor(() => expect(ipc).toHaveBeenCalled());
      expect(screen.getByTestId("kaifan-connect-custom-relay")).toBeVisible();
      expect(
        within(screen.getByTestId("kaifan-connect-vendors")).getAllByRole(
          "button",
        ),
      ).toHaveLength(1);
      expect(screen.getByTestId("kaifan-connect-yeschoy")).toBeEnabled();
    });

    it("第一屏展示「野菜 API」与「AI 厂商与第三方中转站」", async () => {
      withVendors();
      setup();
      await vendor(/Kimi Code/);
      const panel = screen.getByTestId("kaifan-connect");
      expect(
        within(panel).getByRole("heading", { name: /^野菜 API/ }),
      ).toBeVisible();
      expect(
        within(panel).queryByRole("heading", { name: /^其他站点/ }),
      ).toBeNull();
      expect(
        within(panel).getByRole("heading", { name: /^AI 厂商与第三方中转站/ }),
      ).toBeVisible();
      expect(screen.getByTestId("kaifan-connect-custom-relay")).toBeVisible();
    });

    it("不常用的默认收着，点一下才露出来", async () => {
      withVendors();
      setup();
      await vendor(/Kimi Code/);
      expect(screen.getByRole("button", { name: /DeepSeek/ })).toBeVisible();
      expect(screen.queryByRole("button", { name: /百炼/ })).toBeNull();
      const fold = screen.getByRole("button", { name: /还有 2 家/ });
      expect(fold).toHaveAttribute("aria-expanded", "false");
      fireEvent.click(fold);
      expect(screen.getByRole("button", { name: /百炼/ })).toBeVisible();
      expect(screen.getByRole("button", { name: /OpenCode Go/ })).toBeVisible();
      fireEvent.click(screen.getByRole("button", { name: /收起/ }));
      expect(screen.queryByRole("button", { name: /百炼/ })).toBeNull();
    });

    it("套餐：粘贴密钥之前先说清有被封的风险；不去探站点，直接连", async () => {
      withVendors();
      connect.mockResolvedValue({ status: "signed_in" } as never);
      const { onLineChange, onConnected, container } = setup();
      fireEvent.click(await vendor(/Kimi Code/));
      expect(step()).toBe("vendor");
      expect(screen.getByTestId("kaifan-connect-risk")).toHaveTextContent(
        /Kimi Code.*停掉你的套餐/,
      );
      typeKey(` ${KEY} `);
      await waitFor(() => expect(onConnected).toHaveBeenCalled());
      expect(look).not.toHaveBeenCalled();
      expect(connect).toHaveBeenCalledWith("https://api.kimi.com", KEY);
      expect(onLineChange).toHaveBeenCalledWith(
        "station_key:https://api.kimi.com",
      );
      expect(onConnected).toHaveBeenCalledWith({
        host: "Kimi Code",
        viaKey: true,
      });
      expect(container.innerHTML).not.toContain(KEY);
    });

    it("有国内站和海外站的：换一下，连的就是另一个地址", async () => {
      withVendors();
      connect.mockResolvedValue({ status: "signed_in" } as never);
      const { onConnected } = setup();
      fireEvent.click(await vendor(/Kimi Code/));
      const abroad = screen.getByRole("button", { name: "海外站" });
      expect(abroad).toHaveAttribute("aria-pressed", "false");
      fireEvent.click(abroad);
      expect(abroad).toHaveAttribute("aria-pressed", "true");
      typeKey(KEY);
      await waitFor(() => expect(onConnected).toHaveBeenCalled());
      expect(connect).toHaveBeenCalledWith("https://api.kimi.ai", KEY);
    });

    it("按量付费的不吓人；没有地区可选的不出地区", async () => {
      withVendors();
      setup();
      fireEvent.click(await vendor(/DeepSeek/));
      expect(screen.queryByTestId("kaifan-connect-risk")).toBeNull();
      expect(screen.queryByRole("button", { name: "海外站" })).toBeNull();
      expect(screen.queryByTestId("kaifan-connect-limits")).toBeNull();
    });

    it("没法提前核对密钥的、有的应用接不了的，连之前就说", async () => {
      withVendors();
      setup();
      fireEvent.click(await vendor(/还有 2 家/));
      fireEvent.click(screen.getByRole("button", { name: /百炼/ }));
      expect(screen.getByTestId("kaifan-connect-limits")).toHaveTextContent(
        "没法提前核对密钥",
      );
      fireEvent.click(screen.getByRole("button", { name: "上一步" }));
      expect(step()).toBe("url");
      // 回来时刚才展开的还展开着，不用再点一次。
      fireEvent.click(screen.getByRole("button", { name: /OpenCode Go/ }));
      expect(screen.getByTestId("kaifan-connect-limits")).toHaveTextContent(
        "这家能接 OpenCode、Codex（桌面版 / 命令行）、Claude Desktop、Claude Code、Pi，别的应用暂时接不了",
      );
    });

    it("去拿密钥：只告诉原生侧是哪一家；浏览器没开就说怎么办", async () => {
      withVendors();
      setup();
      fireEvent.click(await vendor(/Kimi Code/));
      fireEvent.click(screen.getByRole("button", { name: /去拿密钥/ }));
      await waitFor(() =>
        expect(ipc).toHaveBeenCalledWith("provider_key_page_open", {
          id: "kimi_code_cn",
        }),
      );
      ipc.mockRejectedValue("browser_unavailable");
      fireEvent.click(screen.getByRole("button", { name: /去拿密钥/ }));
      await waitFor(() => expect(says()).toContain("浏览器没叫起来"));
    });

    it("密钥被拒：留在这一屏，说清楚，可以重新粘", async () => {
      withVendors();
      connect.mockResolvedValue({
        status: "signed_out",
        reasonCode: "key_rejected",
      } as never);
      const { onConnected } = setup();
      fireEvent.click(await vendor(/DeepSeek/));
      typeKey(KEY);
      await waitFor(() =>
        expect(screen.getByRole("button", { name: /^连接/ })).toBeEnabled(),
      );
      expect(step()).toBe("vendor");
      expect(onConnected).not.toHaveBeenCalled();
      expect(screen.getByLabelText("密钥")).toBeEnabled();
    });
  });
});
