import { describe, expect, it } from "vitest";
import { decodeLocalization, localizationBusy } from "./api";

const VALID_PROJECTION = {
  schemaVersion: 1,
  requestId: "l10n-1",
  phase: "idle",
  activeToolId: "",
  downloadedBytes: 0,
  totalBytes: 0,
  canCancel: false,
  source: "gitee",
  reasonCode: "none",
  tools: [
    {
      toolId: "claude_desktop",
      installed: true,
      supported: true,
      appVersion: "4.29.0",
      state: "not_localized",
      appliedMode: "none",
      appliedPackVersion: "",
      availablePackVersion: "1.4.32",
      canRestore: false,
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

describe("decodeLocalization", () => {
  it("accepts a valid localization projection", () => {
    const decoded = decodeLocalization(VALID_PROJECTION, "l10n-1");
    expect(decoded).not.toBeNull();
    expect(decoded?.tools).toHaveLength(2);
    expect(localizationBusy(decoded)).toBe(false);
  });

  it("rejects mismatched requestId, unknown fields, and invalid enums or byte bounds", () => {
    expect(decodeLocalization(VALID_PROJECTION, "other")).toBeNull();
    expect(
      decodeLocalization({ ...VALID_PROJECTION, extra: true }, "l10n-1"),
    ).toBeNull();
    expect(
      decodeLocalization({ ...VALID_PROJECTION, phase: "unknown" }, "l10n-1"),
    ).toBeNull();
    expect(
      decodeLocalization(
        { ...VALID_PROJECTION, reasonCode: "Bad-Code!" },
        "l10n-1",
      ),
    ).toBeNull();
    expect(
      decodeLocalization(
        { ...VALID_PROJECTION, downloadedBytes: 200, totalBytes: 100 },
        "l10n-1",
      ),
    ).toBeNull();
    expect(
      decodeLocalization(
        {
          ...VALID_PROJECTION,
          tools: [{ ...VALID_PROJECTION.tools[0], toolId: "cursor" }],
        },
        "l10n-1",
      ),
    ).toBeNull();
  });

  it("identifies active busy phases accurately", () => {
    const downloading = decodeLocalization(
      {
        ...VALID_PROJECTION,
        phase: "downloading",
        activeToolId: "claude_desktop",
        downloadedBytes: 512,
        totalBytes: 1024,
        canCancel: true,
      },
      "l10n-1",
    );
    expect(localizationBusy(downloading)).toBe(true);
  });
});
