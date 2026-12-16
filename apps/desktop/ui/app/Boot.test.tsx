import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Boot } from "./Boot";

const calm = vi.hoisted(() => ({ on: false }));
vi.mock("../platform/sound/sound", async (original) => ({
  ...(await original<typeof import("../platform/sound/sound")>()),
  prefersCalm: () => calm.on,
}));

describe("开机", () => {
  beforeEach(() => {
    calm.on = false;
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("首屏就绪后极速淡出进首页（约 0.5 秒）", () => {
    const onDone = vi.fn();
    render(<Boot ready onDone={onDone} />);
    expect(screen.getByTestId("kaifan-boot")).toBeInTheDocument();
    act(() => void vi.advanceTimersByTime(400));
    expect(onDone).not.toHaveBeenCalled();
    act(() => void vi.advanceTimersByTime(100));
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  it("数据未到也不硬卡，最长不超过 0.8 秒自动揭幕", () => {
    const onDone = vi.fn();
    const { rerender } = render(<Boot ready={false} onDone={onDone} />);
    act(() => void vi.advanceTimersByTime(500));
    expect(onDone).not.toHaveBeenCalled();
    act(() => void vi.advanceTimersByTime(300));
    expect(onDone).toHaveBeenCalledTimes(1);

    // 超过最短展示时间后数据一旦到达，立即开始淡出
    const onDone2 = vi.fn();
    rerender(<Boot ready={false} onDone={onDone2} />);
  });

  it("Esc 随时直接进首页", () => {
    const onDone = vi.fn();
    render(<Boot ready={false} onDone={onDone} />);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  it("系统里关了动效的人：不放，直接进首页", () => {
    calm.on = true;
    const onDone = vi.fn();
    render(<Boot ready={false} onDone={onDone} />);
    expect(onDone).toHaveBeenCalledTimes(1);
  });
});
