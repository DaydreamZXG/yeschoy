import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocalizationProvider } from "../../domain/localization/useLocalization";
import { SettingsL10nSection } from "./SettingsL10nSection";

const invokeMock = vi.fn();

vi.mock("../../platform/ipc/invoke", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

function makeProjection(
  requestId: string,
  overrides: {
    phase?: string;
    activeToolId?: string;
    reasonCode?: string;
    claudeState?: string;
    claudeApplied?: string;
  } = {},
) {
  return {
    schemaVersion: 1,
    requestId,
    phase: overrides.phase ?? "idle",
    activeToolId: overrides.activeToolId ?? "",
    downloadedBytes: 0,
    totalBytes: 0,
    canCancel: false,
    source: "gitee",
    reasonCode: overrides.reasonCode ?? "none",
    tools: [
      {
        toolId: "claude_desktop",
        installed: true,
        supported: true,
        appVersion: "4.29.0",
        state: overrides.claudeState ?? "not_localized",
        appliedMode: overrides.claudeState === "localized" ? "full" : "none",
        appliedPackVersion: overrides.claudeApplied ?? "",
        availablePackVersion: "1.4.32",
        canRestore: overrides.claudeState === "localized",
      },
      {
        toolId: "codex_desktop",
        installed: false,
        supported: true,
        appVersion: "",
        state: "not_installed",
        appliedMode: "none",
        appliedPackVersion: "",
        availablePackVersion: "0.1.2",
        canRestore: false,
      },
    ],
  };
}

describe("SettingsL10nSection", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("inspects installed apps, applies localization, and restores cleanly", async () => {
    invokeMock.mockImplementation(
      (
        command: string,
        payload: { request?: { requestId?: string; action?: string } },
      ) => {
        if (command !== "localization_manage") return Promise.resolve([]);
        const reqId = payload.request?.requestId ?? "l10n-1";
        const action = payload.request?.action;
        if (action === "apply") {
          return Promise.resolve(
            makeProjection(reqId, {
              phase: "done",
              activeToolId: "claude_desktop",
              claudeState: "localized",
              claudeApplied: "1.4.32",
            }),
          );
        }
        if (action === "restore") {
          return Promise.resolve(
            makeProjection(reqId, {
              phase: "done",
              activeToolId: "claude_desktop",
              claudeState: "not_localized",
              claudeApplied: "",
            }),
          );
        }
        return Promise.resolve(makeProjection(reqId));
      },
    );

    render(
      <LocalizationProvider enabled>
        <SettingsL10nSection
          appName={(id) =>
            id === "claude_desktop" ? "Claude Desktop" : "Codex"
          }
        />
      </LocalizationProvider>,
    );

    const applyBtn = await screen.findByTestId(
      "kaifan-settings-l10n-apply-claude_desktop",
    );
    fireEvent.click(applyBtn);

    const restoreBtn = await screen.findByTestId(
      "kaifan-settings-l10n-restore-claude_desktop",
    );
    fireEvent.click(restoreBtn);

    await waitFor(() => {
      expect(
        screen.getByTestId("kaifan-settings-l10n-apply-claude_desktop"),
      ).toBeInTheDocument();
    });
  });
});
