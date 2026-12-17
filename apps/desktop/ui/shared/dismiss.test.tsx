import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { isDismissKey, useBackdropDismiss } from "./dismiss";

function Sheet({
  onDismiss,
  enabled,
}: {
  onDismiss: () => void;
  enabled?: boolean;
}) {
  return (
    <div data-testid="sheet" {...useBackdropDismiss(onDismiss, enabled)}>
      <div data-testid="panel">
        <input data-testid="field" />
      </div>
    </div>
  );
}

/** 一次完整的点击：按下在 `from`，松开和 click 落在 `to`。 */
function press(from: HTMLElement, to: HTMLElement = from) {
  fireEvent.mouseDown(from);
  fireEvent.mouseUp(to);
  fireEvent.click(to);
}

describe("useBackdropDismiss", () => {
  let now = 10_000;
  beforeEach(() => {
    now = 10_000;
    vi.spyOn(performance, "now").mockImplementation(() => now);
  });
  afterEach(() => vi.restoreAllMocks());

  it("按下和松开都在空白处：收起", () => {
    const onDismiss = vi.fn();
    render(<Sheet onDismiss={onDismiss} />);
    press(screen.getByTestId("sheet"));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("点在面板里：不收", () => {
    const onDismiss = vi.fn();
    render(<Sheet onDismiss={onDismiss} />);
    press(screen.getByTestId("panel"));
    press(screen.getByTestId("field"));
    expect(onDismiss).not.toHaveBeenCalled();
  });

  // Chromium（Windows 上的 WebView2）把这种 click 记在按下和松开两处共同的外层上。
  it("在输入框里按下、拖到面板外面才松手：不收", () => {
    const onDismiss = vi.fn();
    render(<Sheet onDismiss={onDismiss} />);
    fireEvent.mouseDown(screen.getByTestId("field"));
    fireEvent.mouseUp(screen.getByTestId("sheet"));
    fireEvent.click(screen.getByTestId("sheet"));
    expect(onDismiss).not.toHaveBeenCalled();
    // 上一次按下的记号不会留到下一次点击。
    press(screen.getByTestId("sheet"));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  // Windows 把「把窗口点回前台」的那一下也交给页面；人只是想回到窗口。
  it("把窗口从后台点回来的那一下落在空白处：不收；之后再点才收", () => {
    const onDismiss = vi.fn();
    render(<Sheet onDismiss={onDismiss} />);
    fireEvent.focus(window);
    now += 8;
    press(screen.getByTestId("sheet"));
    expect(onDismiss).not.toHaveBeenCalled();

    now += 2_000;
    press(screen.getByTestId("sheet"));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("窗口是在按下之后才报告回到前台的：这一下也不收", () => {
    const onDismiss = vi.fn();
    render(<Sheet onDismiss={onDismiss} />);
    fireEvent.mouseDown(screen.getByTestId("sheet"));
    fireEvent.focus(window);
    now += 90;
    fireEvent.click(screen.getByTestId("sheet"));
    expect(onDismiss).not.toHaveBeenCalled();
  });

  it("关着开关时怎么点都不收", () => {
    const onDismiss = vi.fn();
    render(<Sheet onDismiss={onDismiss} enabled={false} />);
    press(screen.getByTestId("sheet"));
    expect(onDismiss).not.toHaveBeenCalled();
  });
});

describe("isDismissKey", () => {
  it("平常按的 Esc 算", () => {
    expect(isDismissKey({ key: "Escape" })).toBe(true);
    expect(
      isDismissKey({ key: "Escape", isComposing: false, keyCode: 27 }),
    ).toBe(true);
  });

  it("输入法组字时按的 Esc 是取消候选词，不算", () => {
    expect(isDismissKey({ key: "Escape", isComposing: true })).toBe(false);
    expect(isDismissKey({ key: "Escape", keyCode: 229 })).toBe(false);
  });

  it("别的键不算", () => {
    expect(isDismissKey({ key: "Enter" })).toBe(false);
    expect(isDismissKey({ key: "Process", keyCode: 229 })).toBe(false);
  });
});
