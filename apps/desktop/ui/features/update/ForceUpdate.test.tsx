import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import "../../platform/i18n";
import {
  idleUpdateProjection,
  type UpdateProjection,
} from "../../domain/update/contract";
import { quitDesktopAssistant } from "../../platform/ipc/desktop";
import { ForceUpdate } from "./ForceUpdate";

vi.mock("../../platform/ipc/desktop", () => ({
  quitDesktopAssistant: vi.fn(),
}));

const forcedProjection = (
  patch: Partial<UpdateProjection> = {},
): UpdateProjection => ({
  ...idleUpdateProjection(),
  requestId: "update-check-1",
  phase: "available",
  currentVersion: "0.5.13",
  availableVersion: "0.6.0",
  notes: "重要协议升级与本地缓存优化。",
  reasonCode: "update_available",
  mandatory: true,
  minVersion: "0.6.0",
  ...patch,
});

describe("强制更新阻断弹窗", () => {
  beforeEach(() => {
    vi.mocked(quitDesktopAssistant).mockReset();
    vi.mocked(quitDesktopAssistant).mockResolvedValue({ status: "exiting" });
  });

  it("未开启时不渲染", () => {
    render(
      <ForceUpdate
        open={false}
        who="gpt"
        projection={forcedProjection()}
        onInstall={vi.fn()}
        onCheck={vi.fn()}
      />,
    );
    expect(screen.queryByTestId("kaifan-force-update")).not.toBeInTheDocument();
  });

  it("展示版本号与更新说明，支持立即更新与退出，且按 Esc 不会关闭", () => {
    const onInstall = vi.fn();
    const onCheck = vi.fn();
    render(
      <ForceUpdate
        open
        who="gpt"
        projection={forcedProjection()}
        onInstall={onInstall}
        onCheck={onCheck}
      />,
    );

    const sheet = screen.getByTestId("kaifan-force-update");
    expect(sheet).toHaveTextContent("v0.5.13 → v0.6.0");
    expect(sheet).toHaveTextContent("重要协议升级与本地缓存优化。");

    fireEvent.keyDown(sheet, { key: "Escape" });
    expect(screen.getByTestId("kaifan-force-update")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "立即更新并重启" }));
    expect(onInstall).toHaveBeenCalledTimes(1);
    expect(onCheck).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "退出客户端" }));
    expect(quitDesktopAssistant).toHaveBeenCalledTimes(1);
    expect(quitDesktopAssistant).toHaveBeenCalledWith(false);
  });

  it("下载中展示进度条和百分比，主按钮禁用", () => {
    render(
      <ForceUpdate
        open
        who="cla"
        projection={forcedProjection({
          phase: "downloading",
          downloadedBytes: 35,
          totalBytes: 100,
          reasonCode: "downloading",
        })}
        onInstall={vi.fn()}
        onCheck={vi.fn()}
      />,
    );

    expect(screen.getByRole("status")).toHaveTextContent("35%");
    expect(screen.getByRole("progressbar")).toHaveAttribute("value", "35");
    expect(screen.getByRole("button", { name: "正在下载…" })).toBeDisabled();
  });

  it("下载失败时展示错误码和手动下载入口，点击重新下载直接重试安装", () => {
    const onInstall = vi.fn();
    const onCheck = vi.fn();
    render(
      <ForceUpdate
        open
        who="cla"
        projection={forcedProjection({
          phase: "failed",
          reasonCode: "download_failed",
        })}
        onInstall={onInstall}
        onCheck={onCheck}
      />,
    );

    expect(screen.getByTestId("kaifan-fault")).toBeInTheDocument();
    expect(
      screen.getByRole("link", { name: "去官网下载最新版" }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "重新下载" }));
    expect(onInstall).toHaveBeenCalledTimes(1);
    expect(onCheck).not.toHaveBeenCalled();
  });

  it("断网或版本过期时主按钮走重新检查并保留手动下载入口", () => {
    const onInstall = vi.fn();
    const onCheck = vi.fn();
    const { rerender } = render(
      <ForceUpdate
        open
        who="gpt"
        projection={forcedProjection({
          phase: "unavailable",
          reasonCode: "channel_unavailable",
        })}
        onInstall={onInstall}
        onCheck={onCheck}
      />,
    );

    expect(
      screen.getByRole("link", { name: "去官网下载最新版" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "重新检查" }));
    expect(onCheck).toHaveBeenCalledTimes(1);

    rerender(
      <ForceUpdate
        open
        who="gpt"
        projection={forcedProjection({
          phase: "failed",
          reasonCode: "stale_version",
        })}
        onInstall={onInstall}
        onCheck={onCheck}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "重新检查" }));
    expect(onCheck).toHaveBeenCalledTimes(2);
    expect(onInstall).not.toHaveBeenCalled();
  });
});
