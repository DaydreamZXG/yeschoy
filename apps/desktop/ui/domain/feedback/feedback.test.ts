import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { decodeFeedbackReceipt, submitFeedback } from "./feedback";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("反馈提交领域接口", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  it("提交合规的反馈：带 schemaVersion 和 requestId，去掉空选填项，解出 issue 编号", async () => {
    vi.mocked(invoke).mockImplementation(async (_command, args) => {
      const request = (args as { request: { requestId: string } }).request;
      return {
        schemaVersion: 1,
        requestId: request.requestId,
        issueNumber: 88,
      };
    });

    const receipt = await submitFeedback({
      kind: "bug",
      title: "  启动后无响应  ",
      body: "  点击接入按钮卡住  ",
      contact: "   ",
      diagnostics: "client 0.5.12",
    });

    expect(receipt).toEqual({ issueNumber: 88 });
    expect(invoke).toHaveBeenCalledWith("feedback_submit", {
      request: {
        schemaVersion: 1,
        requestId: expect.stringMatching(/^feedback-/),
        kind: "bug",
        title: "启动后无响应",
        body: "点击接入按钮卡住",
        diagnostics: "client 0.5.12",
      },
    });
  });

  it("原生侧返回固定原因码时原样抛出，未知异常归一化为 unknown_error", async () => {
    vi.mocked(invoke).mockRejectedValueOnce("feedback_rate_limited");
    await expect(
      submitFeedback({ kind: "experience", title: "建议", body: "内容" }),
    ).rejects.toBe("feedback_rate_limited");

    vi.mocked(invoke).mockRejectedValueOnce(new Error("boom"));
    await expect(
      submitFeedback({ kind: "experience", title: "建议", body: "内容" }),
    ).rejects.toBe("unknown_error");
  });

  it("严格解码：字段不对、requestId 不回显或编号无效一律拒收", () => {
    expect(() =>
      decodeFeedbackReceipt(
        { schemaVersion: 1, requestId: "other", issueNumber: 1 },
        "feedback-1",
      ),
    ).toThrow("feedback_bad_response");
    expect(() =>
      decodeFeedbackReceipt(
        { schemaVersion: 2, requestId: "feedback-1", issueNumber: 1 },
        "feedback-1",
      ),
    ).toThrow("feedback_bad_response");
    expect(() =>
      decodeFeedbackReceipt(
        {
          schemaVersion: 1,
          requestId: "feedback-1",
          issueNumber: 1,
          extra: true,
        },
        "feedback-1",
      ),
    ).toThrow("feedback_bad_response");
    expect(() =>
      decodeFeedbackReceipt(
        { schemaVersion: 1, requestId: "feedback-1", issueNumber: 0 },
        "feedback-1",
      ),
    ).toThrow("feedback_bad_response");
  });
});
