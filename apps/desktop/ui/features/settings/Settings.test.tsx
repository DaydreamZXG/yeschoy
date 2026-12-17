import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import "../../platform/i18n";
import type {
  ConnectionResponse,
  ToolConnection,
} from "../../domain/configuration/connections";
import { idleUpdateProjection } from "../../domain/update/contract";
import { useDesktopUpdate } from "../../domain/update/UpdateProvider";
import { reportOf } from "../../domain/diagnostics/checkup";
import { Settings, type Checkup } from "./Settings";
import { isMuted, setMuted } from "../../platform/sound/sound";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../domain/update/UpdateProvider", () => ({
  useDesktopUpdate: vi.fn(),
}));
const update = vi.mocked(useDesktopUpdate);
const updater = (projection = {}) => ({
  projection: { ...idleUpdateProjection(), ...projection },
  attention: false,
  working: false,
  check: vi.fn(),
  install: vi.fn(),
});

const app = (
  toolId: ToolConnection["toolId"],
  extra: Partial<ToolConnection> = {},
): ToolConnection => ({
  toolId,
  state: "connected",
  modelId: "m",
  lineId: "",
  billingGroup: "",
  updatedAtEpochMs: 0,
  restoreMode: "original",
  requiresBackground: false,
  reasonCode: "",
  ...extra,
});
const reply = (
  extra: Partial<ConnectionResponse> = {},
): ConnectionResponse => ({
  requestId: "r",
  schemaVersion: 2,
  status: "restored",
  connections: [],
  reasonCode: "",
  ...extra,
});
const idleCheck: Checkup = { running: false, report: null, run: vi.fn() };

type Props = Parameters<typeof Settings>[0];
const show = (props: Partial<Props> = {}) => {
  const all: Props = {
    open: true,
    who: "gpt",
    reach: "ok",
    host: "a.example",
    viaKey: false,
    connections: [],
    restoring: null,
    appName: (id) => `应用:${id}`,
    checkup: idleCheck,
    onConnect: vi.fn(),
    onLogout: vi.fn(async () => true),
    onRestore: vi.fn(async () => reply()),
    onRepair: vi.fn(),
    onJoin: vi.fn(),
    onDiagnose: vi.fn(async () => ""),
    onClose: vi.fn(),
    ...props,
  };
  return { ...render(<Settings {...all} />), props: all };
};
const says = () => screen.getByTestId("kaifan-settings-says");
/** 她是一个字一个字说的，等她说到这一句。 */
const said = (text: string) =>
  waitFor(() => expect(says()).toHaveTextContent(text), { timeout: 8000 });

beforeEach(() => {
  localStorage.clear();
  update.mockReturnValue(
    updater({ phase: "current", currentVersion: "0.6.0" }),
  );
});

describe("Settings", () => {
  it("说清连的是哪个站、怎么连的，能换站点", () => {
    const { props } = show({ viaKey: true });
    const row = screen.getByTestId("kaifan-settings-station");
    expect(row).toHaveTextContent("a.example");
    expect(row).toHaveTextContent("粘贴密钥连的");
    fireEvent.click(screen.getByText("换站点"));
    expect(props.onConnect).toHaveBeenCalled();
  });

  it("没连站点：只给连接站点，不给退出和体检", () => {
    show({ reach: "out", host: null });
    expect(screen.getByTestId("kaifan-settings-station")).toHaveTextContent(
      "还没连站点",
    );
    expect(screen.queryByTestId("kaifan-settings-logout")).toBeNull();
    expect(screen.queryByTestId("kaifan-settings-check")).toBeNull();
  });

  it("退出登录先问一句，说清后果，点了确定才退", async () => {
    const { props } = show();
    fireEvent.click(screen.getByTestId("kaifan-settings-logout"));
    expect(props.onLogout).not.toHaveBeenCalled();
    await said("接好的应用我不会去动");
    await act(async () => {
      fireEvent.click(screen.getByTestId("kaifan-settings-logout-yes"));
    });
    expect(props.onLogout).toHaveBeenCalledTimes(1);
    await said("退好啦");
  });

  it("退出问了之后点算了，什么都不做", () => {
    const { props } = show();
    fireEvent.click(screen.getByTestId("kaifan-settings-logout"));
    fireEvent.click(screen.getByText("算了"));
    expect(props.onLogout).not.toHaveBeenCalled();
    expect(screen.getByTestId("kaifan-settings-logout")).toBeInTheDocument();
  });

  it("没退出成会说出来", async () => {
    show({ onLogout: vi.fn(async () => false) });
    fireEvent.click(screen.getByTestId("kaifan-settings-logout"));
    await act(async () => {
      fireEvent.click(screen.getByTestId("kaifan-settings-logout-yes"));
    });
    await said("刚才没退成");
  });

  it("声音开关记在本机", () => {
    show();
    const toggle = screen.getByTestId("kaifan-settings-sound");
    expect(toggle).toHaveAttribute("aria-checked", "true");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(isMuted()).toBe(true);
    fireEvent.click(toggle);
    expect(isMuted()).toBe(false);
    setMuted(false);
  });

  describe("开机自动启动", () => {
    const launchSwitch = () =>
      screen.getByTestId("kaifan-settings-login-launch-switch");
    /** 原生侧的假实现：`read` 回现在的状态，`set` 照 `answer` 回。 */
    const native = (
      enabled: boolean | undefined,
      answer?: (wanted: boolean) => unknown,
    ) =>
      vi.mocked(invoke).mockImplementation(async (command, args) => {
        if (command === "app_login_launch_read")
          return enabled === undefined ? undefined : { enabled };
        if (command === "app_login_launch_set") {
          const wanted = (args as { enabled: boolean }).enabled;
          return answer ? answer(wanted) : { enabled: wanted };
        }
        return undefined;
      });

    it("打开设置时问系统现在是开是关，问到之前不让拨", async () => {
      native(true);
      show();
      expect(launchSwitch()).toBeDisabled();
      await waitFor(() =>
        expect(launchSwitch()).toHaveAttribute("aria-checked", "true"),
      );
      expect(launchSwitch()).toBeEnabled();
      expect(invoke).toHaveBeenCalledWith("app_login_launch_read");
    });

    it("问不出来：开关留在关的样子，而且拨不动", async () => {
      native(undefined);
      show();
      await act(async () => {});
      expect(launchSwitch()).toHaveAttribute("aria-checked", "false");
      expect(launchSwitch()).toBeDisabled();
    });

    it("拨开：告诉原生侧，以它回的状态为准，再说一句", async () => {
      native(false);
      show();
      await waitFor(() => expect(launchSwitch()).toBeEnabled());
      await act(async () => {
        fireEvent.click(launchSwitch());
      });
      expect(invoke).toHaveBeenCalledWith("app_login_launch_set", {
        enabled: true,
      });
      expect(launchSwitch()).toHaveAttribute("aria-checked", "true");
      await said("以后开机我自己在后台待命");

      await act(async () => {
        fireEvent.click(launchSwitch());
      });
      expect(invoke).toHaveBeenLastCalledWith("app_login_launch_set", {
        enabled: false,
      });
      expect(launchSwitch()).toHaveAttribute("aria-checked", "false");
      await said("开机不再自动启动");
    });

    it("没拨成：开关不动，说清原因，记一个错误", async () => {
      native(false, () => Promise.reject("login_item_not_installed"));
      show();
      await waitFor(() => expect(launchSwitch()).toBeEnabled());
      await act(async () => {
        fireEvent.click(launchSwitch());
      });
      expect(launchSwitch()).toHaveAttribute("aria-checked", "false");
      await said("先把 YesChoy 拖进「应用程序」文件夹");
      expect(invoke).toHaveBeenCalledWith(
        "diagnostics_fault_record",
        expect.objectContaining({
          fault: expect.objectContaining({
            area: "autostart",
            code: "login_item_not_installed",
          }),
        }),
      );
    });

    it("原生侧说拨了却没变：照它说的画，不当成拨成了", async () => {
      native(false, () => ({ enabled: false }));
      show();
      await waitFor(() => expect(launchSwitch()).toBeEnabled());
      await act(async () => {
        fireEvent.click(launchSwitch());
      });
      expect(launchSwitch()).toHaveAttribute("aria-checked", "false");
      await said("这个开关没拨成");
    });
  });

  it("外观三档：点哪个就换成哪种，记在本机，也告诉原生侧", async () => {
    show();
    const row = screen.getByTestId("kaifan-settings-theme");
    const pick = (name: string) => within(row).getByRole("button", { name });
    expect(pick("浅色")).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(pick("深色"));
    expect(pick("深色")).toHaveAttribute("aria-pressed", "true");
    expect(pick("浅色")).toHaveAttribute("aria-pressed", "false");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem("kaifan.theme")).toBe("dark");
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("app_ui_theme_set", {
        theme: "dark",
      }),
    );
    // jsdom 里系统外观读出来是深色。
    fireEvent.click(pick("跟随系统"));
    expect(pick("跟随系统")).toHaveAttribute("aria-pressed", "true");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem("kaifan.theme")).toBe("system");
    fireEvent.click(pick("浅色"));
  });

  it("把应用改回原样：先问，再做，做完说结果", async () => {
    const onRestore = vi.fn(async () => reply());
    show({ connections: [app("claude_code")], onRestore });
    const row = screen.getByTestId("kaifan-settings-app-claude_code");
    fireEvent.click(row.querySelector("button")!);
    expect(onRestore).not.toHaveBeenCalled();
    await said("删掉给它的那把密钥");
    await act(async () => {
      fireEvent.click(screen.getByText("确定改回"));
    });
    expect(onRestore).toHaveBeenCalledWith("claude_code");
    await said("改回接入之前的样子了");
  });

  it("粘贴密钥接的应用：改回时不说会删密钥，说清要作废得去站点后台", async () => {
    show({
      connections: [
        app("claude_code", { lineId: "station_key:https://a.example" }),
      ],
    });
    const row = screen.getByTestId("kaifan-settings-app-claude_code");
    fireEvent.click(row.querySelector("button")!);
    await said("我不会去删它");
    expect(screen.getByTestId("kaifan-settings-says")).not.toHaveTextContent(
      "并删掉给它的那把密钥",
    );
  });

  it("体检：应用用的型号没有了，说是哪个应用，按钮带去换人", async () => {
    const gone = show({
      checkup: {
        ...idleCheck,
        report: reportOf({
          online: true,
          probe: { ok: true as const, probe: {} as never },
          status: "signed_in" as const,
          connections: [app("pi")],
          connectionsFailed: false,
          models: [{ id: "other" }],
        }),
      },
    });
    await said("应用:pi 用的型号这个站现在没有了");
    expect(screen.getByTestId("kaifan-settings-report")).toHaveTextContent(
      "1 个应用用的型号没有了",
    );
    fireEvent.click(screen.getByTestId("kaifan-settings-check-act"));
    expect(gone.props.onRepair).toHaveBeenCalledWith("pi");
  });

  it("改回的几种结果各说各的，不都说成功", async () => {
    const cases: [Partial<ConnectionResponse> | Error, string][] = [
      [{ status: "recovery_failed" }, "没改回成"],
      [
        { reasonCode: "local_settings_restored_token_cleanup_pending" },
        "密钥还没删掉",
      ],
      [{ status: "restored_with_changes" }, "你后来自己改的那些我没动"],
      [new Error("busy"), "这次没改成"],
    ];
    for (const [result, text] of cases) {
      const onRestore = vi.fn(async () => {
        if (result instanceof Error) throw result;
        return reply(result);
      });
      const view = show({ connections: [app("pi")], onRestore });
      fireEvent.click(
        screen.getByTestId("kaifan-settings-app-pi").querySelector("button")!,
      );
      await act(async () => {
        fireEvent.click(screen.getByText("确定改回"));
      });
      await said(text);
      view.unmount();
    }
  });

  it("没改回成：话下面给错误码，并记进日志，复制得到给开发看的那几行", async () => {
    vi.mocked(invoke).mockImplementation(async (command: string) =>
      command === "diagnostics_fault_record"
        ? [
            {
              atEpochMs: 1,
              level: "warn",
              text: "restore files failed tool=pi",
            },
          ]
        : undefined,
    );
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    show({
      connections: [app("pi")],
      onRestore: vi.fn(async () =>
        reply({
          status: "recovery_failed",
          reasonCode: "configuration_rollback_failed",
        }),
      ),
    });
    fireEvent.click(
      screen.getByTestId("kaifan-settings-app-pi").querySelector("button")!,
    );
    await act(async () => {
      fireEvent.click(screen.getByText("确定改回"));
    });
    expect(await screen.findByTestId("kaifan-fault")).toHaveTextContent(
      "configuration_rollback_failed",
    );
    expect(invoke).toHaveBeenCalledWith("diagnostics_fault_record", {
      fault: {
        area: "restore",
        code: "configuration_rollback_failed",
        status: "recovery_failed",
        tool: "pi",
      },
    });
    fireEvent.click(screen.getByTestId("kaifan-fault-copy"));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    const text = writeText.mock.calls[0][0];
    expect(text).toContain("restore pi");
    expect(text).toContain("recovery_failed/configuration_rollback_failed");
    expect(text).toContain("WARN restore files failed tool=pi");
  });

  it("旧版本接的应用说的是撤掉，并说明原设置没存下来", async () => {
    show({
      connections: [app("codex_desktop", { restoreMode: "remove_yeschoy" })],
    });
    fireEvent.click(screen.getByText("撤掉接入"));
    await said("原来的设置没存下来");
  });

  it("没接过、或者没东西可改回的应用不列出来", () => {
    show({
      connections: [
        app("pi", { state: "not_connected" }),
        app("opencode", { restoreMode: "none" }),
      ],
    });
    expect(screen.queryByTestId("kaifan-settings-app-pi")).toBeNull();
    expect(screen.queryByTestId("kaifan-settings-app-opencode")).toBeNull();
  });

  it("接好的应用装了多个模型时，列表里写清默认模型与总个数", () => {
    show({
      connections: [
        app("codex_desktop", {
          modelId: "claude-sonnet-4-5-20250929",
          models: [
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
            { modelId: "deepseek-v4", billingGroup: "default" },
            { modelId: "gpt-5", billingGroup: "default" },
          ],
        }),
      ],
    });
    const row = screen.getByTestId("kaifan-settings-app-codex_desktop");
    expect(row).toHaveTextContent("Claude Sonnet 4.5 等 3 个模型");
  });

  it("体检：点一下开始，查的时候按钮不能再点", () => {
    const run = vi.fn();
    const view = show({ checkup: { running: false, report: null, run } });
    fireEvent.click(screen.getByTestId("kaifan-settings-check"));
    expect(run).toHaveBeenCalledTimes(1);
    view.unmount();
    show({ checkup: { running: true, report: null, run } });
    expect(screen.getByTestId("kaifan-settings-check")).toBeDisabled();
    expect(screen.queryByTestId("kaifan-settings-report")).toBeNull();
  });

  it("体检说出是哪一环的问题，并给对应的按钮", async () => {
    const base = {
      online: true,
      probe: { ok: true as const, probe: {} as never },
      status: "signed_in" as const,
      connections: [app("claude_code")],
      connectionsFailed: false,
    };
    const expired = show({
      checkup: {
        ...idleCheck,
        report: reportOf({ ...base, status: "session_expired" }),
      },
    });
    await said("登录失效了");
    fireEvent.click(screen.getByTestId("kaifan-settings-check-act"));
    expect(expired.props.onConnect).toHaveBeenCalled();
    expired.unmount();

    const broken = show({
      checkup: {
        ...idleCheck,
        report: reportOf({
          ...base,
          connections: [app("pi", { state: "changed" })],
        }),
      },
    });
    await said("应用:pi 的设置要修一下");
    expect(screen.getByTestId("kaifan-settings-check-act")).toHaveTextContent(
      "去修 应用:pi",
    );
    fireEvent.click(screen.getByTestId("kaifan-settings-check-act"));
    expect(broken.props.onRepair).toHaveBeenCalledWith("pi");
    broken.unmount();

    const down = show({
      checkup: {
        ...idleCheck,
        report: reportOf({
          ...base,
          probe: { ok: false, reason: "timeout" },
        }),
      },
    });
    await said("a.example 连不上");
    expect(screen.getByTestId("kaifan-settings-report")).toHaveTextContent(
      "站点通了才能看",
    );
    fireEvent.click(screen.getByTestId("kaifan-settings-check-act"));
    expect(down.props.checkup.run).toHaveBeenCalled();
    down.unmount();

    show({ checkup: { ...idleCheck, report: reportOf(base) } });
    await said("都妥妥的");
    expect(screen.queryByTestId("kaifan-settings-check-act")).toBeNull();
  });

  it("有的应用没读到：不说都没问题", async () => {
    show({
      checkup: {
        ...idleCheck,
        report: reportOf({
          online: true,
          probe: { ok: true, probe: {} as never },
          status: "signed_in",
          connections: [
            app("claude_code"),
            app("pi", { state: "unavailable" }),
          ],
          connectionsFailed: false,
        }),
      },
    });
    await said("有应用的情况这次没读到");
    expect(screen.getByTestId("kaifan-settings-report")).toHaveTextContent(
      "1 个应用接好了，还有的这次没读到",
    );
  });

  it("体检查出登录失效、首页变成没连站点：结果和重新连接还在", async () => {
    const { props } = show({
      reach: "out",
      host: null,
      checkup: {
        ...idleCheck,
        report: reportOf({
          online: true,
          probe: { ok: true, probe: {} as never },
          status: "session_expired",
          connections: [],
          connectionsFailed: false,
        }),
      },
    });
    await said("登录失效了");
    expect(screen.getByTestId("kaifan-settings-report")).toHaveTextContent(
      "登录失效了",
    );
    fireEvent.click(screen.getByTestId("kaifan-settings-check-act"));
    expect(props.onConnect).toHaveBeenCalled();
  });

  it("体检结果下面不再单独复制，指去「关于」里的诊断信息", async () => {
    show({
      checkup: {
        ...idleCheck,
        report: reportOf({
          online: true,
          probe: { ok: true as const, probe: {} as never },
          status: "signed_in",
          connections: [app("pi")],
          connectionsFailed: false,
        }),
      },
    });
    expect(screen.queryByTestId("kaifan-settings-check-copy")).toBeNull();
    expect(
      screen.getByText(/到下面「关于」里复制诊断信息/),
    ).toBeInTheDocument();
  });

  it("诊断信息：点一下当场收集并复制；复制不上就展开全文让人自己选", async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    const onDiagnose = vi.fn(async () => "YesChoy diagnostics · test");
    show({ reach: "out", onDiagnose });
    const row = screen.getByTestId("kaifan-settings-diag");
    expect(row).toHaveTextContent("不含密钥、网址和账户");
    fireEvent.click(screen.getByTestId("kaifan-settings-diag-copy"));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("YesChoy diagnostics · test"),
    );
    expect(await within(row).findByText(/已复制/)).toBeInTheDocument();
    expect(screen.getByTestId("kaifan-settings-diag-text")).toHaveTextContent(
      "YesChoy diagnostics · test",
    );

    writeText.mockRejectedValueOnce(new Error("denied"));
    fireEvent.click(screen.getByTestId("kaifan-settings-diag-copy"));
    expect(await within(row).findByText(/没复制上/)).toBeInTheDocument();
    expect(
      screen.getByTestId("kaifan-settings-diag-text").closest("details"),
    ).toHaveAttribute("open");
    expect(onDiagnose).toHaveBeenCalledTimes(2);
  });

  it("诊断信息：复制之前可以先展开看，只收集不复制", async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    const onDiagnose = vi.fn(async () => "apps none");
    show({ onDiagnose });
    const details = screen
      .getByText("看看复制了什么")
      .closest("details") as HTMLDetailsElement;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    expect(
      await screen.findByTestId("kaifan-settings-diag-text"),
    ).toHaveTextContent("apps none");
    expect(writeText).not.toHaveBeenCalled();
  });

  it("不再展示冗长的隐私与安全说明；退出客户端交给那一问去办", () => {
    const asked = vi.fn();
    window.addEventListener("kaifan:open-exit-choice", asked);
    show();
    expect(screen.queryByTestId("kaifan-settings-privacy")).toBeNull();
    fireEvent.click(
      within(screen.getByTestId("kaifan-settings-quit")).getByRole("button"),
    );
    expect(asked).toHaveBeenCalledOnce();
    window.removeEventListener("kaifan:open-exit-choice", asked);
  });

  it("更新：有新版本给安装，查不到给再试和官网下载", () => {
    const ready = updater({
      phase: "available",
      currentVersion: "0.6.0",
      availableVersion: "0.7.0",
    });
    update.mockReturnValue(ready);
    const view = show();
    const row = screen.getByTestId("kaifan-settings-update");
    expect(row).toHaveTextContent("版本 0.6.0");
    expect(row).toHaveTextContent("有新版本 0.7.0");
    fireEvent.click(screen.getByText("安装并重启"));
    expect(ready.install).toHaveBeenCalled();
    view.unmount();

    const stuck = updater({ phase: "unavailable" });
    update.mockReturnValue(stuck);
    show();
    expect(screen.getByTestId("kaifan-settings-update")).toHaveTextContent(
      "版本看不到",
    );
    fireEvent.click(screen.getByText("再试一次"));
    expect(stuck.check).toHaveBeenCalled();
    expect(screen.getByText("去官网下载最新版")).toHaveAttribute("href");
  });

  it("没配更新地址的版本：不说「这次没查到」，直接让人去官网", () => {
    update.mockReturnValue(
      updater({ phase: "unavailable", reasonCode: "updater_not_configured" }),
    );
    show();
    const row = screen.getByTestId("kaifan-settings-update");
    expect(row).toHaveTextContent("这个版本不会自己更新");
    expect(row).not.toHaveTextContent("这次没查到");
    expect(screen.getByText("检查更新")).toBeDisabled();
    expect(screen.getByText("去官网下载最新版")).toHaveAttribute("href");
  });

  it("下载时显示进度", () => {
    update.mockReturnValue(
      updater({ phase: "downloading", downloadedBytes: 30, totalBytes: 120 }),
    );
    show();
    expect(screen.getByTestId("kaifan-settings-update")).toHaveTextContent(
      "25%",
    );
  });
});
