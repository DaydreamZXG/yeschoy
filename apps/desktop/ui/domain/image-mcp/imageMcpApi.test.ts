import { describe, expect, it } from "vitest";
import type { AccountModel } from "../account/session";
import {
  classifyImageModel,
  inferImageProtocol,
  isImageGenerationModel,
} from "../model-profiles/profile";
import {
  buildAutoImageMcpInput,
  buildImageModelCandidates,
  decodeImageMcpConfigureResult,
  decodeImageMcpDisconnectResult,
  decodeImageMcpStatus,
  supportsAutoImageMcp,
} from "./imageMcpApi";

function stubModel(
  id: string,
  endpoints: string[] = [],
  groups: string[] = ["default"],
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

describe("image model classification & protocol inference", () => {
  it("recognizes OpenAI, Flux, Imagen, MJ, Seedream and never hides chat models", () => {
    expect(isImageGenerationModel("gpt-image-1.5")).toBe(true);
    expect(isImageGenerationModel("dall-e-3")).toBe(true);
    expect(isImageGenerationModel("black-forest-labs/flux-1.1-pro")).toBe(true);
    expect(isImageGenerationModel("imagen-3.0-generate-002")).toBe(true);
    expect(isImageGenerationModel("gemini-2.5-flash-image-preview")).toBe(true);
    expect(isImageGenerationModel("mj_imagine")).toBe(true);
    expect(isImageGenerationModel("mj-fast")).toBe(true);
    expect(isImageGenerationModel("niji-6")).toBe(true);
    expect(isImageGenerationModel("doubao-seedream-3-0-t2i")).toBe(true);
    expect(isImageGenerationModel("doubao-seededit-3-0-i2i")).toBe(true);
    expect(isImageGenerationModel("gpt-4o-image")).toBe(true);
    expect(isImageGenerationModel("sora_image")).toBe(true);
    expect(isImageGenerationModel("kling-image-v2")).toBe(true);
    expect(isImageGenerationModel("wan2.1-t2i-turbo")).toBe(true);
    expect(isImageGenerationModel("z-image-turbo")).toBe(true);
    expect(isImageGenerationModel("hunyuan-image-v2")).toBe(true);
    expect(isImageGenerationModel("custom-art-v1", ["midjourney"])).toBe(true);
    expect(
      isImageGenerationModel("station-draw-pro", [
        "openai",
        "image-generation",
      ]),
    ).toBe(true);

    expect(isImageGenerationModel("gpt-4o", ["openai"])).toBe(false);
    expect(
      isImageGenerationModel("gpt-4o", ["openai", "image-generation"]),
    ).toBe(false);
    expect(
      isImageGenerationModel("claude-sonnet-4-5", [
        "anthropic",
        "image-generation",
      ]),
    ).toBe(false);
    expect(
      isImageGenerationModel("gemini-2.5-pro", ["gemini", "image-generation"]),
    ).toBe(false);
    expect(
      isImageGenerationModel("deepseek-v4-flash", [
        "openai",
        "image-generation",
      ]),
    ).toBe(false);
    expect(
      isImageGenerationModel("text-embedding-3-large", ["image-generation"]),
    ).toBe(false);
    expect(isImageGenerationModel("whisper-1", ["image-generation"])).toBe(
      false,
    );
  });

  it("reports detection source for endpoint, rule, and combined matches", () => {
    expect(
      classifyImageModel("gpt-image-1.5", ["openai", "image-generation"]),
    ).toEqual({
      isImage: true,
      source: "endpoint_and_rule",
      protocol: "openai_images",
    });
    expect(
      classifyImageModel("station-draw-pro", ["openai", "image-generation"]),
    ).toEqual({
      isImage: true,
      source: "endpoint",
      protocol: "openai_images",
    });
    expect(classifyImageModel("flux-1.1-pro", ["openai"])).toEqual({
      isImage: true,
      source: "rule",
      protocol: "openai_images",
    });
    expect(classifyImageModel("mj_imagine", ["midjourney"])).toEqual({
      isImage: true,
      source: "endpoint_and_rule",
      protocol: "mj_async",
    });
    expect(
      classifyImageModel("gpt-4o", ["openai", "image-generation"]),
    ).toEqual({
      isImage: false,
      source: null,
      protocol: "openai_images",
    });
  });

  it("infers openai_images vs mj_async accurately", () => {
    expect(inferImageProtocol("gpt-image-1.5", ["openai"])).toBe(
      "openai_images",
    );
    expect(inferImageProtocol("flux-pro", ["openai"])).toBe("openai_images");
    expect(inferImageProtocol("mj_imagine", [])).toBe("mj_async");
    expect(inferImageProtocol("midjourney-v6", [])).toBe("mj_async");
    expect(inferImageProtocol("niji-6", [])).toBe("mj_async");
    expect(inferImageProtocol("station-art", ["midjourney"])).toBe("mj_async");
  });

  it("builds deduplicated image model candidates with matchSource and groups", () => {
    const candidates = buildImageModelCandidates([
      stubModel("claude-sonnet-4-5", ["anthropic"]),
      stubModel("gpt-4o", ["openai", "image-generation"]),
      stubModel(
        "gpt-image-1.5",
        ["openai", "image-generation"],
        ["default", "vip"],
      ),
      stubModel("station-draw-pro", ["openai", "image-generation"], ["art"]),
      stubModel("flux-1.1-pro", ["openai"], ["default"]),
      stubModel("mj_imagine", ["midjourney"], ["mj"]),
      stubModel("gpt-image-1.5", ["openai"], ["default"]),
    ]);
    expect(candidates).toHaveLength(4);
    expect(candidates[0]).toMatchObject({
      modelId: "gpt-image-1.5",
      protocol: "openai_images",
      matchSource: "endpoint_and_rule",
      defaultGroup: "default",
      groups: ["default", "vip"],
    });
    expect(candidates[1]).toMatchObject({
      modelId: "station-draw-pro",
      protocol: "openai_images",
      matchSource: "endpoint",
      defaultGroup: "art",
    });
    expect(candidates[2]).toMatchObject({
      modelId: "flux-1.1-pro",
      protocol: "openai_images",
      matchSource: "rule",
      defaultGroup: "default",
    });
    expect(candidates[3]).toMatchObject({
      modelId: "mj_imagine",
      protocol: "mj_async",
      matchSource: "endpoint_and_rule",
      defaultGroup: "mj",
    });
  });

  it("builds auto image MCP input only when models have non-appOnly billing groups", () => {
    expect(supportsAutoImageMcp("codex_desktop")).toBe(true);
    expect(supportsAutoImageMcp("claude_code")).toBe(true);
    expect(supportsAutoImageMcp("workbuddy")).toBe(false);
    expect(supportsAutoImageMcp("claude_desktop")).toBe(false);

    // 只有对话模型时返回 null
    expect(
      buildAutoImageMcpInput([stubModel("claude-sonnet-4-5", ["anthropic"])]),
    ).toBeNull();

    // 生图模型没有任何计费分组，或全都是 appOnly 分组时返回 null
    const noGroup = stubModel(
      "gpt-image-2",
      ["openai", "image-generation"],
      [],
    );
    const appOnlyOnly: AccountModel = {
      ...stubModel("flux-1.1-pro", ["openai"], ["client-only"]),
      billing: {
        groups: [
          {
            id: "client-only",
            description: "",
            ratio: 1,
            plan: {
              label: "App only",
              currency: "CNY",
              appOnly: true,
              subscription: false,
            },
          },
        ],
        baseInputUsd: null,
        baseOutputUsd: null,
        requestUsd: 0.04,
        expression: "",
      },
    };
    expect(buildAutoImageMcpInput([noGroup, appOnlyOnly])).toBeNull();

    // 同时存在 appOnly 分组与可用分组时，跳过 appOnly 选可用分组，最多取 4 个
    const mixed: AccountModel = {
      ...stubModel("gpt-image-2", ["openai", "image-generation"], []),
      billing: {
        groups: [
          {
            id: "client-only",
            description: "",
            ratio: 1,
            plan: {
              label: "App only",
              currency: "CNY",
              appOnly: true,
              subscription: false,
            },
          },
          { id: "image生图分组", description: "", ratio: 1 },
        ],
        baseInputUsd: null,
        baseOutputUsd: null,
        requestUsd: 0.04,
        expression: "",
      },
    };
    const auto = buildAutoImageMcpInput([
      stubModel("gpt-5.4", ["openai-response"], ["default"]),
      mixed,
      stubModel("mj_imagine", ["midjourney"], ["mj"]),
    ]);
    expect(auto).toEqual({
      defaultModel: "gpt-image-2",
      models: [
        {
          modelId: "gpt-image-2",
          billingGroup: "image生图分组",
          protocol: "openai_images",
          supportedEndpointTypes: ["openai", "image-generation"],
        },
        {
          modelId: "mj_imagine",
          billingGroup: "mj",
          protocol: "mj_async",
          supportedEndpointTypes: ["midjourney"],
        },
      ],
    });
  });
});

describe("imageMcpApi strict IPC decoders", () => {
  const validStatus = {
    schemaVersion: 1,
    requestId: "req-1",
    configured: true,
    lineId: "mainland_optimized",
    origin: "https://yeschoy.com",
    defaultModel: "gpt-image-1.5",
    models: [
      {
        modelId: "gpt-image-1.5",
        billingGroup: "default",
        protocol: "openai_images",
      },
    ],
    clients: [
      {
        client: "claude_code",
        supported: true,
        detected: true,
        connected: true,
        needsRepair: false,
        requiresRestart: false,
      },
    ],
  };

  it("decodes valid status, configure, and disconnect responses", () => {
    expect(decodeImageMcpStatus(validStatus, "req-1").defaultModel).toBe(
      "gpt-image-1.5",
    );
    expect(
      decodeImageMcpConfigureResult(
        {
          schemaVersion: 1,
          requestId: "req-1",
          status: validStatus,
          appliedClients: ["claude_code"],
          restartRequiredClients: [],
        },
        "req-1",
      ).appliedClients,
    ).toEqual(["claude_code"]);
    expect(
      decodeImageMcpDisconnectResult(
        {
          schemaVersion: 1,
          requestId: "req-1",
          status: { ...validStatus, configured: false, models: [] },
          restoredClients: ["claude_code"],
          preservedClients: [],
        },
        "req-1",
      ).restoredClients,
    ).toEqual(["claude_code"]);
  });

  it("rejects mismatched requestId or unknown keys", () => {
    expect(() => decodeImageMcpStatus(validStatus, "other")).toThrow(
      "invalid_image_mcp_response",
    );
    expect(() =>
      decodeImageMcpStatus({ ...validStatus, extraField: true }, "req-1"),
    ).toThrow("invalid_image_mcp_response");
  });
});
