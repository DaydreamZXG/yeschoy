import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { describe, expect, it, vi } from "vitest";
import { Feedback } from "./Feedback";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("Feedback", () => {
  it("两种反馈各一个按钮，点了只把种类交给原生侧", async () => {
    vi.mocked(invoke).mockResolvedValue(null);
    render(<Feedback />);
    expect(screen.queryByTestId("kaifan-feedback-bug")).toBeNull();
    fireEvent.click(screen.getByTestId("kaifan-nav-feedback"));
    expect(screen.getByText("Bug 反馈")).toBeTruthy();
    expect(screen.getByText("体验反馈")).toBeTruthy();
    fireEvent.click(screen.getByTestId("kaifan-feedback-experience"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("open_feedback_v1", {
        kind: "experience",
      }),
    );
    await waitFor(() =>
      expect(screen.queryByTestId("kaifan-feedback-bug")).toBeNull(),
    );
  });

  it("浏览器打不开：留在原处直说", async () => {
    vi.mocked(invoke).mockRejectedValue("browser_unavailable");
    render(<Feedback />);
    fireEvent.click(screen.getByTestId("kaifan-nav-feedback"));
    fireEvent.click(screen.getByTestId("kaifan-feedback-bug"));
    expect(await screen.findByText(/没能打开浏览器/)).toBeTruthy();
    expect(screen.getByTestId("kaifan-feedback-bug")).toBeTruthy();
  });

  it("按 Esc 收起", () => {
    render(<Feedback />);
    fireEvent.click(screen.getByTestId("kaifan-nav-feedback"));
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("kaifan-feedback-bug")).toBeNull();
  });
});
