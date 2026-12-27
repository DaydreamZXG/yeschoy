import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { listen } from "@tauri-apps/api/event";
import type { ProviderPreset } from "../../domain/station/providers";
import {
  clearManualLocation,
  pickManualLocation,
} from "../../domain/installation/manualLocationApi";
import type { AccountModel } from "../../domain/account/session";
import {
  ACTIVATION_PROGRESS_EVENT,
  activateDesktopTool,
  cancelDesktopToolActivation,
  scanActivationTargets,
  type ActivationTarget,
  type ActivationTargetScan,
  type ToolActivationProjection,
} from "../../domain/configuration/activation";
import type { ToolConnection } from "../../domain/configuration/connections";
import {
  installationAction,
  type InstallationProgress,
} from "../../domain/installation/api";
import type { CardPicks } from "../../domain/configuration/cardInfo";
import { Join } from "./Join";
import { installOutcome } from "./joinOutcome";
import { Reveal } from "../reveal/Reveal";

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => undefined),
}));
vi.mock("../../domain/configuration/activation", async (original) => ({
  ...(await original<typeof import("../../domain/configuration/activation")>()),
  scanActivationTargets: vi.fn(),
  activateDesktopTool: vi.fn(),
  cancelDesktopToolActivation: vi.fn(),
}));
vi.mock("../../domain/installation/api", async (original) => ({
  ...(await original<typeof import("../../domain/installation/api")>()),
  installationAction: vi.fn(),
}));
// 关掉打字机和声音：这里只看流程。
vi.mock("../../domain/installation/manualLocationApi", () => ({
  pickManualLocation: vi.fn(),
  clearManualLocation: vi.fn(),
}));
vi.mock("../../platform/sound/sound", async (original) => ({
  ...(await original<typeof import("../../platform/sound/sound")>()),
  prefersCalm: () => true,
}));

const scan = vi.mocked(scanActivationTargets);
const activate = vi.mocked(activateDesktopTool);
const cancel = vi.mocked(cancelDesktopToolActivation);
const installer = vi.mocked(installationAction);
const pointOut = vi.mocked(pickManualLocation);

/** 后端报回来的安装进度。 */
const installing = (
  patch: Partial<InstallationProgress> = {},
): InstallationProgress => ({
  schemaVersion: 2,
  requestId: "i",
  toolId: "claude_code",
  jobId: "job-1",
  mode: "automatic",
  phase: "downloading",
  downloadedBytes: 0,
  totalBytes: 0,
  canCancel: true,
  reasonCode: "none",
  source: "official",
  platform: "macos",
  architecture: "arm64",
  disposition: "none",
  installationId: "",
  ...patch,
});
/** 电脑上没有 Claude Code；`mode` 是后端说它能不能由客户端自己装。 */
const absentClaudeCode = (
  onStart: () => InstallationProgress,
  mode: InstallationProgress["mode"] = "automatic",
) =>
  installer.mockImplementation(async (toolId, action) => {
    if (action === "start") return onStart();
    return installing({ toolId, jobId: "", phase: "idle", mode });
  });

const model = (id: string): AccountModel => ({
  id,
  description: "",
  billingMode: "ratio",
  pricingAvailable: false,
  officialInputCnyPerMillion: "",
  officialOutputCnyPerMillion: "",
  actualInputCnyPerMillion: "",
  actualOutputCnyPerMillion: "",
  billing: null,
});
const MODELS = [
  model("claude-sonnet-4-5-20250929"),
  model("deepseek-v4"),
  model("deepseek-v4-flash"),
  model("gpt-image-2"),
];

const target = (
  toolId: ActivationTarget["toolId"],
  patch: Partial<ActivationTarget> = {},
): ActivationTarget =>
  ({
    toolId,
    displayName: toolId,
    surface: "",
    manualLocation: "none",
    status: "available",
    installations: [
      {
        installationId: `${toolId}-1`,
        label: "安装 1",
        version: "1.0",
        supported: true,
        recommended: true,
      },
    ],
    ...patch,
  }) as ActivationTarget;

const found = (targets: ActivationTarget[]) =>
  scan.mockResolvedValue({
    requestId: "scan",
    schemaVersion: 1,
    platform: "macos",
    targets,
  } as Awaited<ReturnType<typeof scanActivationTargets>>);

const answer = (status: string, reasonCode: string) =>
  activate.mockImplementationOnce(
    async (input) =>
      ({
        requestId: "r",
        schemaVersion: 5,
        toolId: input.toolId,
        modelId: input.modelId,
        billingGroup: input.billingGroup,
        status,
        reasonCode,
        models: input.models,
        skipped: [],
      }) as unknown as ToolActivationProjection,
  );

function setup(patch: Partial<Parameters<typeof Join>[0]> = {}) {
  const props = {
    open: true,
    lineId: "mainland_optimized" as const,
    models: MODELS,
    current: "cla" as const,
    connections: [] as ToolConnection[],
    picks: { model: {}, plan: {} } as CardPicks,
    onClose: vi.fn(),
    onJoined: vi.fn(),
    onReconnect: vi.fn(),
    onUndo: vi.fn(),
    onSettled: vi.fn(),
    ...patch,
  };
  render(<Join {...props} />);
  return props;
}
// 接好的应用上这个按钮写的是「重新接一次」「换成某某」，所以不按字找。
const go = () => screen.getByTestId("kaifan-join-go");
const says = () => screen.getByTestId("kaifan-join-says").textContent;
const ready = () => waitFor(() => expect(go()).toBeEnabled());

beforeEach(() => {
  vi.clearAllMocks();
  // 默认问不到安装能力：没装的应用只能带用户去装。
  installer.mockRejectedValue(new Error("unavailable"));
  found([target("claude_desktop"), target("codex_desktop")]);
});

describe("接入：选应用、选人、点一下", () => {
  it("默认让首页那位去；站上没有的人不摆出来；画图的型号不算", async () => {
    setup();
    await ready();
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "橘子 去 Claude Desktop 干活",
    );
    expect(go()).toHaveTextContent("一键接入 2 个模型");
    expect(screen.queryByRole("button", { name: /小星/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /阿青/ })).toBeNull();
    expect(screen.getByRole("button", { name: /橘子 CLAUDE/ })).toBeEnabled();
    expect(screen.getByRole("button", { name: /小鲸/ })).toBeEnabled();
  });

  it("点击弹窗外侧空白遮罩默认退出，点面板内部或接入执行中不关闭", async () => {
    const props = setup();
    await ready();
    const sheet = screen.getByTestId("kaifan-join");
    const dialog = screen.getByRole("dialog");

    fireEvent.mouseDown(dialog);
    fireEvent.click(dialog);
    expect(props.onClose).not.toHaveBeenCalled();

    // 在面板内按下、拖到外侧松手时不误关
    fireEvent.mouseDown(dialog);
    fireEvent.click(sheet);
    expect(props.onClose).not.toHaveBeenCalled();

    // 直接点外侧遮罩退出
    fireEvent.mouseDown(sheet);
    fireEvent.click(sheet);
    expect(props.onClose).toHaveBeenCalledTimes(1);

    // 正在接入时不误关
    activate.mockImplementationOnce(() => new Promise(() => undefined));
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("正在帮你把"));
    fireEvent.mouseDown(sheet);
    fireEvent.click(sheet);
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  it("点一下就把选好的应用、型号和位置交给后端，成了就登场", async () => {
    const props = setup();
    await ready();
    fireEvent.click(screen.getByRole("button", { name: /Codex/ }));
    // 多模型应用默认已带齐各家热门；取消橘子后，小鲸自动顶替为主用。
    fireEvent.click(screen.getByRole("button", { name: /橘子 CLAUDE/ }));
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      lineId: "mainland_optimized",
      toolId: "codex_desktop",
      modelId: "deepseek-v4-flash",
      installationId: "codex_desktop-1",
      billingGroup: "default",
      models: [{ modelId: "deepseek-v4-flash", billingGroup: "default" }],
    });
    expect(props.onJoined).toHaveBeenCalledWith({
      toolId: "codex_desktop",
      who: "ds",
      modelId: "deepseek-v4-flash",
      opened: true,
      terminal: false,
      skipped: [],
      why: undefined,
    });
    expect(props.onSettled).toHaveBeenCalled();
  });

  it("挑中的那一份是命令行版（Codex 只装了命令行）：登场时知道开的是终端", async () => {
    found([
      target("codex_desktop", {
        installations: [
          {
            installationId: "cli",
            label: "命令行",
            version: "",
            supported: true,
            recommended: true,
            terminal: true,
          },
        ],
      }),
    ]);
    const props = setup({ initialApp: "codex_desktop" });
    await ready();
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() =>
      expect(props.onJoined).toHaveBeenCalledWith(
        expect.objectContaining({ toolId: "codex_desktop", terminal: true }),
      ),
    );
  });

  it("一个人有好几个型号时可以换", async () => {
    found([target("cline")]);
    setup({ initialApp: "cline", current: "ds" });
    await ready();
    fireEvent.change(screen.getByLabelText("型号"), {
      target: { value: "deepseek-v4" },
    });
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0].modelId).toBe("deepseek-v4");
  });

  it("接过的应用：沿用原来的型号，名单里别的模型照旧留着", async () => {
    setup({
      current: "ds",
      initialApp: "codex_desktop",
      connections: [
        {
          toolId: "codex_desktop",
          state: "connected",
          modelId: "deepseek-v4",
          lineId: "mainland_optimized",
          billingGroup: "default",
          updatedAtEpochMs: 1,
          restoreMode: "original",
          requiresBackground: false,
          reasonCode: "",
          models: [
            { modelId: "deepseek-v4", billingGroup: "default" },
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
            { modelId: "gone-model", billingGroup: "default" },
          ],
        },
      ],
    });
    await ready();
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      toolId: "codex_desktop",
      modelId: "deepseek-v4",
      models: [
        { modelId: "deepseek-v4", billingGroup: "default" },
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
      ],
    });
  });

  it("存过的分组原样沿用：把名单里的另一个型号换成默认时，不替用户换分组", async () => {
    setup({
      current: "cla",
      initialApp: "codex_desktop",
      connections: [
        {
          toolId: "codex_desktop",
          state: "connected",
          modelId: "deepseek-v4",
          lineId: "mainland_optimized",
          billingGroup: "vip",
          updatedAtEpochMs: 1,
          restoreMode: "original",
          requiresBackground: false,
          reasonCode: "",
          models: [
            { modelId: "deepseek-v4", billingGroup: "vip" },
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "cheap" },
          ],
        },
      ],
    });
    await ready();
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "cheap",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "cheap" },
        { modelId: "deepseek-v4", billingGroup: "vip" },
      ],
    });
  });

  const priced = (id: string, groups: string[]): AccountModel => ({
    ...model(id),
    billing: {
      groups: groups.map((group) => ({
        id: group,
        description: "",
        ratio: null,
      })),
      baseInputUsd: null,
      baseOutputUsd: null,
    } as AccountModel["billing"],
  });
  const savedOn = (billingGroup: string): ToolConnection[] => [
    {
      toolId: "codex_desktop",
      state: "connected",
      modelId: "claude-sonnet-4-5-20250929",
      lineId: "mainland_optimized",
      billingGroup,
      updatedAtEpochMs: 1,
      restoreMode: "original",
      requiresBackground: false,
      reasonCode: "",
    },
  ];

  const alongBox = () => screen.getByTestId("kaifan-join-along");

  it("一次带上好几个型号，按角色（模型厂商）用胶囊分段按钮统一挑价格方案且不渲染多余角色筛选排", async () => {
    const props = setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "promo"]),
        priced("deepseek-v4", ["default", "promo"]),
        priced("deepseek-v4-flash", ["default"]),
        priced("deepseek-r1", ["default", "promo"]),
      ],
    });
    await ready();
    // 多模型应用默认选中「一键带齐各家热门」：两家各带 1 个热门型号，下方多模型区直接展示。
    expect(
      screen.getByTestId("kaifan-join-preset-recommended"),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 2 个",
    );
    fireEvent.click(screen.getByTestId("kaifan-join-strategy-value"));
    // 点小鲸的「全选」按钮，把小鲸分组内全部 3 个模型都带上。
    fireEvent.click(screen.getByTestId("kaifan-join-role-toggle-ds"));
    expect(screen.getByRole("button", { name: /橘子 CLAUDE/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(
      screen.getByRole("button", { name: /小鲸 DEEPSEEK/ }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("kaifan-join-along-count")).toHaveTextContent(
      "另带 3 个型号",
    );
    expect(go()).toHaveTextContent("一键接入 4 个模型");
    expect(within(alongBox()).queryAllByRole("tab")).toHaveLength(0);
    // 4 个以内分组直接用精致胶囊分段按钮展示，不再出现原生下拉框。
    expect(within(alongBox()).queryAllByRole("combobox")).toHaveLength(0);
    // 橘子（默认型号那家）一行、小鲸一行。
    expect(within(alongBox()).getAllByRole("radiogroup")).toHaveLength(2);
    // 默认按厂商折叠，不直接铺满具体型号复选框；需要细选时点「挑型号」再展开。
    expect(within(alongBox()).queryAllByRole("checkbox")).toHaveLength(0);
    expect(screen.getByTestId("kaifan-join-role-expand-ds")).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    // 用角色胶囊分段按钮一键把小鲸整个分组切到 promo，已自动注入的型号同步切换。
    fireEvent.click(screen.getByTestId("kaifan-join-role-plan-ds-promo"));
    expect(screen.getByTestId("kaifan-join-along-count")).toHaveTextContent(
      "另带 3 个型号",
    );
    expect(go()).toHaveTextContent("一键接入 4 个模型");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "default",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
        { modelId: "deepseek-v4", billingGroup: "promo" },
        { modelId: "deepseek-v4-flash", billingGroup: "default" },
        { modelId: "deepseek-r1", billingGroup: "promo" },
      ],
    });
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(props.onJoined).toHaveBeenCalledWith(
      expect.objectContaining({
        modelId: "claude-sonnet-4-5-20250929",
        models: [
          "claude-sonnet-4-5-20250929",
          "deepseek-v4",
          "deepseek-v4-flash",
          "deepseek-r1",
        ],
      }),
    );
  });

  // 站点的 default 分组在这里是最贵的那档，但选路策略不挑它，只在 budget / standard /
  // premium 三档里挑：算上它的话性价比优先会挑到 premium、质量优先会挑到 default。
  const tiered = (id: string): AccountModel => ({
    ...model(id),
    billing: {
      groups: [
        { id: "default", description: "", ratio: 1.8 },
        { id: "budget", description: "", ratio: 0.2 },
        { id: "standard", description: "", ratio: 0.6 },
        { id: "premium", description: "", ratio: 1.2 },
      ],
      baseInputUsd: null,
      baseOutputUsd: null,
    } as AccountModel["billing"],
  });
  const strategyPill = (mode: "cheap" | "value" | "quality") =>
    screen.getByTestId(`kaifan-join-strategy-${mode}`);

  it("选路策略：默认质量优先选最高价，低价优先全选最低价，性价比优先全选中间档", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        tiered("claude-sonnet-4-5-20250929"),
        tiered("deepseek-v4"),
        tiered("gpt-5"),
      ],
    });
    await ready();
    // 没点过策略：质量优先与「一键带齐各家热门」默认亮着，默认与附带模型全部走
    // 除标准分组外最高价的 premium
    expect(strategyPill("quality")).toHaveAttribute("aria-pressed", "true");
    expect(strategyPill("cheap")).toHaveAttribute("aria-pressed", "false");
    expect(strategyPill("value")).toHaveAttribute("aria-pressed", "false");
    expect(
      screen.getByTestId("kaifan-join-preset-recommended"),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-premium"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-premium"),
    ).toHaveAttribute("aria-checked", "true");

    // 低价优先：全部切到最低价 budget
    fireEvent.click(strategyPill("cheap"));
    expect(strategyPill("cheap")).toHaveAttribute("aria-pressed", "true");
    expect(strategyPill("quality")).toHaveAttribute("aria-pressed", "false");
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-budget"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-budget"),
    ).toHaveAttribute("aria-checked", "true");

    // 性价比优先：全部切到中间档 standard
    fireEvent.click(strategyPill("value"));
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-standard"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-standard"),
    ).toHaveAttribute("aria-checked", "true");

    // 点回质量优先：全部回到除标准分组外最高价的 premium
    fireEvent.click(strategyPill("quality"));
    expect(strategyPill("quality")).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-premium"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-premium"),
    ).toHaveAttribute("aria-checked", "true");

    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "premium",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "premium" },
        { modelId: "deepseek-v4", billingGroup: "premium" },
        { modelId: "gpt-5", billingGroup: "premium" },
      ],
    });
  });

  it("没点过策略就接入：按默认的质量优先，各型号走除标准分组外最高价的一档", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [tiered("claude-sonnet-4-5-20250929"), tiered("deepseek-v4")],
    });
    await ready();
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "premium",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "premium" },
        { modelId: "deepseek-v4", billingGroup: "premium" },
      ],
    });
  });

  it("默认的质量优先不替用户换存过的方案（标准分组除外）；亲手点了策略才全换", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        tiered("claude-sonnet-4-5-20250929"),
        tiered("deepseek-v4"),
        tiered("gpt-5"),
      ],
      connections: [
        {
          ...savedOn("budget")[0],
          models: [
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "budget" },
            { modelId: "deepseek-v4", billingGroup: "default" },
          ],
        },
      ],
    });
    await ready();
    // 质量优先默认亮着：存过的 budget 原样沿用，存过的标准分组不算数，按质量优先换成 premium。
    expect(strategyPill("quality")).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-budget"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-premium"),
    ).toHaveAttribute("aria-checked", "true");
    // 默认自动补齐的新厂商型号没存过方案：按默认策略走 premium。
    expect(
      screen.getByTestId("kaifan-join-role-plan-gpt-premium"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-budget"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-premium"),
    ).toHaveAttribute("aria-checked", "true");

    // 亲手点一下质量优先：存过的也一起换到 premium。
    fireEvent.click(strategyPill("quality"));
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-premium"),
    ).toHaveAttribute("aria-checked", "true");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "premium",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "premium" },
        { modelId: "deepseek-v4", billingGroup: "premium" },
        { modelId: "gpt-5", billingGroup: "premium" },
      ],
    });
  });

  it("一键带齐各家热门 / 全部带上 / 只留默认，同学卡片同步显示附带数量角标", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default"]),
        priced("gpt-5", ["default"]),
        priced("deepseek-v4", ["default"]),
        priced("deepseek-v4-flash", ["default"]),
      ],
    });
    await ready();
    // 第 2 步标题行只保留「一键带齐各家热门」和「全部带上」两个快捷按钮（不渲染「只留默认」）。
    expect(screen.queryByTestId("kaifan-join-preset-clear")).toBeNull();
    // 多模型应用打开即默认选中「一键带齐各家热门」：每位其他同学各挑 1 个推荐型号并展开下方已选厂商
    expect(
      screen.getByTestId("kaifan-join-preset-recommended"),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 3 个",
    );
    expect(screen.getByTestId("kaifan-join-card-extra-gpt")).toHaveTextContent(
      "+1",
    );
    expect(screen.getByTestId("kaifan-join-card-extra-ds")).toHaveTextContent(
      "+1",
    );
    // 点「全部带上」：把剩下的型号也全勾选上
    fireEvent.click(screen.getByTestId("kaifan-join-preset-all"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 4 个",
    );
    expect(screen.getByTestId("kaifan-join-card-extra-ds")).toHaveTextContent(
      "+2",
    );
    // 再点回「一键带齐各家热门」：回到各家 1 个推荐型号（共 3 个）
    fireEvent.click(screen.getByTestId("kaifan-join-preset-recommended"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 3 个",
    );
    expect(screen.queryByTestId("kaifan-join-preset-clear")).toBeNull();
  });

  it("点「全部带上」或选好策略厂商后切换顶部应用，已选模型与策略保持不丢", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "promo"]),
        priced("gpt-5", ["default", "promo"]),
        priced("deepseek-v4", ["default", "promo"]),
        priced("deepseek-v4-flash", ["default", "promo"]),
      ],
    });
    await ready();
    fireEvent.click(screen.getByTestId("kaifan-join-strategy-value"));
    fireEvent.click(screen.getByTestId("kaifan-join-preset-all"));
    expect(screen.getByTestId("kaifan-join-preset-all")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 4 个",
    );
    // 切换顶部应用到 Claude Code：策略、「全部带上」和 4 个模型全部保留
    fireEvent.click(screen.getByRole("button", { name: /^Claude Code/ }));
    expect(screen.getByTestId("kaifan-join-strategy-value")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTestId("kaifan-join-preset-all")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 4 个",
    );
    // 再切到单模型应用 Cline（不支持多模型）后再切回 Codex：4 个模型仍然完整保留
    fireEvent.click(screen.getByRole("button", { name: /还有/ }));
    fireEvent.click(screen.getByRole("button", { name: /^Cline/ }));
    expect(screen.queryByTestId("kaifan-join-preset-all")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /^Codex/ }));
    expect(screen.getByTestId("kaifan-join-preset-all")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 4 个",
    );
  });

  it("已选标签条可以一键把附带模型设为默认主用，不丢原主用，也能直接点 × 移除", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "promo"]),
        priced("deepseek-v4", ["default", "promo"]),
      ],
    });
    await ready();
    fireEvent.click(screen.getByTestId("kaifan-join-strategy-value"));
    // 默认已带齐橘子和小鲸（共 2 个）；默认收起型号明细，点开「挑型号」可查看勾选态。
    expect(within(alongBox()).queryAllByRole("checkbox")).toHaveLength(0);
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 2 个",
    );
    fireEvent.click(screen.getByTestId("kaifan-join-role-expand-ds"));
    expect(screen.getByTestId("kaifan-join-role-expand-ds")).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(within(alongBox()).getByRole("checkbox")).toBeChecked();
    // 把 DeepSeek V4 设为默认主用：原主用 Claude Sonnet 4.5 留在附带里
    fireEvent.click(screen.getByLabelText("把 DeepSeek V4 设为默认主用"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 2 个",
    );
    expect(screen.getByTestId("kaifan-join-card-extra-cla")).toHaveTextContent(
      "+1",
    );
    // 从已选条里点 × 取消带上 Claude Sonnet 4.5
    fireEvent.click(screen.getByLabelText("取消带上 Claude Sonnet 4.5"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 1 个",
    );
  });

  it("模型厂商支持多选且分组内模型自动全部注入，下方只展示已选中的厂商，取消勾选后立即隐藏并清空该厂商模型", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "promo"]),
        priced("claude-opus-4-1-20250805", ["default", "promo"]),
        priced("gpt-5", ["default", "promo"]),
        priced("deepseek-v4", ["default", "promo"]),
      ],
    });
    await ready();
    fireEvent.click(screen.getByTestId("kaifan-join-strategy-value"));
    const claCard = screen.getByRole("button", { name: /橘子 CLAUDE/ });
    const gptCard = screen.getByRole("button", { name: /阿青 GPT/ });
    const dsCard = screen.getByRole("button", { name: /小鲸 DEEPSEEK/ });

    // 多模型选择厂商时不展示误导性的单选型号下拉框
    expect(screen.queryByLabelText("型号")).toBeNull();

    // 默认带齐三家各 1 个热门（共 3 个）；取消阿青和小鲸后，只剩橘子，且阿青与小鲸立即隐藏
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 3 个",
    );
    fireEvent.click(gptCard);
    fireEvent.click(dsCard);
    expect(gptCard).toHaveAttribute("aria-pressed", "false");
    expect(dsCard).toHaveAttribute("aria-pressed", "false");
    expect(screen.queryByTestId("kaifan-join-role-expand-gpt")).toBeNull();
    expect(screen.queryByTestId("kaifan-join-role-expand-ds")).toBeNull();
    expect(screen.getByTestId("kaifan-join-role-expand-cla")).toBeVisible();

    // 重新勾选阿青和小鲸：三家全部高亮，各自模型自动注入
    fireEvent.click(gptCard);
    fireEvent.click(dsCard);
    expect(claCard).toHaveAttribute("aria-pressed", "true");
    expect(gptCard).toHaveAttribute("aria-pressed", "true");
    expect(dsCard).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("kaifan-join-role-expand-gpt")).toBeVisible();
    expect(screen.getByTestId("kaifan-join-role-expand-ds")).toBeVisible();
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 3 个",
    );

    // 再点一次小鲸卡片取消选中：小鲸立即隐藏且其模型被移除，剩余橘子(1) + 阿青(1) = 共 2 个
    fireEvent.click(dsCard);
    expect(dsCard).toHaveAttribute("aria-pressed", "false");
    expect(screen.queryByTestId("kaifan-join-role-expand-ds")).toBeNull();
    expect(screen.getByTestId("kaifan-join-role-expand-gpt")).toBeVisible();
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 2 个",
    );
  });

  it("多模型接入后的登场页说清共接入几个模型和附带名单", () => {
    render(
      <Reveal
        joined={{
          toolId: "codex_desktop",
          who: "cla",
          modelId: "claude-sonnet-4-5-20250929",
          models: ["claude-sonnet-4-5-20250929", "deepseek-v4", "gpt-5"],
          opened: true,
          terminal: false,
          skipped: [],
        }}
        opening={false}
        openFailed={false}
        onOpen={vi.fn()}
        onHome={vi.fn()}
      />,
    );
    expect(screen.getByTestId("kaifan-reveal-models")).toHaveTextContent(
      /共装进 3 个模型.*DeepSeek V4.*GPT-5/,
    );
    expect(screen.getByTestId("kaifan-reveal")).toHaveTextContent(
      "本次共接入 3 个模型",
    );
  });

  it("原来名单里的型号默认带着；去掉勾就不再写进去", async () => {
    setup({
      initialApp: "codex_desktop",
      connections: [
        {
          ...savedOn("default")[0],
          models: [
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
            { modelId: "deepseek-v4", billingGroup: "default" },
          ],
        },
      ],
    });
    await ready();
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 2 个",
    );
    fireEvent.click(screen.getByTestId("kaifan-join-role-expand-ds"));
    const boxes = within(alongBox()).getAllByRole("checkbox");
    expect(boxes[0]).toBeChecked();
    expect(boxes[1]).not.toBeChecked();
    fireEvent.click(boxes[0]);
    expect(go()).toHaveTextContent("照这个重新接");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0].models).toEqual([
      { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
    ]);
  });

  it("WorkBuddy 已经接进去的型号也支持取消勾选或点 × 移除", async () => {
    found([target("claude_desktop"), target("workbuddy")]);
    setup({
      initialApp: "workbuddy",
      connections: [
        {
          ...savedOn("default")[0],
          toolId: "workbuddy",
          models: [
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
            { modelId: "deepseek-v4", billingGroup: "default" },
          ],
        },
      ],
    });
    await ready();
    fireEvent.click(screen.getByTestId("kaifan-join-role-expand-ds"));
    const boxes = within(alongBox()).getAllByRole("checkbox");
    expect(boxes[0]).toBeChecked();
    expect(boxes[0]).not.toBeDisabled();
    // 默认主用胶囊也带 ×，点一下即可取消原默认并由下一个型号顶替。
    fireEvent.click(screen.getByLabelText("取消带上 Claude Sonnet 4.5"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 1 个",
    );
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      toolId: "workbuddy",
      modelId: "deepseek-v4",
      models: [{ modelId: "deepseek-v4", billingGroup: "default" }],
    });
  });

  it("原来名单里的型号方案不提供了：换成哪个先摊开给人看", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default"]),
        priced("deepseek-v4", ["default", "promo"]),
      ],
      connections: [
        {
          ...savedOn("default")[0],
          models: [
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
            { modelId: "deepseek-v4", billingGroup: "vip" },
          ],
        },
      ],
    });
    await ready();
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-default"),
    ).toHaveAttribute("aria-checked", "true");
    expect(go()).toHaveTextContent("照这个重新接");
  });

  it("原来名单里的型号只剩一个方案了：也把换成的那个写出来", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default"]),
        priced("deepseek-v4", ["default"]),
      ],
      connections: [
        {
          ...savedOn("default")[0],
          models: [
            { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
            { modelId: "deepseek-v4", billingGroup: "vip" },
          ],
        },
      ],
    });
    await ready();
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-default"),
    ).toHaveAttribute("aria-checked", "true");
  });

  const rated = (id: string, groups: [string, number][]): AccountModel => {
    const item = priced(
      id,
      groups.map(([group]) => group),
    );
    item.billing?.groups.forEach((group, index) => {
      group.ratio = groups[index][1];
    });
    return item;
  };

  it("挑方案时每个方案后面写着省多少", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6.3-astra", [
          ["default", 1],
          ["gpt企业级号池", 0.3],
        ]),
        rated("deepseek-v4", [
          ["default", 1],
          ["promo", 0.35],
        ]),
      ],
    });
    await ready();
    expect(
      screen.getByTestId("kaifan-join-role-plan-gpt-gpt企业级号池"),
    ).toHaveTextContent("gpt企业级号池 · 省 96%");
    expect(
      screen.getByTestId("kaifan-join-role-plan-gpt-default"),
    ).toHaveTextContent(/· 省 85%$/);

    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-promo"),
    ).toHaveTextContent("promo · 省 65%");
    expect(
      screen.getByTestId("kaifan-join-role-plan-ds-default"),
    ).toHaveTextContent(/· 原价$/);
  });

  it("能放好几个型号的应用：上面不摆分组下拉框，点开那一家用胶囊换默认型号的分组", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6.3-astra", [
          ["default", 1],
          ["gpt企业级号池", 0.3],
        ]),
        rated("gpt-5", [
          ["default", 1],
          ["gpt企业级号池", 0.3],
        ]),
      ],
    });
    await ready();
    // 还没点厂商：分组交给选路策略，不摆下拉框。
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /阿青 GPT/ }));
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    fireEvent.click(screen.getByTestId("kaifan-join-role-plan-gpt-default"));
    expect(
      screen.getByTestId("kaifan-join-role-plan-gpt-default"),
    ).toHaveAttribute("aria-checked", "true");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "gpt-6.3-astra",
      billingGroup: "default",
      models: [
        { modelId: "gpt-6.3-astra", billingGroup: "default" },
        { modelId: "gpt-5", billingGroup: "default" },
      ],
    });
  });

  it("默认型号那家只有这一个型号：上面也不摆分组下拉框，点开她就有一行只挑分组的胶囊", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        rated("claude-sonnet-4-5-20250929", [
          ["default", 1],
          ["ccmax", 0.2],
        ]),
        rated("deepseek-v4", [["default", 1]]),
      ],
      connections: savedOn("ccmax"),
    });
    await ready();
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-ccmax"),
    ).toHaveAttribute("aria-checked", "true");
    // 这一行只挑分组：没有别的型号可勾，就不摆「全选」「挑型号」。
    expect(screen.queryByTestId("kaifan-join-role-toggle-cla")).toBeNull();
    expect(screen.queryByTestId("kaifan-join-role-expand-cla")).toBeNull();
    fireEvent.click(screen.getByTestId("kaifan-join-role-plan-cla-default"));
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "default",
    });
  });

  it("已经接过的 Codex，点「一键带齐各家热门」「全部带上」都不会冒出上面的分组下拉框", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [
        rated("claude-sonnet-4-5-20250929", [
          ["default", 1],
          ["ccmax", 0.2],
        ]),
        rated("claude-opus-4-1-20250805", [
          ["default", 1],
          ["ccmax", 0.2],
        ]),
        rated("gpt-5", [
          ["default", 1],
          ["gpt企业级号池", 0.3],
        ]),
        rated("deepseek-v4", [["default", 1]]),
      ],
      connections: savedOn("ccmax"),
    });
    await ready();
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    fireEvent.click(screen.getByTestId("kaifan-join-preset-recommended"));
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    fireEvent.click(screen.getByTestId("kaifan-join-preset-all"));
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    // 默认型号这一家的分组照旧在下面那一行里挑。
    expect(
      screen.getByTestId("kaifan-join-role-plan-cla-ccmax"),
    ).toHaveAttribute("aria-checked", "true");
    expect(screen.getByTestId("kaifan-join-role-plan-gpt")).toBeTruthy();
  });

  it("老连接存的是标准分组：默认的质量优先不沿用它，照样挑除标准分组外最高价的那档", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6.3-astra", [
          ["default", 1],
          ["gpt企业级号池", 0.3],
          ["gpt特价-不降智", 0.2],
        ]),
        rated("gpt-5", [
          ["default", 1],
          ["gpt企业级号池", 0.3],
          ["gpt特价-不降智", 0.2],
        ]),
      ],
      connections: [
        {
          ...savedOn("default")[0],
          modelId: "gpt-6.3-astra",
          models: [{ modelId: "gpt-5", billingGroup: "default" }],
        },
      ],
    });
    await ready();
    expect(screen.getByTestId("kaifan-join-plan")).toHaveTextContent(
      "gpt企业级号池",
    );
    expect(
      screen.getByTestId("kaifan-join-role-plan-gpt-gpt企业级号池"),
    ).toHaveAttribute("aria-checked", "true");
    // 这次亲手点的标准分组照旧算数。
    fireEvent.click(screen.getByTestId("kaifan-join-role-plan-gpt-default"));
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "gpt-6.3-astra",
      billingGroup: "default",
      models: [
        { modelId: "gpt-6.3-astra", billingGroup: "default" },
        { modelId: "gpt-5", billingGroup: "default" },
      ],
    });
  });

  it("名片上存过的标准分组也不粘住：打开、点「一键带齐各家热门」都按质量优先挑", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6.2-astra", [
          ["default", 0.85],
          ["gpt特价-不降智", 0.15],
          ["gpt企业级号池", 0.3],
        ]),
        rated("gpt-6.3-astra", [
          ["default", 0.85],
          ["gpt企业级号池", 0.3],
        ]),
        rated("claude-sonnet-4-5-20250929", [
          ["default", 0.85],
          ["ccmax", 1.35],
        ]),
      ],
      connections: [
        {
          ...savedOn("default")[0],
          modelId: "gpt-6.2-astra",
        },
      ],
      picks: {
        model: { gpt: "gpt-6.2-astra" },
        plan: { "gpt-6.2-astra": "default" },
      },
    });
    await ready();
    expect(screen.getByTestId("kaifan-join-plan")).toHaveTextContent(
      "gpt企业级号池",
    );
    fireEvent.click(screen.getByTestId("kaifan-join-preset-recommended"));
    expect(screen.getByTestId("kaifan-join-plan")).toHaveTextContent(
      "gpt企业级号池",
    );
    expect(
      screen.getByTestId("kaifan-join-role-plan-gpt-gpt企业级号池"),
    ).toHaveAttribute("aria-checked", "true");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "gpt-6.2-astra",
      billingGroup: "gpt企业级号池",
    });
  });

  describe("Opus 5.6 优先，但不为它换分组", () => {
    const claudes = () => [
      rated("claude-fable-5-2", [
        ["default", 0.85],
        ["cc-kiro特惠", 0.16],
        ["ccmax", 1.35],
      ]),
      rated("claude-opus-5-6", [["ccmax", 1.35]]),
    ];

    it("没挑过：质量优先选到的分组里有它，默认就用它", async () => {
      setup({ initialApp: "codex_desktop", current: "cla", models: claudes() });
      await ready();
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "Claude Opus 5.6",
      );
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0]).toMatchObject({
        modelId: "claude-opus-5-6",
        billingGroup: "ccmax",
      });
    });

    it("低价优先选到的分组里没有它：换回分组里有的型号，分组不动", async () => {
      setup({ initialApp: "codex_desktop", current: "cla", models: claudes() });
      await ready();
      fireEvent.click(screen.getByTestId("kaifan-join-strategy-cheap"));
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "Claude Fable 5.2",
      );
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0]).toMatchObject({
        modelId: "claude-fable-5-2",
        billingGroup: "cc-kiro特惠",
      });
    });

    it("名片上挑过别的、已经接过别的：照旧，不抢", async () => {
      setup({
        initialApp: "codex_desktop",
        current: "cla",
        models: claudes(),
        picks: { model: { cla: "claude-fable-5-2" }, plan: {} },
      });
      await ready();
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "Claude Fable 5.2",
      );
      cleanup();
      setup({
        initialApp: "codex_desktop",
        current: "cla",
        models: claudes(),
        connections: [
          { ...savedOn("ccmax")[0], modelId: "claude-fable-5-2", models: [] },
        ],
      });
      await ready();
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "Claude Fable 5.2",
      );
    });

    it("在橘子那一行亲手点了没有它的分组：默认型号换成分组里有的，分组照点的", async () => {
      setup({ initialApp: "codex_desktop", current: "cla", models: claudes() });
      await ready();
      fireEvent.click(screen.getByRole("button", { name: /橘子 CLAUDE/ }));
      fireEvent.click(
        screen.getByTestId("kaifan-join-role-plan-cla-cc-kiro特惠"),
      );
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "Claude Fable 5.2",
      );
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0]).toMatchObject({
        modelId: "claude-fable-5-2",
        billingGroup: "cc-kiro特惠",
      });
    });

    it("「一键带齐各家热门」带上的橘子也照这个规则", async () => {
      setup({
        initialApp: "codex_desktop",
        current: "gpt",
        models: [
          rated("gpt-6.3-astra", [
            ["default", 0.85],
            ["gpt企业级号池", 0.3],
          ]),
          ...claudes(),
        ],
      });
      await ready();
      fireEvent.click(screen.getByTestId("kaifan-join-preset-recommended"));
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0].models).toEqual([
        { modelId: "gpt-6.3-astra", billingGroup: "gpt企业级号池" },
        { modelId: "claude-opus-5-6", billingGroup: "ccmax" },
      ]);
    });

    it("阿青没挑过时默认用 GPT-6.3 Astra，所用分组里没有它时改选分组里有的", async () => {
      const gpts = [
        rated("gpt-6-astra", [
          ["default", 0.85],
          ["gpt优惠池", 0.2],
          ["gpt企业级号池", 0.6],
        ]),
        rated("gpt-6.3-astra", [["gpt企业级号池", 0.6]]),
      ];
      setup({ initialApp: "codex_desktop", current: "gpt", models: gpts });
      await ready();
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "GPT-6.3 Astra",
      );
      fireEvent.click(screen.getByTestId("kaifan-join-strategy-cheap"));
      expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
        "GPT-6 Astra",
      );
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0]).toMatchObject({
        modelId: "gpt-6-astra",
        billingGroup: "gpt优惠池",
      });
    });
  });

  it("只有一个方案：不用挑，但也写出省多少", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [rated("claude-sonnet-4-5-20250929", [["promo", 0.35]])],
    });
    await ready();
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    expect(screen.getByTestId("kaifan-join-saving")).toHaveTextContent(
      "promo · 省 95%",
    );
  });

  it("Cline 一次只认一个型号：不给多选，给出单模型提示", async () => {
    found([target("cline")]);
    setup({ initialApp: "cline" });
    await ready();
    expect(screen.queryByTestId("kaifan-join-along")).toBeNull();
    expect(screen.getByTestId("kaifan-join-single-only")).toHaveTextContent(
      /Cline 每次只支持 1 个模型/,
    );
  });

  it("Pi 只有一把密钥：带上的型号跟她同一个方案，不给另选", async () => {
    found([target("pi")]);
    setup({
      initialApp: "pi",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "promo"]),
        priced("deepseek-v4", ["default", "promo"]),
        priced("deepseek-v4-flash", ["default"]),
      ],
    });
    await ready();
    fireEvent.click(screen.getByTestId("kaifan-join-strategy-value"));
    fireEvent.change(screen.getByTestId("kaifan-join-plan-select"), {
      target: { value: "promo" },
    });
    // 切到 promo 后，自动带上的小鲸只保留 promo 可用的型号；没有 promo 的型号带不上。
    fireEvent.click(screen.getByTestId("kaifan-join-role-expand-ds"));
    const boxes = within(alongBox()).getAllByRole("checkbox");
    expect(boxes).toHaveLength(1);
    expect(boxes[0]).toBeChecked();
    expect(within(alongBox()).queryByRole("combobox")).toBeNull();
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0].models).toEqual([
      { modelId: "claude-sonnet-4-5-20250929", billingGroup: "promo" },
      { modelId: "deepseek-v4", billingGroup: "promo" },
    ]);
  });

  it("存过的方案站点不提供了：不发出去也不自己换，先问；点了头才用新方案", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [priced("claude-sonnet-4-5-20250929", ["default", "promo"])],
      connections: savedOn("vip"),
    });
    await ready();
    fireEvent.click(go());
    await waitFor(() =>
      expect(says()).toMatch(/「vip」.*不提供了.*「标准分组」/),
    );
    expect(activate).not.toHaveBeenCalled();
    answer("ready", "configuration_ready");
    fireEvent.click(
      screen.getByRole("button", { name: "换成「标准分组」接入" }),
    );
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      billingGroup: "default",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
      ],
    });
  });

  it("站点没给存过的方案开通：能再试，也能点头换成另一个方案，不会只剩再试", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [priced("claude-sonnet-4-5-20250929", ["vip", "promo"])],
      connections: savedOn("vip"),
    });
    await ready();
    activate.mockImplementationOnce(
      async (input) =>
        ({
          requestId: "r",
          schemaVersion: 5,
          toolId: input.toolId,
          modelId: input.modelId,
          billingGroup: input.billingGroup,
          status: "server_unavailable",
          reasonCode: "server_unavailable",
          models: input.models,
          skipped: [
            {
              modelId: input.modelId,
              billingGroup: input.billingGroup,
              reasonCode: "server_unavailable",
            },
          ],
        }) as unknown as ToolActivationProjection,
    );
    fireEvent.click(go());
    await waitFor(() => expect(says()).toMatch(/没给.*「vip」开通/));
    expect(activate.mock.calls[0][0]).toMatchObject({ billingGroup: "vip" });
    expect(screen.getByRole("button", { name: "再试一次" })).toBeEnabled();
    answer("ready", "configuration_ready");
    fireEvent.click(screen.getByRole("button", { name: "换成「promo」接入" }));
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(2));
    expect(activate.mock.calls[1][0]).toMatchObject({ billingGroup: "promo" });
  });

  it("型号旁边就能换方案，换了就按它接", async () => {
    setup({
      current: "cla",
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "vip", "promo"]),
      ],
    });
    await ready();
    const plan = screen.getByLabelText("价格方案");
    fireEvent.change(plan, { target: { value: "promo" } });
    expect(plan).toHaveValue("promo");
    expect(screen.getByTestId("kaifan-join-plan")).toHaveTextContent("promo");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({ billingGroup: "promo" });
  });

  it("名片上挑的型号和方案排在存过的前面：那是用户自己定的", async () => {
    setup({
      current: "cla",
      initialApp: "codex_desktop",
      models: [
        priced("claude-sonnet-4-5-20250929", ["default", "vip", "promo"]),
        priced("claude-opus-4-1-20250805", ["default", "promo"]),
      ],
      connections: savedOn("vip"),
      picks: {
        model: { cla: "claude-opus-4-1-20250805" },
        plan: { "claude-opus-4-1-20250805": "promo" },
      },
    });
    await ready();
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "Claude Opus 4.1",
    );
    expect(screen.getByTestId("kaifan-join-plan")).toHaveTextContent("promo");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-opus-4-1-20250805",
      billingGroup: "promo",
    });
  });

  it("名片上挑的方案站点不提供了：不算数，存过的原样沿用", async () => {
    setup({
      current: "cla",
      initialApp: "codex_desktop",
      models: [priced("claude-sonnet-4-5-20250929", ["default", "vip"])],
      connections: savedOn("vip"),
      picks: {
        model: { cla: "gone-model" },
        plan: { "claude-sonnet-4-5-20250929": "停售" },
      },
    });
    await ready();
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "vip",
    });
  });

  it("存过的方案不提供了，也能直接在下拉框里另挑一个", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [priced("claude-sonnet-4-5-20250929", ["vip", "promo"])],
      connections: savedOn("gone"),
    });
    await ready();
    const plan = screen.getByLabelText("价格方案");
    expect(plan).toHaveValue("gone");
    fireEvent.change(plan, { target: { value: "promo" } });
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({ billingGroup: "promo" });
  });

  it("在一个应用上点头换的方案，不会带到另一个应用上", async () => {
    setup({
      initialApp: "codex_desktop",
      models: [priced("claude-sonnet-4-5-20250929", ["vip", "promo"])],
      connections: [
        { ...savedOn("gone")[0] },
        { ...savedOn("promo")[0], toolId: "claude_desktop" },
      ],
    });
    await ready();
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("不提供了"));
    // 在 Codex 上点头换成 vip，结果它正开着，用户退回去改选 Claude。
    answer("application_running", "desktop_running");
    fireEvent.click(screen.getByRole("button", { name: "换成「vip」接入" }));
    await waitFor(() => expect(says()).toContain("正开着"));
    fireEvent.click(screen.getByRole("button", { name: "回去重选" }));
    fireEvent.click(screen.getByRole("button", { name: /Claude Desktop/ }));
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(2));
    expect(activate.mock.calls[1][0]).toMatchObject({
      toolId: "claude_desktop",
      billingGroup: "promo",
    });
  });

  it("已选标签条的默认主用支持点 × 取消：自动由下一个模型顶替默认并清除失效旧方案，只剩一个时隐藏 ×", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6-astra", [
          ["default", 0.85],
          ["gpt特价-不降智", 0.15],
        ]),
        rated("gpt-6.1-sol", [
          ["default", 0.85],
          ["gpt企业级号池", 0.3],
          ["gpt特价-不降智", 0.15],
        ]),
      ],
      connections: [
        {
          ...savedOn("gpt企业级号池")[0],
          modelId: "gpt-6-astra",
          models: [{ modelId: "gpt-6.1-sol", billingGroup: "gpt企业级号池" }],
        },
      ],
    });
    await ready();
    // 失效旧方案：下拉框明确标示「已不提供」，且三个选路策略按钮均不高亮以免矛盾
    const planSelect = screen.getByTestId("kaifan-join-plan-select");
    expect(planSelect).toHaveAttribute("data-gone", "");
    expect(planSelect).toHaveTextContent("gpt企业级号池（已不提供）");
    expect(screen.getByTestId("kaifan-join-strategy-quality")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(screen.getByTestId("kaifan-join-strategy-cheap")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(screen.getByTestId("kaifan-join-strategy-value")).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    // 点默认胶囊上的 × 取消 GPT-6 Astra：GPT-6.1 Sol 顶替为默认，失效下拉框消失，只剩 1 个模型时不再显示 ×
    fireEvent.click(screen.getByLabelText("取消带上 GPT-6 Astra"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 1 个",
    );
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    expect(screen.queryByLabelText("取消带上 GPT-6.1 Sol")).toBeNull();
    expect(screen.getByRole("button", { name: /阿青 GPT/ })).toHaveTextContent(
      "GPT-6.1 Sol",
    );

    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "gpt-6.1-sol",
      billingGroup: "gpt企业级号池",
      models: [{ modelId: "gpt-6.1-sol", billingGroup: "gpt企业级号池" }],
    });
  });

  it("多模型应用（含已接入过 1 个模型的 WorkBuddy）打开时默认选中「一键带齐各家热门」补齐其他厂商", async () => {
    found([target("workbuddy")]);
    setup({
      initialApp: "workbuddy",
      current: "gpt",
      models: [
        rated("gpt-6.2-astra", [["gpt企业级号池", 0.3]]),
        rated("claude-fable-5-2", [["ccmax", 0.2]]),
        rated("gemini-4-neon", [["default", 0.5]]),
        rated("glm-5.3", [["default", 0.3]]),
      ],
      connections: [
        {
          ...savedOn("gpt企业级号池")[0],
          toolId: "workbuddy",
          modelId: "gpt-6.2-astra",
          models: [],
        },
      ],
    });
    await ready();
    expect(
      screen.getByTestId("kaifan-join-preset-recommended"),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 4 个",
    );
    // 已接入过的主用模型和补齐的热门模型都支持点 × 取消
    fireEvent.click(screen.getByLabelText("取消带上 GPT-6.2 Astra"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 3 个",
    );
    fireEvent.click(screen.getByLabelText("取消带上 GLM-5.3"));
    expect(screen.getByTestId("kaifan-join-total-count")).toHaveTextContent(
      "共 2 个",
    );
    expect(
      screen.getByTestId("kaifan-join-preset-recommended"),
    ).toHaveAttribute("aria-pressed", "false");
  });

  it("旧方案下架后推荐新方案照当前选路策略挑，不硬推高价的标准分组（default），点策略按钮也能直接清掉旧方案", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6-astra", [
          ["default", 0.85],
          ["gpt特价-不降智", 0.15],
        ]),
      ],
      connections: [
        {
          ...savedOn("gpt企业级号池")[0],
          modelId: "gpt-6-astra",
          models: [],
        },
      ],
    });
    await ready();
    // 直接点接入：按策略避开 default，推荐 gpt特价-不降智
    fireEvent.click(go());
    await waitFor(() =>
      expect(says()).toContain("换成「gpt特价-不降智」可以接"),
    );
    answer("ready", "configuration_ready");
    fireEvent.click(
      screen.getByRole("button", { name: "换成「gpt特价-不降智」接入" }),
    );
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      modelId: "gpt-6-astra",
      billingGroup: "gpt特价-不降智",
    });
  });

  it("旧方案失效时点一下选路策略按钮，立刻按策略切到有效方案并亮起该策略", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6-astra", [
          ["default", 0.85],
          ["gpt特价-不降智", 0.15],
        ]),
      ],
      connections: [
        {
          ...savedOn("gpt企业级号池")[0],
          modelId: "gpt-6-astra",
          models: [],
        },
      ],
    });
    await ready();
    const qualityBtn = screen.getByTestId("kaifan-join-strategy-quality");
    expect(qualityBtn).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(qualityBtn);
    expect(qualityBtn).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("kaifan-join-plan-select")).toHaveValue(
      "gpt特价-不降智",
    );
    expect(screen.getByTestId("kaifan-join-plan-select")).not.toHaveAttribute(
      "data-gone",
    );
  });

  it("跨站旧连接的失效分组不污染当前站；取消再重选厂商不会弹回已失效的旧模型", async () => {
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6-astra", [
          ["default", 0.85],
          ["gpt特价-不降智", 0.15],
        ]),
        rated("gpt-6.1-sol", [
          ["default", 0.85],
          ["gpt企业级号池", 0.3],
          ["gpt特价-不降智", 0.15],
        ]),
      ],
      connections: [
        {
          ...savedOn("gpt企业级号池")[0],
          lineId: "station:other.example" as ToolConnection["lineId"],
          modelId: "gpt-6-astra",
          models: [],
        },
      ],
    });
    await ready();
    // 另一个站的旧分组不应触发本站点 gone
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    expect(screen.getByTestId("kaifan-join-strategy-quality")).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    cleanup();

    // 同站旧连接失效时，取消再重新勾选该厂商：挑该厂商当前有效分组里的模型，不弹回失效的 gpt-6-astra
    setup({
      initialApp: "codex_desktop",
      current: "gpt",
      models: [
        rated("gpt-6-astra", [
          ["default", 0.85],
          ["gpt特价-不降智", 0.15],
        ]),
        rated("gpt-6.1-sol", [
          ["default", 0.85],
          ["gpt企业级号池", 0.3],
          ["gpt特价-不降智", 0.15],
        ]),
      ],
      connections: [
        {
          ...savedOn("gpt企业级号池")[0],
          modelId: "gpt-6-astra",
          models: [{ modelId: "gpt-6.1-sol", billingGroup: "gpt企业级号池" }],
        },
      ],
    });
    await ready();
    const gptCard = screen.getByRole("button", { name: /阿青 GPT/ });
    // 取消勾选阿青，再重新勾选阿青
    fireEvent.click(gptCard);
    fireEvent.click(gptCard);
    expect(screen.queryByTestId("kaifan-join-plan-select")).toBeNull();
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "GPT-6.1 Sol",
    );
  });

  describe("客户端专属价的方案", () => {
    const id = "claude-sonnet-4-5-20250929";
    const withPlans = (...groups: [string, boolean][]): AccountModel => ({
      ...model(id),
      billing: {
        groups: groups.map(([group, appOnly]) => ({
          id: group,
          description: "",
          ratio: null,
          plan: {
            label: group,
            currency: "USD",
            appOnly,
            subscription: false,
          },
        })),
        baseInputUsd: null,
        baseOutputUsd: null,
      } as AccountModel["billing"],
    });
    const picks = { model: {}, plan: { [id]: "种菜" } } as CardPicks;
    const note = () => screen.queryByTestId("kaifan-join-app-only");

    it("自己连站点的应用用不上：换成别的方案，并且说出来", async () => {
      found([target("pi")]);
      setup({
        initialApp: "pi",
        models: [withPlans(["种菜", true], ["标准", false])],
        picks,
      });
      await ready();
      expect(note()).toHaveTextContent("「种菜」是客户端专属价");
      expect(note()).toHaveTextContent("按「标准」的价格算");
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0]).toMatchObject({
        toolId: "pi",
        billingGroup: "标准",
      });
    });

    it("存过的就是专属价：不说已经换了，接入时先问换不换", async () => {
      found([target("pi")]);
      setup({
        initialApp: "pi",
        models: [withPlans(["种菜", true], ["标准", false])],
        picks,
        connections: [
          { ...savedOn("种菜")[0], toolId: "pi" } as ToolConnection,
        ],
      });
      await ready();
      expect(note()).toBeNull();
      fireEvent.click(go());
      await waitFor(() => expect(says()).toContain("不提供了"));
      expect(activate).not.toHaveBeenCalled();
      answer("ready", "configuration_ready");
      fireEvent.click(screen.getByRole("button", { name: "换成「标准」接入" }));
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0].billingGroup).toBe("标准");
    });

    it("没在名片上挑过：直接用能用的那个，不多说", async () => {
      found([target("pi")]);
      setup({
        initialApp: "pi",
        models: [withPlans(["种菜", true], ["标准", false])],
      });
      await ready();
      expect(note()).toBeNull();
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0].billingGroup).toBe("标准");
    });

    it("只有专属价的方案：自己连站点的应用接不了，说清楚为什么", async () => {
      found([target("pi")]);
      setup({ initialApp: "pi", models: [withPlans(["种菜", true])], picks });
      await waitFor(() => expect(note()).toHaveTextContent("接不了"));
      expect(go()).toBeDisabled();
    });

    it("经过本机转发的应用照常用专属价", async () => {
      setup({
        initialApp: "codex_desktop",
        models: [withPlans(["种菜", true], ["标准", false])],
        picks,
      });
      await ready();
      expect(note()).toBeNull();
      answer("ready", "configuration_ready");
      fireEvent.click(go());
      await waitFor(() => expect(activate).toHaveBeenCalled());
      expect(activate.mock.calls[0][0].billingGroup).toBe("种菜");
    });
  });

  it("应用开着：先说清楚要重启，用户点了才重启", async () => {
    const props = setup();
    await ready();
    answer("application_running", "desktop_running");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("正开着"));
    expect(activate.mock.calls[0][0].restartRunningApp).toBeUndefined();
    answer("ready", "configuration_ready");
    fireEvent.click(screen.getByRole("button", { name: /关掉并重新打开/ }));
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(activate.mock.calls[1][0].restartRunningApp).toBe(true);
  });

  it("Claude 登录着官方账号：问一句，答应了才收起来", async () => {
    setup();
    await ready();
    answer("application_running", "claude_login_conflict");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("官方账号"));
    answer("ready", "configuration_ready");
    fireEvent.click(screen.getByRole("button", { name: /收起官方登录/ }));
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(2));
    expect(activate.mock.calls[1][0].displaceClaudeLogin).toBe(true);
  });

  it("默认的接上了、名单里另一个被站点拒了：把被拒的带给登场那一屏", async () => {
    const props = setup();
    await ready();
    activate.mockImplementationOnce(
      async (input) =>
        ({
          requestId: "r",
          schemaVersion: 5,
          toolId: input.toolId,
          modelId: input.modelId,
          billingGroup: input.billingGroup,
          status: "ready",
          reasonCode: "configuration_ready",
          models: input.models,
          skipped: [
            {
              modelId: "deepseek-v4",
              billingGroup: "vip",
              reasonCode: "server_unavailable",
            },
          ],
        }) as unknown as ToolActivationProjection,
    );
    fireEvent.click(go());
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(props.onJoined).toHaveBeenCalledWith(
      expect.objectContaining({ opened: true, skipped: ["deepseek-v4"] }),
    );
  });

  it("设置写好但没能打开：照样登场，但不说已经打开", async () => {
    const props = setup();
    await ready();
    answer("launch_failed", "desktop_launch_start_failed");
    fireEvent.click(go());
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(props.onJoined).toHaveBeenCalledWith(
      expect.objectContaining({
        opened: false,
        why: "desktop_launch_start_failed",
      }),
    );
  });

  it("没接成但已改回原样：说清楚，给再试一次", async () => {
    const props = setup();
    await ready();
    answer("configuration_failed", "desktop_start_failed_restored");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("已经恢复原样了"));
    expect(props.onJoined).not.toHaveBeenCalled();
    answer("ready", "configuration_ready");
    fireEvent.click(screen.getByRole("button", { name: "再试一次" }));
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
  });

  it("后端说得出为什么没接成：说原因和出路，不只说再试一次", async () => {
    setup();
    await ready();
    answer("configuration_failed", "configuration_readback_failed");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("杀毒软件或云同步盘"));
    expect(says()).not.toContain("这次没接成");
    expect(screen.getByRole("button", { name: "再试一次" })).toBeEnabled();
  });

  it("真出了错：话下面给错误码能复制；要用户点头的那种不算错", async () => {
    setup();
    await ready();
    answer("configuration_failed", "configuration_readback_failed");
    fireEvent.click(go());
    expect(await screen.findByTestId("kaifan-fault")).toHaveTextContent(
      "configuration_readback_failed",
    );
    answer("application_running", "application_running");
    fireEvent.click(screen.getByRole("button", { name: "再试一次" }));
    await waitFor(() => expect(says()).not.toContain("杀毒软件或云同步盘"));
    expect(screen.queryByTestId("kaifan-fault")).toBeNull();
  });

  it("登录不算数了：带去重新连站点", async () => {
    const props = setup();
    await ready();
    answer("signed_out", "signed_out");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("重新连一下站"));
    fireEvent.click(screen.getByRole("button", { name: /重新连站点/ }));
    expect(props.onReconnect).toHaveBeenCalled();
  });

  it("没接成时可以回去重选", async () => {
    setup();
    await ready();
    answer("unsupported_model", "unsupported_model");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("换位同学"));
    fireEvent.click(screen.getByRole("button", { name: "回去换人" }));
    expect(screen.getByTestId("kaifan-join").dataset.stage).toBe("pick");
  });

  it("正在接的时候可以停下", async () => {
    setup();
    await ready();
    let finish: (value: ToolActivationProjection) => void = () => undefined;
    activate.mockImplementationOnce((input) => {
      input.onRequestId?.("req-1");
      return new Promise((resolve) => (finish = resolve));
    });
    cancel.mockResolvedValue("cancel_requested");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("正在帮你把"));
    fireEvent.click(screen.getByRole("button", { name: "先停下" }));
    await waitFor(() => expect(cancel).toHaveBeenCalledWith("req-1"));
    finish({
      requestId: "req-1",
      schemaVersion: 5,
      toolId: "claude_desktop",
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "default",
      status: "configuration_failed",
      reasonCode: "activation_cancelled",
    } as ToolActivationProjection);
    await waitFor(() => expect(says()).toContain("一点没动"));
  });

  it("终端应用停在打开那一步好几秒：提一句可能在等选文件夹；过了这一步就收起", async () => {
    found([target("opencode")]);
    setup({ initialApp: "opencode" });
    await ready();
    activate.mockImplementationOnce((input) => {
      input.onRequestId?.("req-1");
      return new Promise(() => undefined);
    });
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("正在帮你把"));
    expect(activate.mock.calls.at(-1)![0]).toMatchObject({
      toolId: "opencode",
      opensInTerminal: true,
    });
    const hear = vi
      .mocked(listen)
      .mock.calls.filter(([name]) => name === ACTIVATION_PROGRESS_EVENT)
      .at(-1)![1] as (event: { payload: unknown }) => void;
    const report = (toolId: string, stage: string) =>
      act(() =>
        hear({
          payload: {
            requestId: "req-1",
            toolId,
            stage,
            completedSteps: 7,
            totalSteps: 7,
          },
        }),
      );
    report("opencode", "applying_settings");
    expect(screen.queryByTestId("kaifan-join-folder")).toBeNull();
    report("opencode", "opening_application");
    expect(screen.queryByTestId("kaifan-join-folder")).toBeNull();
    expect(
      await screen.findByTestId("kaifan-join-folder", {}, { timeout: 6000 }),
    ).toHaveTextContent("选一个项目文件夹");
    report("opencode", "complete");
    expect(screen.queryByTestId("kaifan-join-folder")).toBeNull();
  }, 10_000);

  it("没装的应用：标出来，按钮打开它的官网，不去接入", async () => {
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_desktop" });
    const install = await screen.findByRole("button", { name: /去官网下载/ });
    expect(
      screen.getByRole("button", { name: /^Claude Desktop/ }),
    ).toHaveTextContent("还没装");
    fireEvent.click(install);
    expect(installer).toHaveBeenCalledWith("claude_desktop", "help");
    expect(activate).not.toHaveBeenCalled();
  });

  it("装了但缺东西：说「没装完整」，按钮是重新装，不说成没装", async () => {
    found([
      target("codex_desktop"),
      target("claude_desktop", {
        status: "missing_runtime",
        installations: [
          {
            installationId: "a",
            label: "系统应用",
            version: "1",
            supported: false,
            recommended: false,
          },
        ],
      }),
    ]);
    setup({ initialApp: "claude_desktop" });
    await screen.findByRole("button", { name: /去官网重新装/ });
    const chip = screen.getByRole("button", { name: /^Claude Desktop/ });
    expect(chip).toHaveTextContent("没装完整");
    expect(chip).not.toHaveTextContent("还没装");
    expect(screen.queryByRole("button", { name: /去官网下载/ })).toBeNull();
  });

  it("装了好几份的也算装了：默认选中它，不跳过去选后面的", async () => {
    const two = ["a", "b"].map((installationId) => ({
      installationId,
      label: installationId,
      version: "1",
      supported: true,
      recommended: installationId === "a",
    }));
    found([
      target("claude_desktop", {
        status: "selection_required",
        installations: two,
      }),
      target("codex_desktop"),
    ]);
    setup();
    await ready();
    expect(
      screen.getByRole("button", { name: /^Claude Desktop/ }),
    ).toHaveAttribute("aria-pressed", "true");
  });

  it("这个应用接不了（和型号无关）：带回去换应用，不让人换型号", async () => {
    setup();
    await ready();
    answer("unsupported_profile", "profile_not_supported");
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("换一个应用"));
    expect(says()).not.toContain("换个型号");
    fireEvent.click(screen.getByRole("button", { name: "回去换应用" }));
    expect(screen.getByTestId("kaifan-join").dataset.stage).toBe("pick");
  });

  it("去官网装完回到窗口：自己再找一遍，找到了就能直接接", async () => {
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_desktop" });
    await screen.findByRole("button", { name: /去官网下载/ });
    found([target("codex_desktop"), target("claude_desktop")]);
    fireEvent(window, new Event("focus"));
    await waitFor(() => expect(go()).toBeEnabled());
    expect(screen.queryByTestId("kaifan-join-absent")).toBeNull();
  });

  it("装在别处、自动找不到：让用户指一下，记住了就重新找", async () => {
    found([target("codex_desktop")]);
    pointOut.mockResolvedValueOnce("wrong_file").mockResolvedValueOnce("saved");
    setup({ initialApp: "claude_desktop" });
    const tell = await screen.findByRole("button", { name: "告诉我它在哪" });
    fireEvent.click(tell);
    expect(await screen.findByRole("alert")).toHaveTextContent("选中的不是");
    found([target("codex_desktop"), target("claude_desktop")]);
    fireEvent.click(tell);
    await waitFor(() => expect(go()).toBeEnabled());
    expect(pointOut).toHaveBeenCalledWith("claude_desktop");
  });

  it("用的是用户指的那份：能换一个位置，也能改回自己找", async () => {
    found([
      target("codex_desktop"),
      target("claude_desktop", { manualLocation: "in_use" }),
    ]);
    vi.mocked(clearManualLocation).mockResolvedValueOnce("cleared");
    setup({ initialApp: "claude_desktop" });
    expect(await screen.findByTestId("kaifan-join-pinned")).toHaveTextContent(
      "你指给我的那份",
    );
    expect(screen.getByRole("button", { name: "换一个位置" })).toBeEnabled();
    found([target("codex_desktop"), target("claude_desktop")]);
    fireEvent.click(screen.getByRole("button", { name: "改回自己找" }));
    await waitFor(() =>
      expect(screen.queryByTestId("kaifan-join-pinned")).toBeNull(),
    );
    expect(clearManualLocation).toHaveBeenCalledWith("claude_desktop");
  });

  it("安装包交给了系统的安装窗口：等用户点完，回来说一声就核对并接着接入", async () => {
    const waitingAt = installing({
      toolId: "claude_desktop",
      mode: "system_assisted",
      phase: "awaiting_system_confirmation",
      canCancel: false,
    });
    let confirmed = 0;
    installer.mockImplementation(async (toolId, action) => {
      if (action === "start") return waitingAt;
      if (action === "confirm") {
        confirmed++;
        return { ...waitingAt, phase: "checking_install" };
      }
      if (action === "inspect" && confirmed === 1)
        return { ...waitingAt, reasonCode: "installation_not_detected" };
      if (action === "inspect" && confirmed > 1)
        return {
          ...waitingAt,
          phase: "installed",
          disposition: "confirmed",
          installationId: "claude_desktop-1",
        };
      return installing({
        toolId,
        jobId: "",
        phase: "idle",
        mode: "system_assisted",
      });
    });
    found([target("codex_desktop")]);
    answer("ready", "ready");
    const props = setup({ initialApp: "claude_desktop" });
    fireEvent.click(await screen.findByRole("button", { name: /安装并接入/ }));
    await waitFor(() => expect(says()).toContain("系统弹出了安装窗口"));
    expect(activate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "重新打开安装窗口" }));
    expect(installer).toHaveBeenCalledWith("claude_desktop", "reopen", "job-1");
    // 第一次回来说装好了，其实还没装上：照实说，留在这一步。
    fireEvent.click(screen.getByRole("button", { name: /装好了/ }));
    await waitFor(() => expect(says()).toContain("还没看到"), {
      timeout: 4000,
    });
    expect(activate).not.toHaveBeenCalled();
    found([target("codex_desktop"), target("claude_desktop")]);
    fireEvent.click(screen.getByRole("button", { name: /装好了/ }));
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled(), {
      timeout: 4000,
    });
    expect(activate.mock.calls[0][0]).toMatchObject({
      installationId: "claude_desktop-1",
      installationJobId: "job-1",
    });
  });

  it("等系统安装窗口时不想装了：回到选的那一步，不去接入", async () => {
    const waitingAt = installing({
      toolId: "claude_desktop",
      mode: "system_assisted",
      phase: "awaiting_system_confirmation",
      canCancel: false,
    });
    // 上次停在这一步的：一打开就接着这一步，不用重新下载。
    installer.mockImplementation(async (_tool, action) =>
      action === "cancel" ? { ...waitingAt, phase: "cancelled" } : waitingAt,
    );
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_desktop" });
    await waitFor(() => expect(says()).toContain("系统弹出了安装窗口"));
    fireEvent.click(screen.getByRole("button", { name: "先不装了" }));
    await waitFor(() =>
      expect(installer).toHaveBeenCalledWith(
        "claude_desktop",
        "cancel",
        "job-1",
      ),
    );
    expect(screen.queryByTestId("kaifan-join-says")).toBeNull();
    expect(activate).not.toHaveBeenCalled();
  });

  it("没装、客户端能自己装的应用：点一下就装好并接着接入，不用再点", async () => {
    absentClaudeCode(() => {
      // 装好之后，电脑上就能找到它了。
      found([target("codex_desktop"), target("claude_code")]);
      return installing({
        phase: "installed",
        canCancel: false,
        disposition: "created",
        installationId: "fresh-1",
      });
    });
    found([target("codex_desktop")]);
    const props = setup({ initialApp: "claude_code" });
    answer("ready", "configuration_ready");
    fireEvent.click(
      await screen.findByRole("button", { name: /安装并接入 Claude Code/ }),
    );
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    const start = installer.mock.calls.find((call) => call[1] === "start");
    expect(start?.[3]).toEqual({
      lineId: "mainland_optimized",
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "default",
      models: [
        { modelId: "claude-sonnet-4-5-20250929", billingGroup: "default" },
        { modelId: "deepseek-v4-flash", billingGroup: "default" },
      ],
    });
    // 接入用的是安装报回来的那一处，并带着那次安装的凭证；内容和安装时说好的一样。
    expect(activate.mock.calls[0][0]).toMatchObject({
      toolId: "claude_code",
      installationId: "fresh-1",
      installationJobId: "job-1",
      ...start?.[3],
    });
  });

  it("安装时一直看着进度，装完才去接入", async () => {
    let asked = 0;
    installer.mockImplementation(async (toolId, action) => {
      if (action === "start")
        return installing({ downloadedBytes: 50 << 20, totalBytes: 200 << 20 });
      if (action === "inspect" && asked++ > 0)
        return installing({
          phase: "installed",
          canCancel: false,
          disposition: "created",
          installationId: "fresh-1",
        });
      return installing({ toolId, jobId: "", phase: "idle" });
    });
    found([target("codex_desktop")]);
    const props = setup({ initialApp: "claude_code" });
    answer("ready", "configuration_ready");
    fireEvent.click(await screen.findByRole("button", { name: /安装并接入/ }));
    await waitFor(() => expect(says()).toContain("正在下载 Claude Code"));
    expect(screen.getByText("50 MB / 200 MB")).toBeInTheDocument();
    expect(activate).not.toHaveBeenCalled();
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled(), {
      timeout: 4000,
    });
    expect(installer).toHaveBeenCalledWith("claude_code", "inspect", "job-1");
  });

  it("官方下载地址连不上：说清楚，没装也没接；能再试，也能去官网自己装", async () => {
    absentClaudeCode(() =>
      installing({
        phase: "failed",
        canCancel: false,
        reasonCode: "network_unavailable",
      }),
    );
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_code" });
    fireEvent.click(await screen.findByRole("button", { name: /安装并接入/ }));
    await waitFor(() => expect(says()).toContain("没连上"));
    expect(activate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "去官网自己装" }));
    expect(installer).toHaveBeenCalledWith("claude_code", "help");
    fireEvent.click(screen.getByRole("button", { name: "再试一次" }));
    await waitFor(() =>
      expect(
        installer.mock.calls.filter((call) => call[1] === "start"),
      ).toHaveLength(2),
    );
  });

  it("下载到的和官方校验值对不上：不装，也不接", async () => {
    absentClaudeCode(() =>
      installing({
        phase: "failed",
        canCancel: false,
        reasonCode: "invalid_download",
      }),
    );
    found([target("codex_desktop")]);
    const props = setup({ initialApp: "claude_code" });
    fireEvent.click(await screen.findByRole("button", { name: /安装并接入/ }));
    await waitFor(() => expect(says()).toContain("对不上"));
    expect(screen.getByRole("button", { name: "重新下载" })).toBeVisible();
    expect(activate).not.toHaveBeenCalled();
    expect(props.onJoined).not.toHaveBeenCalled();
  });

  it("装到一半说停：去停掉那次安装，回到选择，不接入", async () => {
    let stopped = false;
    installer.mockImplementation(async (toolId, action) => {
      if (action === "cancel") stopped = true;
      if (action === "start" || action === "cancel") return installing();
      if (action === "inspect" && stopped)
        return installing({
          phase: "cancelled",
          canCancel: false,
          reasonCode: "cancelled",
        });
      return installing({ toolId, jobId: "", phase: "idle" });
    });
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_code" });
    fireEvent.click(await screen.findByRole("button", { name: /安装并接入/ }));
    fireEvent.click(await screen.findByRole("button", { name: "先停下" }));
    await waitFor(() =>
      expect(installer).toHaveBeenCalledWith("claude_code", "cancel", "job-1"),
    );
    await screen.findByRole(
      "button",
      { name: /安装并接入/ },
      { timeout: 4000 },
    );
    expect(activate).not.toHaveBeenCalled();
  });

  it("客户端装不了的应用（官方没有可核对的安装包）：打开官网，不开始安装", async () => {
    absentClaudeCode(() => installing(), "guided");
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_code" });
    fireEvent.click(await screen.findByRole("button", { name: /去官网下载/ }));
    expect(installer).toHaveBeenCalledWith("claude_code", "help");
    expect(
      installer.mock.calls.filter((call) => call[1] === "start"),
    ).toHaveLength(0);
  });

  it("安装的结果只在真的装好并认出位置时才往下接", () => {
    const at = (patch: Partial<InstallationProgress>) =>
      installOutcome(installing({ canCancel: false, ...patch }));
    expect(
      at({ phase: "installed", disposition: "created", installationId: "a" }),
    ).toBeNull();
    expect(
      at({ phase: "installed", disposition: "unconfirmed" }),
    ).toMatchObject({ kind: "installUnseen", action: "look" });
    expect(at({ phase: "installed", disposition: "existing" })).toMatchObject({
      kind: "installFound",
    });
    expect(at({ phase: "cancelled" })).toBe("stopped");
    expect(at({ phase: "awaiting_system_confirmation" })).toBe("waiting");
    for (const [reasonCode, kind] of [
      ["source_unavailable", "installOffline"],
      ["download_changed", "installBad"],
      ["disk_full", "installFull"],
      ["permission_denied", "installFailed"],
    ])
      expect(at({ phase: "failed", reasonCode })).toMatchObject({
        kind,
        action: "install",
      });
    // 连进度都问不到：当作没装成，不往下接。
    expect(installOutcome(null)).toMatchObject({ kind: "installFailed" });
  });

  it("没指定应用时，先选中电脑上已经装了的那个", async () => {
    found([target("codex_desktop")]);
    setup();
    await ready();
    expect(screen.getByRole("button", { name: /Codex/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  it("用户在找应用的时候先点了一个：晚到的结果不把它换掉", async () => {
    type Scanned = Awaited<ReturnType<typeof scanActivationTargets>>;
    let finish: (value: Scanned) => void = () => {};
    scan.mockImplementationOnce(
      () =>
        new Promise<Scanned>((resolve) => {
          finish = resolve;
        }),
    );
    setup();
    fireEvent.click(screen.getByRole("button", { name: /Codex/ }));
    finish({
      requestId: "scan",
      schemaVersion: 1,
      platform: "macos",
      targets: [target("claude_desktop"), target("codex_desktop")],
    } as Scanned);
    await ready();
    // 没点的话，装了的里面第一个没接的是 Claude Desktop。
    expect(screen.getByRole("button", { name: /Codex/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  it("没指定应用时，装了的里面先选还没接的：点「接入新应用」不落在接好的上面", async () => {
    setup({ connections: savedOn("default") });
    await ready();
    // 默认那两个都装了，Codex 已经接好：选中的是还没接的 Claude Desktop。
    expect(
      screen.getByRole("button", { name: /Claude Desktop/ }),
    ).toHaveAttribute("aria-pressed", "true");
    // 接好的那个小牌上写着是谁在那儿。
    expect(screen.getByRole("button", { name: /Codex/ })).toHaveTextContent(
      "橘子",
    );
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "橘子 去 Claude Desktop 干活",
    );
    expect(go()).toHaveTextContent("一键接入 2 个模型");
  });

  it("装了的都接好了：照旧选第一个，说清已经有人在那儿", async () => {
    found([target("codex_desktop")]);
    setup({
      models: [model("claude-sonnet-4-5-20250929")],
      connections: savedOn("default"),
    });
    await ready();
    expect(screen.getByRole("button", { name: /Codex/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    // 还是她、什么都没换：不说成新接入，按钮也不抢眼。
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "橘子已经在 Codex（桌面版 / 命令行） 干活了",
    );
    expect(go()).toHaveTextContent("重新接一次");
    expect(go()).toHaveClass("alt");
    expect(screen.getByText("在这儿")).toBeInTheDocument();
  });

  it("接好的应用上换一个人：说出现在是谁、换成谁，不悄悄顶掉", async () => {
    found([target("codex_desktop")]);
    setup({ current: "ds", connections: savedOn("default") });
    await ready();
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "Codex（桌面版 / 命令行） 现在是橘子在干活，换成小鲸",
    );
    expect(go()).toHaveTextContent("换成小鲸");
    expect(go()).not.toHaveClass("alt");
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      toolId: "codex_desktop",
      modelId: expect.stringMatching(/^deepseek-/),
    });
  });

  it("接好的应用上还是她、换了型号：说这次换成什么", async () => {
    found([target("codex_desktop")]);
    setup({
      models: [
        model("claude-sonnet-4-5-20250929"),
        model("claude-opus-4-1-20250805"),
      ],
      connections: savedOn("default"),
    });
    await ready();
    fireEvent.change(screen.getByLabelText("型号"), {
      target: { value: "claude-opus-4-1-20250805" },
    });
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "橘子已经在 Codex（桌面版 / 命令行） 干活了，这次换成",
    );
    expect(go()).toHaveTextContent("照这个重新接");
  });

  it("接的是另一个站：不算这个站上有人在，照常说去接入", async () => {
    found([target("codex_desktop")]);
    setup({
      connections: savedOn("default").map((item) => ({
        ...item,
        lineId: "station:other.example" as ToolConnection["lineId"],
      })),
    });
    await ready();
    expect(go()).toHaveTextContent("一键接入 2 个模型");
    expect(screen.queryByText("在这儿")).toBeNull();
  });

  it("电脑上有好几处：默认用推荐的，可以改", async () => {
    found([
      target("claude_desktop", {
        status: "selection_required",
        installations: [
          {
            installationId: "a",
            label: "系统应用",
            version: "1",
            supported: true,
            recommended: false,
          },
          {
            installationId: "b",
            label: "用户目录",
            version: "2",
            supported: true,
            recommended: true,
          },
        ],
      } as Partial<ActivationTarget>),
    ]);
    setup();
    await ready();
    fireEvent.click(screen.getByRole("button", { name: /系统应用/ }));
    answer("ready", "configuration_ready");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalled());
    expect(activate.mock.calls[0][0].installationId).toBe("a");
  });

  it("没看清电脑上装了什么：不让点接入，给再看一次", async () => {
    scan.mockRejectedValueOnce(new Error("timeout"));
    setup();
    const again = await screen.findByRole("button", { name: "再看一次" });
    expect(go()).toBeDisabled();
    fireEvent.click(again);
    await ready();
  });
});

/** 一个要修的应用：`state` 是哪种坏法。 */
const broken = (
  state: ToolConnection["state"],
  patch: Partial<ToolConnection> = {},
): ToolConnection => ({
  toolId: "codex_desktop",
  state,
  modelId: "deepseek-v4-flash",
  lineId: "mainland_optimized",
  billingGroup: "default",
  updatedAtEpochMs: 1,
  restoreMode: "original",
  requiresBackground: false,
  reasonCode: "",
  ...patch,
});
const undone = (
  status: "restored" | "restored_with_changes" | "recovery_failed",
) => ({
  requestId: "u",
  schemaVersion: 2 as const,
  status,
  connections: [],
  reasonCode: "",
});

describe("接入：应用多了不堆在一起", () => {
  const chip = (name: RegExp) => screen.queryByRole("button", { name });

  it("不常用的收着，点一下才露出来；接过的一直露着", async () => {
    found([target("claude_desktop"), target("pi")]);
    setup({
      // 后端给的名单里每个应用都有一行，没接过的写着 not_connected。
      connections: [
        { toolId: "dsh_desktop", state: "connected" } as ToolConnection,
        { toolId: "workbuddy", state: "not_connected" } as ToolConnection,
        { toolId: "pi", state: "not_connected" } as ToolConnection,
        { toolId: "dsh_web", state: "not_connected" } as ToolConnection,
      ],
    });
    await ready();
    for (const name of [
      /^Claude Desktop/,
      /^Codex/,
      /^OpenCode/,
      /^Claude Code/,
      /^WorkBuddy/,
      /^Pi/,
      /^DeepSeek Harness/,
    ])
      expect(chip(name)).not.toBeNull();
    for (const name of [
      /^DSH web/,
      /^Cline/,
      /^Hermes Agent/,
      /^OpenClaw/,
      /^ZCode/,
    ])
      expect(chip(name)).toBeNull();
    // Cursor 属于常用应用，直接露在第一排。
    expect(chip(/^Cursor/)).not.toBeNull();

    const fold = screen.getByRole("button", { name: /还有 4 个/ });
    expect(fold).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(fold);
    for (const name of [/^Cline/, /^Hermes Agent/, /^OpenClaw/, /^ZCode/])
      expect(chip(name)).not.toBeNull();
    // 退役的网页版没接过就不露，展开也不露。
    expect(chip(/^DSH web/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /收起/ }));
    expect(chip(/^Cline/)).toBeNull();
  });

  it("展开过不常用的，关掉再打开：又是收着的", async () => {
    found([target("claude_desktop")]);
    const props = setup();
    cleanup();
    const view = render(<Join {...props} />);
    await ready();
    fireEvent.click(screen.getByRole("button", { name: /还有 \d 个/ }));
    view.rerender(<Join {...props} open={false} />);
    view.rerender(<Join {...props} open />);
    await ready();
    expect(chip(/^Cline/)).toBeNull();
    expect(screen.getByRole("button", { name: /还有 \d 个/ })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });

  it("还在找应用时点了「别的应用」：找完也不把要填的型号换掉", async () => {
    const OPUS = "claude-opus-4-1-20250805";
    let done: (scan: ActivationTargetScan) => void = () => {};
    scan.mockReturnValue(
      new Promise<ActivationTargetScan>((ok) => (done = ok)),
    );
    setup({
      lineId: "station_key:https://relay.example.com" as never,
      models: [...MODELS, model(OPUS)],
      connections: [
        {
          toolId: "codex_desktop",
          state: "connected",
          modelId: OPUS,
          lineId: "",
          billingGroup: "default",
          updatedAtEpochMs: 1,
          restoreMode: "original",
          requiresBackground: false,
          reasonCode: "",
        },
      ],
    });
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    const panel = screen.getByTestId("kaifan-join-other");
    expect(panel).toHaveTextContent("claude-sonnet-4-5-20250929");
    await act(async () =>
      done({
        requestId: "scan",
        schemaVersion: 1,
        platform: "macos",
        targets: [target("codex_desktop")],
      }),
    );
    expect(panel).toHaveTextContent("claude-sonnet-4-5-20250929");
    expect(panel).not.toHaveTextContent(OPUS);
  });

  it("别的应用：站点这次没列出型号，说清型号给不出来，不装作都齐了", async () => {
    found([target("claude_desktop")]);
    setup({
      lineId: "station_key:https://relay.example.com" as never,
      models: [],
    });
    fireEvent.click(
      await screen.findByRole("button", { name: "名单外的应用" }),
    );
    expect(screen.getByTestId("kaifan-join-other-nomodel")).toHaveTextContent(
      "型号这一栏现在给不出来",
    );
  });

  it("从首页点进来的不常用应用：选着它的时候不收它", async () => {
    setup({ initialApp: "cline" });
    await waitFor(() =>
      expect(chip(/^Cline/)).toHaveAttribute("aria-pressed", "true"),
    );
    expect(screen.getByRole("button", { name: /还有 3 个/ })).toBeTruthy();
  });

  it("DSH 网页版退役：接过的点进来看得到，能打开、能放回去，不能再接", async () => {
    const onOpen = vi.fn(async () => ({
      status: "launch_failed" as const,
      reasonCode: "",
    }));
    const onUndo = vi.fn(async () => ({}) as never);
    setup({
      initialApp: "dsh_web",
      onOpen,
      onUndo,
      connections: [
        {
          toolId: "dsh_web",
          state: "connected",
          restoreMode: "original",
        } as ToolConnection,
      ],
    });
    await waitFor(() =>
      expect(chip(/^DSH web/)).toHaveAttribute("aria-pressed", "true"),
    );
    expect(screen.getByTestId("kaifan-join-retired")).toHaveTextContent(
      "DeepSeek Harness",
    );
    fireEvent.click(screen.getByTestId("kaifan-join-open-retired"));
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith("dsh_web"));
    expect(await screen.findByText(/没打开，可以先「放回去」/)).toBeTruthy();
    fireEvent.click(screen.getByTestId("kaifan-join-undo"));
    await waitFor(() => expect(onUndo).toHaveBeenCalledWith("dsh_web"));
  });

  it("别的应用：给出要填的地址和型号，能复制；不拿密钥出来，也不去接入", async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    setup({ lineId: "station_key:https://relay.example.com" as never });
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    const panel = screen.getByTestId("kaifan-join-other");
    expect(panel).toHaveTextContent("https://relay.example.com/v1");
    expect(panel).toHaveTextContent("claude-sonnet-4-5-20250929");
    expect(panel).toHaveTextContent(/你连接这个站时粘贴的那把密钥/);
    expect(screen.queryByRole("button", { name: /去接入/ })).toBeNull();
    expect(screen.queryByTestId("kaifan-join-other-risk")).toBeNull();

    const copies = screen.getAllByRole("button", { name: "复制" });
    expect(copies).toHaveLength(3);
    fireEvent.click(copies[0]);
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("https://relay.example.com/v1"),
    );
    expect(await screen.findByRole("button", { name: "已复制" })).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button", { name: "复制" })[0]);
    await waitFor(() =>
      expect(writeText).toHaveBeenLastCalledWith("https://relay.example.com"),
    );
    expect(activate).not.toHaveBeenCalled();

    // 点回名单里的应用，就回到接入。
    fireEvent.click(screen.getByRole("button", { name: /^Codex/ }));
    expect(screen.queryByTestId("kaifan-join-other")).toBeNull();
    expect(go()).toBeTruthy();
  });

  it("Cline 只装在编辑器里：不去接入，给出要手填的地址和型号", async () => {
    found([
      target("claude_desktop"),
      target("cline", {
        status: "manual_only",
        installations: [
          {
            installationId: "cline-ext",
            label: "编辑器扩展",
            version: "",
            supported: false,
            recommended: false,
          },
        ],
      }),
    ]);
    setup({
      initialApp: "cline",
      lineId: "station_key:https://relay.example.com" as never,
    });
    await waitFor(() =>
      expect(screen.getByTestId("kaifan-join-other")).toBeTruthy(),
    );
    const panel = screen.getByTestId("kaifan-join-other");
    expect(panel).toHaveTextContent(/Cline 装在你的编辑器里/);
    expect(panel).toHaveTextContent("OpenAI Compatible");
    expect(panel).toHaveTextContent("https://relay.example.com/v1");
    expect(panel).toHaveTextContent("claude-sonnet-4-5-20250929");
    // Cline 只用得上 OpenAI 格式的地址：地址和型号各一个复制按钮。
    expect(screen.getAllByRole("button", { name: "复制" })).toHaveLength(2);
    expect(chip(/^Cline/)).toHaveAttribute("aria-pressed", "true");
    expect(chip(/^Cline/)).not.toHaveTextContent("还没装");
    expect(screen.queryByRole("button", { name: /去接入/ })).toBeNull();
    expect(activate).not.toHaveBeenCalled();

    // 命令行版装在没找的地方：指给客户端，重新找一遍，就能一键接。
    pointOut.mockResolvedValue("saved");
    found([target("claude_desktop"), target("cline")]);
    fireEvent.click(
      within(screen.getByTestId("kaifan-join-byhand-cli")).getByRole("button", {
        name: "告诉我它在哪",
      }),
    );
    await waitFor(() => expect(pointOut).toHaveBeenCalledWith("cline"));
    await waitFor(() =>
      expect(screen.queryByTestId("kaifan-join-other")).toBeNull(),
    );
    expect(go()).toBeTruthy();
    expect(chip(/^Cline/)).toHaveAttribute("aria-pressed", "true");

    // 换成别的应用，照常接入。
    fireEvent.click(screen.getByRole("button", { name: /^Claude Desktop/ }));
    expect(screen.queryByTestId("kaifan-join-other")).toBeNull();
    expect(go()).toBeTruthy();
  });

  it("别的应用：浏览器授权连的站，说去站点网页新建密钥；剪贴板用不了就说怎么办", async () => {
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn().mockRejectedValue(new Error("denied")) },
    });
    setup();
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    const panel = screen.getByTestId("kaifan-join-other");
    expect(panel).toHaveTextContent("https://yeschoy.com/v1");
    expect(panel).toHaveTextContent(/去站点网页的「令牌」里新建一把/);
    fireEvent.click(screen.getAllByRole("button", { name: "复制" })[0]);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /没复制上.*自己复制/,
    );
  });

  it("Codex 和 Claude Code 在站点有生图模型分组时默认勾选并注入生图 MCP，取消勾选或无生图分组时不注入", async () => {
    const imageModel: AccountModel = {
      id: "gpt-image-2",
      description: "",
      billingMode: "per_request",
      supportedEndpointTypes: ["openai", "image-generation"],
      pricingAvailable: true,
      officialInputCnyPerMillion: "",
      officialOutputCnyPerMillion: "",
      actualInputCnyPerMillion: "",
      actualOutputCnyPerMillion: "",
      billing: {
        groups: [{ id: "image生图分组", description: "", ratio: 1 }],
        baseInputUsd: null,
        baseOutputUsd: null,
        requestUsd: 0.04,
        expression: "",
      },
    };
    const modelsWithImageGroup = [
      ...MODELS.filter((m) => m.id !== "gpt-image-2"),
      imageModel,
    ];
    found([
      target("codex_desktop"),
      target("claude_code"),
      target("workbuddy"),
    ]);
    const onJoined = vi.fn();
    setup({
      initialApp: "codex_desktop",
      models: modelsWithImageGroup,
      onJoined,
    });
    await ready();
    const toggle = screen.getByTestId(
      "kaifan-join-image-mcp-toggle",
    ) as HTMLInputElement;
    expect(toggle.checked).toBe(true);
    expect(screen.getByTestId("kaifan-join-image-mcp")).toHaveTextContent(
      "gpt-image-2",
    );

    activate.mockResolvedValueOnce({
      requestId: "req-img-1",
      schemaVersion: 6,
      status: "ready",
      toolId: "codex_desktop",
      modelId: "claude-sonnet-4-5-20250929",
      billingGroup: "default",
      observedAtEpochMs: 1,
      reasonCode: "configuration_ready",
      skipped: [],
      imageMcp: "connected",
    } as ToolActivationProjection);
    fireEvent.click(go());
    await waitFor(() => expect(onJoined).toHaveBeenCalledTimes(1));
    expect(activate.mock.calls.at(-1)![0]).toMatchObject({
      toolId: "codex_desktop",
      imageMcp: {
        defaultModel: "gpt-image-2",
        models: [
          {
            modelId: "gpt-image-2",
            billingGroup: "image生图分组",
            protocol: "openai_images",
            supportedEndpointTypes: ["openai", "image-generation"],
          },
        ],
      },
    });
    expect(onJoined).toHaveBeenCalledWith(
      expect.objectContaining({ imageMcp: "connected" }),
    );
    cleanup();

    // 取消勾选后不带 imageMcp
    setup({
      initialApp: "claude_code",
      models: modelsWithImageGroup,
    });
    await ready();
    const ccToggle = screen.getByTestId(
      "kaifan-join-image-mcp-toggle",
    ) as HTMLInputElement;
    expect(ccToggle.checked).toBe(true);
    fireEvent.click(ccToggle);
    expect(ccToggle.checked).toBe(false);
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(2));
    expect(activate.mock.calls.at(-1)![0]).not.toHaveProperty("imageMcp");

    // 切到 WorkBuddy 不展示生图 MCP 勾选框
    fireEvent.click(screen.getByRole("button", { name: /^WorkBuddy/ }));
    expect(screen.queryByTestId("kaifan-join-image-mcp-toggle")).toBeNull();
  });

  it("站点没有生图模型分组时，Codex 不显示生图 MCP 选项且不发送 imageMcp", async () => {
    found([target("codex_desktop")]);
    setup({ initialApp: "codex_desktop", models: MODELS });
    await ready();
    expect(screen.queryByTestId("kaifan-join-image-mcp-toggle")).toBeNull();
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(1));
    expect(activate.mock.calls.at(-1)![0]).not.toHaveProperty("imageMcp");
  });

  it("完成页在生图 MCP 注入成功或失败时分别给出提示", () => {
    const { rerender } = render(
      <Reveal
        joined={{
          toolId: "codex_desktop",
          who: "gpt",
          modelId: "gpt-5.4",
          opened: true,
          terminal: false,
          skipped: [],
          imageMcp: "connected",
        }}
        opening={false}
        openFailed={false}
        onOpen={vi.fn()}
        onHome={vi.fn()}
      />,
    );
    expect(screen.getByTestId("kaifan-reveal-image-mcp")).toHaveTextContent(
      "yeschoy-image",
    );
    expect(screen.queryByTestId("kaifan-reveal-image-mcp-failed")).toBeNull();

    rerender(
      <Reveal
        joined={{
          toolId: "claude_code",
          who: "cla",
          modelId: "claude-sonnet-4-5-20250929",
          opened: true,
          terminal: true,
          skipped: [],
          imageMcp: "failed",
        }}
        opening={false}
        openFailed={false}
        onOpen={vi.fn()}
        onHome={vi.fn()}
      />,
    );
    expect(screen.queryByTestId("kaifan-reveal-image-mcp")).toBeNull();
    expect(
      screen.getByTestId("kaifan-reveal-image-mcp-failed"),
    ).toHaveTextContent("生图 MCP");
  });
});

describe("接入：连的是云厂商", () => {
  const vendor = (patch: Partial<ProviderPreset> = {}): ProviderPreset => ({
    id: "kimi_code_cn",
    family: "kimi_code",
    region: "cn",
    name: "Kimi Code",
    origin: "https://api.kimi.com",
    billing: "plan",
    unverifiable: false,
    onlyTools: [],
    keyPage: "https://example.com/keys",
    common: true,
    openaiBase: "https://api.kimi.com/coding/v1",
    anthropicBase: "https://api.kimi.com/coding",
    sessionHeader: null,
    anthropicBearer: false,
    ...patch,
  });

  it("套餐：接入之前再说一次有被封的风险，照样能接", async () => {
    setup({ preset: vendor() });
    await ready();
    expect(screen.getByTestId("kaifan-join-plan-risk")).toHaveTextContent(
      /Kimi Code.*停掉套餐/,
    );
  });

  it("按量付费的、中转站：不提套餐的事", async () => {
    setup({ preset: vendor({ billing: "pay_as_you_go" }) });
    await ready();
    expect(screen.queryByTestId("kaifan-join-plan-risk")).toBeNull();
  });

  it("别的应用：地址按厂商表里的来；套餐再提醒一次别填进不认的应用", async () => {
    setup({
      lineId: "station_key:https://api.kimi.com" as never,
      preset: vendor(),
    });
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    const panel = screen.getByTestId("kaifan-join-other");
    expect(panel).toHaveTextContent("https://api.kimi.com/coding/v1");
    expect(panel).toHaveTextContent("https://api.kimi.com/coding");
    expect(screen.getByTestId("kaifan-join-other-risk")).toHaveTextContent(
      /Kimi Code 是包月套餐.*停掉套餐/,
    );
  });

  it("别的应用：这家没有 Claude 格式的地址就不列那一行", async () => {
    setup({
      lineId: "station_key:https://api.openai.com" as never,
      preset: vendor({
        id: "openai",
        family: "openai",
        name: "OpenAI",
        billing: "pay_as_you_go",
        openaiBase: "https://api.openai.com/v1",
        anthropicBase: null,
      }),
    });
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    expect(screen.getByTestId("kaifan-join-other")).not.toHaveTextContent(
      "Claude 格式",
    );
    expect(screen.getAllByRole("button", { name: "复制" })).toHaveLength(2);
    expect(screen.queryByTestId("kaifan-join-other-header")).toBeNull();
    expect(screen.queryByTestId("kaifan-join-other-bearer")).toBeNull();
  });

  it("别的应用：这家还要一个请求头，说清楚叫什么、没处填就接不了", async () => {
    setup({
      preset: vendor({
        id: "opencode_go",
        family: "opencode_go",
        name: "OpenCode Go",
        sessionHeader: "x-opencode-session",
      }),
    });
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    expect(screen.getByTestId("kaifan-join-other-header")).toHaveTextContent(
      /OpenCode Go 还要求每个请求带一个请求头 x-opencode-session.*接不了这家/,
    );
  });

  it("别的应用：这家的 Claude 格式地址只认 Bearer，照实说，给出退路", async () => {
    setup({
      preset: vendor({
        id: "ollama_cloud",
        family: "ollama_cloud",
        name: "Ollama Cloud",
        anthropicBearer: true,
      }),
    });
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "名单外的应用" }));
    expect(screen.getByTestId("kaifan-join-other-bearer")).toHaveTextContent(
      /Ollama Cloud 的 Claude 格式地址只认 Authorization: Bearer.*改用上面的 OpenAI 格式地址/,
    );
  });

  it("这家不认这个应用：说清楚，不让点，也不发给后端", async () => {
    found([target("claude_desktop"), target("workbuddy")]);
    setup({
      preset: vendor({
        id: "opencode_go",
        family: "opencode_go",
        name: "OpenCode Go",
        onlyTools: [
          "opencode",
          "codex_desktop",
          "claude_desktop",
          "claude_code",
          "pi",
        ],
      }),
      initialApp: "workbuddy",
    });
    await waitFor(() =>
      expect(screen.getByTestId("kaifan-join-barred")).toHaveTextContent(
        /WorkBuddy 暂时接不了 OpenCode Go.*改选 OpenCode、Codex.*、Claude Desktop、Claude Code、Pi/,
      ),
    );
    expect(go()).toBeDisabled();
    expect(screen.queryByTestId("kaifan-join-plan-risk")).toBeNull();
    expect(activate).not.toHaveBeenCalled();

    // 开饭能替它带上标记的应用：照常能接。
    fireEvent.click(screen.getByRole("button", { name: /^Claude Desktop/ }));
    expect(screen.queryByTestId("kaifan-join-barred")).toBeNull();
    await ready();
    expect(screen.getByTestId("kaifan-join-plan-risk")).toBeTruthy();
  });

  it("没指定应用时不先选这家不认的：跳过没接的 WorkBuddy，选没接的 Pi", async () => {
    found([target("claude_desktop"), target("workbuddy"), target("pi")]);
    setup({
      preset: vendor({
        id: "opencode_go",
        family: "opencode_go",
        name: "OpenCode Go",
        onlyTools: ["opencode", "codex_desktop", "claude_desktop", "pi"],
      }),
      connections: [
        {
          toolId: "claude_desktop",
          state: "connected",
          modelId: "claude-sonnet-4-5-20250929",
          lineId: "mainland_optimized",
          billingGroup: "default",
          updatedAtEpochMs: 1,
          restoreMode: "original",
          requiresBackground: false,
          reasonCode: "",
        },
      ],
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /^Pi/ })).toHaveAttribute(
        "aria-pressed",
        "true",
      ),
    );
    expect(screen.queryByTestId("kaifan-join-barred")).toBeNull();
  });
});

describe("接入：要修的应用就在这里修", () => {
  it("上次没做完：选回原来的人和型号，说清是怎么回事，点一下接着接好", async () => {
    answer("ready", "ready");
    const props = setup({
      initialApp: "codex_desktop",
      connections: [broken("recovery_pending")],
    });
    const mend = await screen.findByRole("button", { name: /接着接好/ });
    await waitFor(() => expect(mend).toBeEnabled());
    expect(mend).toHaveTextContent("让小鲸接着接好");
    expect(screen.getByTestId("kaifan-join-mend")).toHaveTextContent(
      "上次接到一半停了",
    );
    fireEvent.click(mend);
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(activate.mock.calls[0][0]).toMatchObject({
      toolId: "codex_desktop",
      modelId: "deepseek-v4-flash",
      billingGroup: "default",
    });
  });

  it("被别的工具改过：说重新接入会盖掉那边的；改回原样点一下就做，做完说结果", async () => {
    const props = setup({
      initialApp: "codex_desktop",
      connections: [broken("changed")],
      onUndo: vi.fn().mockResolvedValue(undone("restored_with_changes")),
    });
    expect(
      await screen.findByRole("button", { name: /重新接入/ }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("kaifan-join-mend")).toHaveTextContent(
      "会盖掉那边改的",
    );
    fireEvent.click(screen.getByTestId("kaifan-join-undo"));
    await waitFor(() => expect(says()).toContain("你后来自己改的那些我没动"));
    expect(props.onUndo).toHaveBeenCalledWith("codex_desktop");
    expect(activate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "好" }));
    expect(props.onClose).toHaveBeenCalled();
  });

  it("没改回成：照实说，能再试一次，也能回去", async () => {
    const onUndo = vi
      .fn()
      .mockRejectedValueOnce(new Error("busy"))
      .mockResolvedValueOnce(undone("restored"));
    setup({
      initialApp: "codex_desktop",
      connections: [broken("recovery_pending")],
      onUndo,
    });
    fireEvent.click(await screen.findByTestId("kaifan-join-undo"));
    await waitFor(() => expect(says()).toContain("这次没改成"));
    fireEvent.click(screen.getByRole("button", { name: "再试一次" }));
    await waitFor(() => expect(says()).toContain("改回接入之前的样子了"));
    expect(onUndo).toHaveBeenCalledTimes(2);
  });

  it("旧版本接的、没存下原设置的：按钮叫撤掉接入；好好的应用没有这个按钮", async () => {
    setup({
      initialApp: "codex_desktop",
      connections: [
        broken("changed", { restoreMode: "remove_yeschoy" }),
        broken("connected", { toolId: "claude_desktop" }),
      ],
    });
    expect(await screen.findByTestId("kaifan-join-undo")).toHaveTextContent(
      "撤掉接入",
    );
    fireEvent.click(screen.getByRole("button", { name: /^Claude Desktop/ }));
    expect(screen.queryByTestId("kaifan-join-undo")).not.toBeInTheDocument();
    expect(screen.queryByTestId("kaifan-join-mend")).not.toBeInTheDocument();
  });

  it("没接成、也没改回去：再试一次就在这里做，不去旧页面", async () => {
    answer("configuration_failed", "configuration_rollback_failed");
    answer("ready", "ready");
    const props = setup({ initialApp: "codex_desktop" });
    await ready();
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("还没完全改回原样"));
    fireEvent.click(screen.getByRole("button", { name: "再试一次" }));
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(activate).toHaveBeenCalledTimes(2);
  });
});

describe("接入：自己能解决的不问用户", () => {
  it("应用挪了地方：自己重新找一遍，找到了接着接", async () => {
    answer("tool_not_found", "tool_not_found");
    answer("ready", "ready");
    const props = setup({ initialApp: "codex_desktop" });
    await ready();
    const moved = target("codex_desktop");
    moved.installations[0].installationId = "codex_desktop-2";
    found([moved]);
    fireEvent.click(go());
    await waitFor(() => expect(props.onJoined).toHaveBeenCalled());
    expect(activate.mock.calls.map((call) => call[0].installationId)).toEqual([
      "codex_desktop-1",
      "codex_desktop-2",
    ]);
  });

  it("重新找了还是老地方：只找一次，照实说没找到", async () => {
    answer("tool_not_found", "tool_not_found");
    setup({ initialApp: "codex_desktop" });
    await ready();
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("没翻到"));
    expect(activate).toHaveBeenCalledTimes(1);
    expect(scan).toHaveBeenCalledTimes(2);
  });

  it("好几份里用户点名的那份不见了：不替他换成另一份", async () => {
    const copy = (
      installationId: string,
      label: string,
      recommended: boolean,
    ) => ({
      installationId,
      label,
      version: "1",
      supported: true,
      recommended,
    });
    found([
      target("claude_desktop", {
        status: "selection_required",
        installations: [
          copy("a", "系统应用", false),
          copy("b", "用户目录", true),
        ],
      } as Partial<ActivationTarget>),
    ]);
    answer("tool_not_found", "tool_not_found");
    const props = setup();
    await ready();
    fireEvent.click(screen.getByRole("button", { name: /系统应用/ }));
    found([
      target("claude_desktop", {
        installations: [copy("b", "用户目录", true)],
      } as Partial<ActivationTarget>),
    ]);
    fireEvent.click(go());
    await waitFor(() => expect(says()).toContain("没翻到"));
    expect(activate.mock.calls.map((call) => call[0].installationId)).toEqual([
      "a",
    ]);
    expect(props.onJoined).not.toHaveBeenCalled();
  });

  it("断网没下成：网络一恢复自己再下，不用回来再点", async () => {
    absentClaudeCode(() =>
      installing({
        phase: "failed",
        canCancel: false,
        reasonCode: "network_unavailable",
      }),
    );
    found([target("codex_desktop")]);
    setup({ initialApp: "claude_code" });
    fireEvent.click(await screen.findByRole("button", { name: /安装并接入/ }));
    await waitFor(() => expect(says()).toContain("没连上"));
    const starts = () =>
      installer.mock.calls.filter((call) => call[1] === "start");
    expect(starts()).toHaveLength(1);
    act(() => void window.dispatchEvent(new Event("online")));
    await waitFor(() => expect(starts()).toHaveLength(2));
  });
});

describe("角色登场", () => {
  const joined = {
    toolId: "claude_desktop" as const,
    who: "cla" as const,
    modelId: "claude-sonnet-4-5-20250929",
    opened: true,
    terminal: false,
    skipped: [] as string[],
  };
  const show = (patch: Partial<Parameters<typeof Reveal>[0]> = {}) => {
    const props = {
      joined,
      opening: false,
      openFailed: false,
      onOpen: vi.fn(),
      onHome: vi.fn(),
      ...patch,
    };
    render(<Reveal {...props} />);
    return props;
  };

  it("替用户打开了：说打开了，只留回首页", () => {
    const props = show();
    expect(screen.getByTestId("kaifan-reveal")).toHaveTextContent(
      "Claude Desktop 已经帮你打开了",
    );
    expect(screen.queryByRole("button", { name: /打开 Claude/ })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "回到首页" }));
    expect(props.onHome).toHaveBeenCalled();
  });

  it("只写好了设置：不说已经打开，给一个打开的按钮", () => {
    const props = show({ joined: { ...joined, opened: false } });
    const text = screen.getByTestId("kaifan-reveal").textContent ?? "";
    expect(text).toContain("设置写好啦");
    expect(text).not.toContain("已经帮你打开了");
    fireEvent.click(
      screen.getByRole("button", { name: /打开 Claude Desktop/ }),
    );
    expect(props.onOpen).toHaveBeenCalled();
  });

  it("没打开成、后端说得出原因：说那个原因和出路，不说笼统的那句", () => {
    show({
      joined: { ...joined, opened: false, why: "desktop_launch_access_denied" },
      openFailed: true,
    });
    const text = screen.getByTestId("kaifan-reveal").textContent ?? "";
    expect(text).toContain("系统拦住了这次启动");
    expect(text).not.toContain("没能替你打开");
  });

  it("没打开成：照实说，设置还在", () => {
    show({ joined: { ...joined, opened: false }, openFailed: true });
    expect(screen.getByTestId("kaifan-reveal")).toHaveTextContent(
      "没能帮你把 Claude Desktop 叫起来",
    );
  });

  it("WorkBuddy：我们只把型号放进它的列表，要在它那边选一下，照实说", () => {
    show({ joined: { ...joined, toolId: "workbuddy", modelId: "gpt-5" } });
    expect(screen.getByTestId("kaifan-reveal-pick")).toHaveTextContent(
      /型号列表里选 gpt-5（YesChoy 加进去的那一项）/,
    );
  });

  it("Claude Code、Codex：先说一声它们第一次打开会有几屏英文设置", () => {
    for (const toolId of ["claude_code", "codex_desktop"] as const) {
      show({ joined: { ...joined, toolId } });
      expect(screen.getByTestId("kaifan-reveal-first-run")).toHaveTextContent(
        "如果是第一次打开",
      );
      cleanup();
    }
    show();
    expect(screen.queryByTestId("kaifan-reveal-first-run")).toBeNull();
  });

  it("别的应用不用另外选型号：不多说这一句", () => {
    show();
    expect(screen.queryByTestId("kaifan-reveal-pick")).toBeNull();
  });

  it("终端里用的应用：说的是终端窗口", () => {
    show({ joined: { ...joined, toolId: "claude_code", terminal: true } });
    expect(screen.getByTestId("kaifan-reveal")).toHaveTextContent("终端窗口");
  });

  it("Codex 只装了命令行版：说的也是终端窗口，不说「Codex 已经打开」", () => {
    show({ joined: { ...joined, toolId: "codex_desktop", terminal: true } });
    const reveal = screen.getByTestId("kaifan-reveal");
    expect(reveal).toHaveTextContent("终端窗口");
    expect(reveal).not.toHaveTextContent("已经替你打开，现在可以直接用了");
  });

  it("名单里有型号这次没接上：要说出来，不当作全成了", () => {
    show({ joined: { ...joined, skipped: ["deepseek-v4-flash"] } });
    expect(screen.getByTestId("kaifan-reveal")).toHaveTextContent(
      /DeepSeek.*这次没接上/,
    );
  });

  it("没有刚接好的就不出现", () => {
    show({ joined: null });
    expect(screen.queryByTestId("kaifan-reveal")).toBeNull();
  });
});

describe("接入 Cursor++", () => {
  it("默认允许修改它的配置，可直接接入，取消勾选则会禁用接入按钮", async () => {
    found([target("cursorpp")]);
    setup({ initialApp: "cursorpp" });
    const consent = await screen.findByTestId("kaifan-join-cursorpp-consent");
    expect(consent.textContent).toContain("~/.ccursor/providers.json");
    const box = consent.querySelector("input") as HTMLInputElement;
    expect(box.checked).toBe(true);
    await ready();
    fireEvent.click(box);
    expect(box.checked).toBe(false);
    expect(go()).toBeDisabled();
    fireEvent.click(box);
    await ready();
    answer("connected", "connected");
    fireEvent.click(go());
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(1));
    expect(activate.mock.calls[0][0].toolId).toBe("cursorpp");
  });

  it("没装时保留风险说明和手动命令，默认允许通过本机 npx 一键安装并接入（也可取消勾选）", async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    found([target("cursorpp", { status: "not_found", installations: [] })]);
    installer.mockImplementation(async (toolId, action) => {
      if (action === "start") {
        return installing({
          toolId,
          phase: "installed",
          disposition: "created",
          canCancel: false,
          installationId: "cursorpp-home",
        });
      }
      return installing({
        toolId,
        jobId: "",
        phase: "idle",
        mode: "automatic",
        canCancel: false,
      });
    });
    setup({ initialApp: "cursorpp" });
    const note = await screen.findByTestId("kaifan-join-absent");
    expect(note.textContent).toContain("npx");
    expect(note.querySelector("button")).toBeNull();
    expect(screen.queryByTestId("kaifan-join-go")).toBeNull();

    const guide = screen.getByTestId("kaifan-join-cursorpp-guide");
    expect(guide).toHaveTextContent("Node.js 18");
    expect(guide).toHaveTextContent("npx @cometix/ccursor install");
    const risk = screen.getByTestId("kaifan-join-cursorpp-risk");
    expect(risk).toHaveTextContent(/改 Cursor 自己的程序文件/);
    expect(risk).toHaveTextContent(/使用条款/);
    expect(risk).toHaveTextContent("npx @cometix/ccursor uninstall");

    fireEvent.click(within(guide).getByRole("button", { name: "复制" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("npx @cometix/ccursor install"),
    );
    expect(
      await within(guide).findByRole("button", { name: "已复制" }),
    ).toBeTruthy();

    const installBtn = await screen.findByTestId("kaifan-join-install-go");
    const consent = screen.getByTestId("kaifan-join-cursorpp-consent");
    expect(consent.textContent).toContain("npx");
    const box = consent.querySelector("input") as HTMLInputElement;
    expect(box.checked).toBe(true);
    expect(installBtn).not.toBeDisabled();

    fireEvent.click(box);
    expect(installBtn).toBeDisabled();

    fireEvent.click(box);
    expect(installBtn).not.toBeDisabled();

    answer("connected", "connected");
    fireEvent.click(installBtn);
    await waitFor(() =>
      expect(installer).toHaveBeenCalledWith(
        "cursorpp",
        "start",
        "",
        expect.objectContaining({ lineId: expect.any(String) }),
      ),
    );
    await waitFor(() => expect(activate).toHaveBeenCalledTimes(1));
    expect(activate.mock.calls[0][0]).toMatchObject({
      toolId: "cursorpp",
      installationId: "cursorpp-home",
      installationJobId: "job-1",
    });
  });

  it("安装 Cursor++ 的常见前置报错会翻成对应提示", () => {
    const map = (reasonCode: string) =>
      installOutcome(
        installing({
          toolId: "cursorpp",
          phase: "failed",
          canCancel: false,
          reasonCode,
        }),
      );
    expect(map("node_required")).toMatchObject({
      kind: "installNodeRequired",
      action: "install",
    });
    expect(map("node_too_old")).toMatchObject({
      kind: "installNodeTooOld",
      action: "install",
    });
    expect(map("cursor_not_found")).toMatchObject({
      kind: "installCursorMissing",
      action: "install",
    });
    expect(map("cursor_install_access_denied")).toMatchObject({
      kind: "installAccessDenied",
      action: "install",
    });
  });

  it("装好了 Cursor++ 就不再出安装步骤", async () => {
    found([target("cursorpp")]);
    setup({ initialApp: "cursorpp" });
    await screen.findByTestId("kaifan-join-cursorpp-consent");
    expect(screen.queryByTestId("kaifan-join-cursorpp-guide")).toBeNull();
  });

  // 连的这一家只带得动一部分人：以前灰掉的卡片点不了，也没有去换一家的路。
  it("这个站只有一部分同学：说清一次只能连一家，给一个去换一家厂商的按钮", async () => {
    found([target("claude_desktop")]);
    const { onReconnect } = setup();
    const note = await screen.findByTestId("kaifan-join-switch-vendor");
    expect(note).toHaveTextContent("一次只能连一家");
    expect(note).toHaveTextContent("已经接好的应用照旧用原来那家");
    fireEvent.click(within(note).getByRole("button", { name: /换一家厂商/ }));
    expect(onReconnect).toHaveBeenCalledTimes(1);
  });

  it("一个同学都没有时只提示去授权登录，不再多一条换厂商", async () => {
    found([target("claude_desktop")]);
    setup({ models: [] });
    await screen.findByTestId("kaifan-join-auth-prompt");
    expect(screen.queryByTestId("kaifan-join-switch-vendor")).toBeNull();
  });

  it("所有同学都不可选时提示用户授权登录，点按钮直达授权连接", async () => {
    found([target("claude_desktop")]);
    const { onReconnect } = setup({ models: [] });
    const prompt = await screen.findByTestId("kaifan-join-auth-prompt");
    expect(prompt).toHaveTextContent("请先授权登录");
    // 一个同学都没有：照旧全摆着（点不了），不留一块空白。
    expect(screen.getByRole("button", { name: /橘子 CLAUDE/ })).toBeDisabled();
    expect(
      screen.getByRole("button", { name: /小鲸 DEEPSEEK/ }),
    ).toBeDisabled();
    expect(screen.getByTestId("kaifan-join-summary")).toHaveTextContent(
      "请先授权登录",
    );
    fireEvent.click(within(prompt).getByRole("button", { name: /去授权登录/ }));
    expect(onReconnect).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByTestId("kaifan-join-auth-go"));
    expect(onReconnect).toHaveBeenCalledTimes(2);
  });
});
