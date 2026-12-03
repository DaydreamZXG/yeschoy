import { describe, expect, it } from "vitest";
import { undoKey } from "./undo";

describe("undoKey", () => {
  it("does not ask to reopen apps that reload their settings on their own", () => {
    expect(
      undoKey({ status: "restored", reasonCode: "" }, "original", "zcode"),
    ).toBe("restoredLive");
    expect(
      undoKey(
        { status: "restored_with_changes", reasonCode: "" },
        "original",
        "zcode",
      ),
    ).toBe("restoredKeptLive");
    expect(
      undoKey({ status: "restored", reasonCode: "" }, "original", "codex"),
    ).toBe("restored");
    expect(
      undoKey(
        { status: "restored_with_changes", reasonCode: "" },
        "original",
        "codex",
      ),
    ).toBe("restoredKept");
  });
});
