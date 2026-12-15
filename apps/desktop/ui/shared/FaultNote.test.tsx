import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "../platform/i18n";
import type { ReportedFault } from "../platform/diagnostics/faults";
import { FaultNote } from "./FaultNote";

const mockFaultText = vi.hoisted(() => vi.fn());
vi.mock("../platform/diagnostics/format", () => ({
  faultText: (...args: unknown[]) => mockFaultText(...args),
}));

const sampleFault = (): ReportedFault => ({
  area: "join",
  tool: "codex_desktop",
  version: "",
  model: "",
  group: "",
  line: "",
  status: "configuration_failed",
  code: "recovery_storage_unavailable",
  atEpochMs: 1_700_000_000_000,
  context: Promise.resolve([]),
});

const originalExecCommand = document.execCommand;

beforeEach(() => {
  mockFaultText.mockReset();
  mockFaultText.mockResolvedValue(
    "YesChoy 0.5.8 · recovery_storage_unavailable",
  );
});

afterEach(() => {
  document.execCommand = originalExecCommand;
  vi.restoreAllMocks();
});

describe("FaultNote 复制诊断信息", () => {
  it("预取文本后点击即可通过 Clipboard API 复制成功", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    render(<FaultNote fault={sampleFault()} />);
    await waitFor(() => expect(mockFaultText).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByTestId("kaifan-fault-copy"));

    await waitFor(() =>
      expect(screen.getByTestId("kaifan-fault-copy")).toHaveTextContent(
        "已复制",
      ),
    );
    expect(writeText).toHaveBeenCalledWith(
      "YesChoy 0.5.8 · recovery_storage_unavailable",
    );
  });

  it("Clipboard API 失败时自动降级 execCommand 复制成功", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("NotAllowedError"));
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const execCommand = vi.fn().mockReturnValue(true);
    document.execCommand = execCommand;

    render(<FaultNote fault={sampleFault()} />);
    await waitFor(() => expect(mockFaultText).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByTestId("kaifan-fault-copy"));

    await waitFor(() =>
      expect(screen.getByTestId("kaifan-fault-copy")).toHaveTextContent(
        "已复制",
      ),
    );
    expect(execCommand).toHaveBeenCalledWith("copy");
  });

  it("两种方式都失败时显示重试，再次点击可重新复制成功", async () => {
    const writeText = vi
      .fn()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValueOnce(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    document.execCommand = vi.fn().mockReturnValue(false);

    render(<FaultNote fault={sampleFault()} />);
    await waitFor(() => expect(mockFaultText).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByTestId("kaifan-fault-copy"));
    await waitFor(() =>
      expect(screen.getByTestId("kaifan-fault-copy")).toHaveTextContent(
        "没复制上，再点一次",
      ),
    );

    fireEvent.click(screen.getByTestId("kaifan-fault-copy"));
    await waitFor(() =>
      expect(screen.getByTestId("kaifan-fault-copy")).toHaveTextContent(
        "已复制",
      ),
    );
  });
});
