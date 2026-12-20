import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { claimReward, readRewards } from "../../domain/account/rewards";
import { useRewards } from "./useRewards";

vi.mock("../../domain/account/rewards", async (load) => ({
  ...(await load<typeof import("../../domain/account/rewards")>()),
  readRewards: vi.fn(),
  claimReward: vi.fn(),
}));

const mockedRead = vi.mocked(readRewards);
const mockedClaim = vi.mocked(claimReward);

beforeEach(() => {
  mockedRead.mockReset();
  mockedClaim.mockReset();
});

describe("useRewards", () => {
  it("登录后自动拉取奖励状态，不自动领取；用户点击领取后刷新余额", async () => {
    mockedRead.mockResolvedValue({
      available: true,
      campaign: "desktop_trial_v1",
      currency: "CNY",
      expiresAtEpochMs: 0,
      rewards: [
        {
          id: "first_connect",
          amount: 1,
          quota: 500_000,
          status: "claimable",
          lockedReasons: [],
          expiresAtEpochMs: 0,
        },
        {
          id: "first_call",
          amount: 2,
          quota: 1_000_000,
          status: "locked",
          lockedReasons: ["qualifying_call_missing"],
          expiresAtEpochMs: 0,
        },
      ],
    });
    mockedClaim.mockResolvedValue({
      status: "claimed",
      reasonCode: "none",
      id: "first_connect",
      amount: 1,
      quotaCredited: 500_000,
      quota: 500_000,
      claimedAtEpochMs: 1_780_000_000_000,
    });

    const onClaimed = vi.fn();
    const { result } = renderHook(() =>
      useRewards("mainland_optimized", true, onClaimed),
    );

    await waitFor(() => expect(result.current.claimableCount).toBe(1));
    expect(mockedClaim).not.toHaveBeenCalled();

    // 后端刷新返回已领取状态
    mockedRead.mockResolvedValueOnce({
      available: true,
      campaign: "desktop_trial_v1",
      currency: "CNY",
      expiresAtEpochMs: 0,
      rewards: [
        {
          id: "first_connect",
          amount: 1,
          quota: 500_000,
          status: "claimed",
          lockedReasons: [],
          expiresAtEpochMs: 0,
        },
        {
          id: "first_call",
          amount: 2,
          quota: 1_000_000,
          status: "locked",
          lockedReasons: ["qualifying_call_missing"],
          expiresAtEpochMs: 0,
        },
      ],
    });

    await act(async () => {
      await result.current.claim("first_connect");
    });

    expect(mockedClaim).toHaveBeenCalledWith(
      "mainland_optimized",
      "first_connect",
    );
    expect(onClaimed).toHaveBeenCalledTimes(1);
    expect(result.current.claimableCount).toBe(0);
    expect(result.current.lastOutcome).toMatchObject({
      stage: "first_connect",
      status: "claimed",
      amount: 1,
    });
  });

  it("领取进行中触发 reload 不会卡死 claimingStage", async () => {
    mockedRead.mockResolvedValue({
      available: true,
      campaign: "desktop_trial_v1",
      currency: "CNY",
      expiresAtEpochMs: 0,
      rewards: [
        {
          id: "first_connect",
          amount: 1,
          quota: 500_000,
          status: "claimable",
          lockedReasons: [],
          expiresAtEpochMs: 0,
        },
      ],
    });
    let resolveClaim!: (value: Awaited<ReturnType<typeof claimReward>>) => void;
    mockedClaim.mockReturnValue(
      new Promise((resolve) => {
        resolveClaim = resolve;
      }),
    );

    const { result } = renderHook(() => useRewards("mainland_optimized", true));
    await waitFor(() => expect(result.current.claimableCount).toBe(1));

    let claimPromise!: Promise<Awaited<ReturnType<typeof claimReward>>>;
    act(() => {
      claimPromise = result.current.claim("first_connect");
    });
    expect(result.current.claimingStage).toBe("first_connect");

    // 领取过程中并发强制 reload
    act(() => {
      result.current.reload({ force: true });
    });

    await act(async () => {
      resolveClaim({
        status: "rejected",
        reasonCode: "reward_identity_required",
        id: "first_connect",
        amount: 0,
        quotaCredited: 0,
        quota: 0,
        claimedAtEpochMs: 0,
      });
      await claimPromise;
    });

    expect(result.current.claimingStage).toBeNull();
    expect(result.current.lastOutcome?.reasonCode).toBe(
      "reward_identity_required",
    );
  });

  it("短时间内反复触发 reload 会被节流，不向服务端高频发请求", async () => {
    mockedRead.mockResolvedValue({
      available: true,
      campaign: "desktop_trial_v1",
      currency: "CNY",
      expiresAtEpochMs: 0,
      rewards: [],
    });
    const { result } = renderHook(() => useRewards("mainland_optimized", true));
    await waitFor(() => expect(mockedRead).toHaveBeenCalledTimes(1));

    act(() => {
      result.current.reload();
      result.current.reload();
    });
    expect(mockedRead).toHaveBeenCalledTimes(1);

    act(() => {
      result.current.reload({ force: true });
    });
    await waitFor(() => expect(mockedRead).toHaveBeenCalledTimes(2));
  });

  it("登出时立即清空奖励状态，不发请求", () => {
    const { result } = renderHook(() =>
      useRewards("mainland_optimized", false),
    );
    expect(result.current.available).toBe(false);
    expect(result.current.rewards).toEqual([]);
    expect(mockedRead).not.toHaveBeenCalled();
  });
});
