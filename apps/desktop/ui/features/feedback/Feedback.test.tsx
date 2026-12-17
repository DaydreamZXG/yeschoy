import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Feedback } from "./Feedback";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../platform/sound/sound", () => ({
  sound: { pop: vi.fn(), whoosh: vi.fn(), sad: vi.fn(), squeak: vi.fn() },
  prefersCalm: () => true,
}));

const diagnose = vi.fn<() => Promise<string>>();
const onClose = vi.fn();

const show = (open = true) =>
  render(
    <Feedback open={open} who="gpt" onDiagnose={diagnose} onClose={onClose} />,
  );

beforeEach(() => {
  vi.mocked(invoke).mockReset();
  diagnose.mockReset().mockResolvedValue("YesChoy diagnostics\nclient 0.5.12");
  onClose.mockReset();
});

describe("Feedback", () => {
  it("提交 Bug 反馈默认附带诊断信息，成功后显示编号并允许再提一条", async () => {
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "feedback_submit") {
        const req = (args as { request: { requestId: string } }).request;
        return {
          schemaVersion: 1,
          requestId: req.requestId,
          issueNumber: 109,
        };
      }
      return [];
    });

    show();
    const submit = screen.getByTestId("kaifan-feedback-submit");
    expect((submit as HTMLButtonElement).disabled).toBe(true);

    fireEvent.change(screen.getByTestId("kaifan-feedback-title"), {
      target: { value: "接入 Codex 失败" },
    });
    fireEvent.change(screen.getByTestId("kaifan-feedback-body"), {
      target: { value: "点了立即接入后报错。" },
    });
    fireEvent.change(screen.getByTestId("kaifan-feedback-contact"), {
      target: { value: "me@example.com" },
    });
    expect((submit as HTMLButtonElement).disabled).toBe(false);

    fireEvent.click(submit);

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("feedback_submit", {
        request: {
          schemaVersion: 1,
          requestId: expect.stringMatching(/^feedback-/),
          kind: "bug",
          title: "接入 Codex 失败",
          body: "点了立即接入后报错。",
          contact: "me@example.com",
          diagnostics: "YesChoy diagnostics\nclient 0.5.12",
        },
      }),
    );
    expect(diagnose).toHaveBeenCalledTimes(1);
    const receipt = await screen.findByTestId("kaifan-feedback-receipt");
    expect(receipt).toHaveTextContent("#109");

    fireEvent.click(screen.getByTestId("kaifan-feedback-another"));
    expect(
      (screen.getByTestId("kaifan-feedback-title") as HTMLInputElement).value,
    ).toBe("");
  });

  it("切到体验建议默认不附带诊断信息", async () => {
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "feedback_submit") {
        const req = (args as { request: { requestId: string } }).request;
        return {
          schemaVersion: 1,
          requestId: req.requestId,
          issueNumber: 12,
        };
      }
      return [];
    });

    show();
    fireEvent.click(screen.getByTestId("kaifan-feedback-experience"));
    expect(
      screen
        .getByTestId("kaifan-feedback-diag-switch")
        .getAttribute("aria-checked"),
    ).toBe("false");

    fireEvent.change(screen.getByTestId("kaifan-feedback-title"), {
      target: { value: "希望能搜索模型" },
    });
    fireEvent.change(screen.getByTestId("kaifan-feedback-body"), {
      target: { value: "模型多的时候不太好找。" },
    });
    fireEvent.click(screen.getByTestId("kaifan-feedback-submit"));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("feedback_submit", {
        request: {
          schemaVersion: 1,
          requestId: expect.stringMatching(/^feedback-/),
          kind: "experience",
          title: "希望能搜索模型",
          body: "模型多的时候不太好找。",
        },
      }),
    );
    expect(diagnose).not.toHaveBeenCalled();
  });

  it("提交失败：保留已写内容，展示具体原因和错误码", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "feedback_submit") throw "feedback_rate_limited";
      return [];
    });

    show();
    fireEvent.change(screen.getByTestId("kaifan-feedback-title"), {
      target: { value: "测试限流" },
    });
    fireEvent.change(screen.getByTestId("kaifan-feedback-body"), {
      target: { value: "连续提交被拦。" },
    });
    fireEvent.click(screen.getByTestId("kaifan-feedback-submit"));

    expect(await screen.findByText(/提交太频繁/)).toBeTruthy();
    expect(
      (screen.getByTestId("kaifan-feedback-title") as HTMLInputElement).value,
    ).toBe("测试限流");
    expect(
      (screen.getByTestId("kaifan-feedback-body") as HTMLTextAreaElement).value,
    ).toBe("连续提交被拦。");
  });

  it("点退路链接会在浏览器打开 GitHub，打不开时直说", async () => {
    vi.mocked(invoke).mockResolvedValueOnce(null);
    show();
    fireEvent.click(screen.getByTestId("kaifan-feedback-github"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("feedback_open", { kind: "bug" }),
    );

    vi.mocked(invoke).mockRejectedValueOnce("browser_unavailable");
    fireEvent.click(screen.getByTestId("kaifan-feedback-github"));
    expect(await screen.findByText(/没能打开浏览器/)).toBeTruthy();
  });

  it("填了内容时点遮罩外面不会误关抽屉", () => {
    show();
    const backdrop = screen.getByTestId("kaifan-feedback");
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.change(screen.getByTestId("kaifan-feedback-title"), {
      target: { value: "写到一半" },
    });
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
