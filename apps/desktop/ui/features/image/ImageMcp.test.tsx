import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import type { AccountModel } from "../../domain/account/session";
import { ImageMcp } from "./ImageMcp";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../platform/sound/sound", () => ({
  sound: { ok: vi.fn(), sad: vi.fn(), pop: vi.fn(), whoosh: vi.fn() },
  prefersCalm: () => true,
}));

const mockedInvoke = vi.mocked(invoke);

function makeModel(
  id: string,
  endpoints: string[],
  groups = ["default"],
): AccountModel {
  return {
    id,
    description: "",
    billingMode: "per_request",
    supportedEndpointTypes: endpoints,
    pricingAvailable: true,
    officialInputCnyPerMillion: "",
    officialOutputCnyPerMillion: "",
    actualInputCnyPerMillion: "",
    actualOutputCnyPerMillion: "",
    billing: {
      groups: groups.map((g) => ({ id: g, description: "", ratio: 1 })),
      baseInputUsd: null,
      baseOutputUsd: null,
      requestUsd: 0.04,
      expression: "",
    },
  };
}

function makeStatus(requestId: string, connectedClients: string[] = []) {
  return {
    schemaVersion: 1,
    requestId,
    configured: connectedClients.length > 0,
    lineId: connectedClients.length > 0 ? "mainland_optimized" : null,
    origin: connectedClients.length > 0 ? "https://yeschoy.com" : null,
    defaultModel: connectedClients.length > 0 ? "gpt-image-1.5" : null,
    models:
      connectedClients.length > 0
        ? [
            {
              modelId: "gpt-image-1.5",
              billingGroup: "default",
              protocol: "openai_images",
            },
          ]
        : [],
    clients: [
      "claude_code",
      "codex",
      "cursor",
      "claude_desktop",
      "opencode",
    ].map((client) => ({
      client,
      supported: true,
      detected: client === "claude_code" || client === "cursor",
      connected: connectedClients.includes(client),
      needsRepair: false,
      requiresRestart:
        client === "codex" ||
        client === "cursor" ||
        client === "claude_desktop",
    })),
  };
}

describe("ImageMcp drawer", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
  });

  it("prompts to connect station when signed out", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      const reqId = (args as { request?: { requestId?: string } })?.request
        ?.requestId;
      if (cmd === "image_mcp_status_get") return makeStatus(reqId ?? "");
      return null;
    });

    const onConnect = vi.fn();
    render(
      <ImageMcp
        open
        who="gpt"
        reach="out"
        lineId="mainland_optimized"
        models={[]}
        onConnect={onConnect}
        onClose={vi.fn()}
      />,
    );

    const btn = await screen.findByTestId("kaifan-image-connect-station");
    fireEvent.click(btn);
    expect(onConnect).toHaveBeenCalledTimes(1);
  });

  it("auto-selects station image models and detected tools, then connects in one click", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      const req = (args as { request?: Record<string, unknown> })?.request;
      const reqId = String(req?.requestId ?? "");
      if (cmd === "image_mcp_status_get") return makeStatus(reqId, []);
      if (cmd === "image_mcp_configure") {
        const applied = req?.clients as string[];
        return {
          schemaVersion: 1,
          requestId: reqId,
          status: makeStatus(reqId, applied),
          appliedClients: applied,
          restartRequiredClients: applied.filter((c) => c === "cursor"),
        };
      }
      if (cmd === "app_clipboard_write") return null;
      return null;
    });

    render(
      <ImageMcp
        open
        who="gpt"
        reach="ok"
        lineId="mainland_optimized"
        models={[
          makeModel("claude-sonnet-4-5", ["anthropic"]),
          makeModel("gpt-4o", ["openai", "image-generation"]),
          makeModel(
            "gpt-image-1.5",
            ["openai", "image-generation"],
            ["image生图分组", "vip"],
          ),
          makeModel(
            "station-draw-pro",
            ["openai", "image-generation"],
            ["image生图分组", "vip"],
          ),
          makeModel("flux-1.1-pro", ["openai"], ["default"]),
        ]}
        onConnect={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    await screen.findByTestId("kaifan-image-model-gpt-image-1.5");
    expect(
      screen.getByTestId("kaifan-image-model-station-draw-pro"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("kaifan-image-model-flux-1.1-pro"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("kaifan-image-model-claude-sonnet-4-5"),
    ).toBeNull();
    expect(screen.queryByTestId("kaifan-image-model-gpt-4o")).toBeNull();
    // 不再展示协议下拉框或 Midjourney 异步选项
    expect(screen.queryByTestId("kaifan-image-proto-gpt-image-1.5")).toBeNull();
    expect(screen.queryByText("Midjourney 异步")).toBeNull();
    expect(
      screen.getByTestId("kaifan-image-source-gpt-image-1.5"),
    ).toHaveAttribute("data-source", "endpoint_and_rule");
    expect(
      screen.getByTestId("kaifan-image-source-station-draw-pro"),
    ).toHaveAttribute("data-source", "endpoint");

    // 顶部胶囊可一键切换所有支持该分组的模型，行内胶囊也可按型号单独微调
    fireEvent.click(screen.getByTestId("kaifan-image-group-all-vip"));
    expect(screen.getByTestId("kaifan-image-group-all-vip")).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(
      screen.getByTestId("kaifan-image-group-gpt-image-1.5-vip"),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByTestId("kaifan-image-group-station-draw-pro-vip"),
    ).toHaveAttribute("aria-checked", "true");
    // 单独把 station-draw-pro 切回 image生图分组
    fireEvent.click(
      screen.getByTestId("kaifan-image-group-station-draw-pro-image生图分组"),
    );

    const applyBtn = screen.getByTestId("kaifan-image-apply");
    await waitFor(() => expect(applyBtn).not.toBeDisabled());
    fireEvent.click(applyBtn);

    await screen.findByTestId("kaifan-image-restart-banner");
    expect(mockedInvoke).toHaveBeenCalledWith(
      "image_mcp_configure",
      expect.objectContaining({
        request: expect.objectContaining({
          lineId: "mainland_optimized",
          defaultModel: "gpt-image-1.5",
          clients: expect.arrayContaining(["claude_code", "cursor"]),
          models: expect.arrayContaining([
            expect.objectContaining({
              modelId: "gpt-image-1.5",
              billingGroup: "vip",
              protocol: "openai_images",
            }),
            expect.objectContaining({
              modelId: "station-draw-pro",
              billingGroup: "image生图分组",
              protocol: "openai_images",
            }),
            expect.objectContaining({
              modelId: "flux-1.1-pro",
              billingGroup: "default",
              protocol: "openai_images",
            }),
          ]),
        }),
      }),
    );

    const copyBtn = screen.getByTestId("kaifan-image-copy-prompt");
    fireEvent.click(copyBtn);
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith(
        "app_clipboard_write",
        expect.any(Object),
      ),
    );
  });

  it("allows adding a custom image model and disconnecting all clients", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      const req = (args as { request?: Record<string, unknown> })?.request;
      const reqId = String(req?.requestId ?? "");
      if (cmd === "image_mcp_status_get")
        return makeStatus(reqId, ["claude_code"]);
      if (cmd === "image_mcp_disconnect") {
        return {
          schemaVersion: 1,
          requestId: reqId,
          status: makeStatus(reqId, []),
          restoredClients: ["claude_code"],
          preservedClients: [],
        };
      }
      return null;
    });

    render(
      <ImageMcp
        open
        who="gpt"
        reach="ok"
        lineId="mainland_optimized"
        models={[]}
        onConnect={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const input = await screen.findByTestId("kaifan-image-custom-input");
    fireEvent.change(input, { target: { value: "flux-1.1-pro" } });
    fireEvent.click(screen.getByTestId("kaifan-image-custom-add"));
    expect(
      screen.getByTestId("kaifan-image-model-flux-1.1-pro"),
    ).toBeInTheDocument();

    const disconnectAll = screen.getByTestId("kaifan-image-disconnect-all");
    fireEvent.click(disconnectAll);

    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith(
        "image_mcp_disconnect",
        expect.objectContaining({
          request: expect.objectContaining({ client: null }),
        }),
      ),
    );
  });

  it("shows a single group badge and inherits the station image group for custom models", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      const req = (args as { request?: Record<string, unknown> })?.request;
      const reqId = String(req?.requestId ?? "");
      if (cmd === "image_mcp_status_get") return makeStatus(reqId, []);
      if (cmd === "image_mcp_configure") {
        const applied = req?.clients as string[];
        return {
          schemaVersion: 1,
          requestId: reqId,
          status: makeStatus(reqId, applied),
          appliedClients: applied,
          restartRequiredClients: [],
        };
      }
      return null;
    });

    render(
      <ImageMcp
        open
        who="gpt"
        reach="ok"
        lineId="mainland_optimized"
        models={[
          makeModel(
            "gpt-image-2-4k",
            ["openai", "image-generation"],
            ["image生图分组"],
          ),
          makeModel(
            "gpt-image-2.5",
            ["openai", "image-generation"],
            ["image生图分组"],
          ),
        ]}
        onConnect={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const summary = await screen.findByTestId("kaifan-image-group-summary");
    expect(summary).toHaveTextContent("image生图分组");
    expect(summary).toHaveTextContent("2 个模型");
    expect(screen.queryByRole("combobox")).toBeNull();

    fireEvent.change(screen.getByTestId("kaifan-image-custom-input"), {
      target: { value: "gpt-image-custom" },
    });
    fireEvent.click(screen.getByTestId("kaifan-image-custom-add"));

    const applyBtn = screen.getByTestId("kaifan-image-apply");
    await waitFor(() => expect(applyBtn).not.toBeDisabled());
    fireEvent.click(applyBtn);

    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith(
        "image_mcp_configure",
        expect.objectContaining({
          request: expect.objectContaining({
            models: expect.arrayContaining([
              expect.objectContaining({
                modelId: "gpt-image-custom",
                billingGroup: "image生图分组",
                protocol: "openai_images",
              }),
            ]),
          }),
        }),
      ),
    );
  });

  it("surfaces Error.message reason codes like invalid_image_mcp_response instead of unknown_error", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      const reqId = (args as { request?: { requestId?: string } })?.request
        ?.requestId;
      if (cmd === "image_mcp_status_get") {
        // 故意塞一个未知客户端名触发解码器抛 Error("invalid_image_mcp_response")
        return {
          ...makeStatus(reqId ?? "", []),
          clients: [
            {
              client: "open_code",
              supported: true,
              detected: false,
              connected: false,
              needsRepair: false,
              requiresRestart: false,
            },
          ],
        };
      }
      return null;
    });

    render(
      <ImageMcp
        open
        who="gpt"
        reach="ok"
        lineId="mainland_optimized"
        models={[]}
        onConnect={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    await waitFor(() =>
      expect(screen.getByText(/返回格式不匹配/)).toBeInTheDocument(),
    );
    expect(screen.getByText(/invalid_image_mcp_response/)).toBeInTheDocument();
  });
});
