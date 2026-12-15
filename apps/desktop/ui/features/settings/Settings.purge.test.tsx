import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import "../../platform/i18n";
import { idleUpdateProjection } from "../../domain/update/contract";
import { useDesktopUpdate } from "../../domain/update/UpdateProvider";
import { Settings } from "./Settings";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../domain/update/UpdateProvider", () => ({
  useDesktopUpdate: vi.fn(),
}));

type Props = Parameters<typeof Settings>[0];
const show = () => {
  const props: Props = {
    open: true,
    who: "gpt",
    reach: "ok",
    host: "a.example",
    viaKey: false,
    connections: [],
    restoring: null,
    appName: (id) => id,
    checkup: { running: false, report: null, run: vi.fn() },
    onConnect: vi.fn(),
    onLogout: vi.fn(async () => true),
    onRestore: vi.fn(),
    onRepair: vi.fn(),
    onJoin: vi.fn(),
    onDiagnose: vi.fn(async () => ""),
    onClose: vi.fn(),
  };
  render(<Settings {...props} />);
};
const said = (text: string) =>
  waitFor(
    () =>
      expect(screen.getByTestId("kaifan-settings-says")).toHaveTextContent(
        text,
      ),
    { timeout: 8000 },
  );

beforeEach(() => {
  vi.mocked(useDesktopUpdate).mockReturnValue({
    projection: { ...idleUpdateProjection(), phase: "current" },
    attention: false,
    working: false,
    check: vi.fn(),
    install: vi.fn(),
  } as unknown as ReturnType<typeof useDesktopUpdate>);
});

describe("彻底卸载", () => {
  it("先问一句；点了确定才交给原生侧，并且连应用一起卸", async () => {
    vi.mocked(invoke).mockResolvedValue(null);
    show();
    fireEvent.click(screen.getByTestId("kaifan-settings-purge-action"));
    expect(invoke).not.toHaveBeenCalledWith(
      "app_data_purge",
      expect.anything(),
    );
    expect(screen.getByTestId("kaifan-settings-says")).not.toHaveTextContent(
      "purge",
    );
    await act(async () => {
      fireEvent.click(screen.getByTestId("kaifan-settings-purge-yes"));
    });
    expect(invoke).toHaveBeenCalledWith("app_data_purge", {
      request: { removeApp: true },
    });
    await said("正在退出");
  });

  it("有应用没改回去：说清楚什么都没删，按钮还能再点", async () => {
    vi.mocked(invoke).mockRejectedValue("restore_incomplete");
    show();
    fireEvent.click(screen.getByTestId("kaifan-settings-purge-action"));
    await act(async () => {
      fireEvent.click(screen.getByTestId("kaifan-settings-purge-yes"));
    });
    await said("什么都还没删");
    expect(screen.getByTestId("kaifan-settings-purge-action")).toBeEnabled();
  });

  it("问了之后点算了，什么都不做", () => {
    show();
    fireEvent.click(screen.getByTestId("kaifan-settings-purge-action"));
    fireEvent.click(screen.getByText("算了"));
    expect(invoke).not.toHaveBeenCalledWith(
      "app_data_purge",
      expect.anything(),
    );
  });
});
