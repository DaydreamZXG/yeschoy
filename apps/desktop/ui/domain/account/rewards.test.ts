import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "../../platform/ipc/invoke";
import {
  claimReward,
  decodeRewardClaimResult,
  decodeRewardsProjection,
  readRewards,
} from "./rewards";

vi.mock("../../platform/ipc/invoke", () => ({
  invoke: vi.fn(),
}));

const mockedInvoke = vi.mocked(invoke);

beforeEach(() => {
  mockedInvoke.mockReset();
});

describe("rewards 契约解码与调用", () => {
  it("readRewards 校验 requestId 回显并只保留白名单档位与原因", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      expect(cmd).toBe("account_rewards_read");
      const req = (args as { request: { requestId: string; lineId: string } })
        .request;
      expect(req.lineId).toBe("mainland_optimized");
      return {
        requestId: req.requestId,
        available: true,
        missed: false,
        campaign: "desktop_trial_v1",
        currency: "CNY",
        expiresAtEpochMs: 1_780_000_000_000,
        rewards: [
          {
            id: "first_connect",
            amount: 1,
            quota: 500_000,
            status: "claimable",
            lockedReasons: [],
            expiresAtEpochMs: 1_780_000_000_000,
          },
          {
            id: "first_call",
            amount: 2,
            quota: 1_000_000,
            status: "locked",
            lockedReasons: ["qualifying_call_missing", "unknown_reason"],
            expiresAtEpochMs: 0,
          },
          {
            id: "rogue_stage",
            amount: 99,
            quota: 999,
            status: "claimable",
            lockedReasons: [],
            expiresAtEpochMs: 0,
          },
        ],
      };
    });

    const result = await readRewards("mainland_optimized");
    expect(result.available).toBe(true);
    expect(result.currency).toBe("CNY");
    expect(result.rewards).toHaveLength(2);
    expect(result.rewards[0]).toMatchObject({
      id: "first_connect",
      amount: 1,
      status: "claimable",
    });
    expect(result.rewards[1].lockedReasons).toEqual([
      "qualifying_call_missing",
    ]);
  });

  it("decodeRewardsProjection 拒绝多出来的字段或错配的 requestId", () => {
    const valid = {
      requestId: "req-1",
      available: true,
      missed: false,
      campaign: "desktop_trial_v1",
      currency: "CNY",
      expiresAtEpochMs: 0,
      rewards: [],
    };
    expect(decodeRewardsProjection(valid, "req-2")).toBeNull();
    expect(
      decodeRewardsProjection({ ...valid, extraField: 1 }, "req-1"),
    ).toBeNull();
  });

  it("claimReward 返回已入账结果并校验严格字段", async () => {
    mockedInvoke.mockImplementation(async (cmd, args) => {
      expect(cmd).toBe("account_reward_claim");
      const req = (
        args as {
          request: { requestId: string; lineId: string; stage: string };
        }
      ).request;
      expect(req.stage).toBe("first_connect");
      return {
        requestId: req.requestId,
        status: "claimed",
        reasonCode: "none",
        id: "first_connect",
        amount: 1,
        quotaCredited: 500_000,
        quota: 2_500_000,
        claimedAtEpochMs: 1_780_000_000_123,
      };
    });

    const result = await claimReward("mainland_optimized", "first_connect");
    expect(result).toEqual({
      status: "claimed",
      reasonCode: "none",
      id: "first_connect",
      amount: 1,
      quotaCredited: 500_000,
      quota: 2_500_000,
      claimedAtEpochMs: 1_780_000_000_123,
    });
  });

  it("decodeRewardClaimResult 拒绝非 snake_case 的原因码或篡改的 stage", () => {
    const badReason = {
      requestId: "req-1",
      status: "rejected",
      reasonCode: "Not Allowed!",
      id: "first_connect",
      amount: 0,
      quotaCredited: 0,
      quota: 0,
      claimedAtEpochMs: 0,
    };
    expect(
      decodeRewardClaimResult(badReason, "req-1", "first_connect"),
    ).toBeNull();

    const wrongStage = {
      ...badReason,
      reasonCode: "reward_not_claimable",
      id: "first_call",
    };
    expect(
      decodeRewardClaimResult(wrongStage, "req-1", "first_connect"),
    ).toBeNull();
  });

  it("IPC 异常时安静退回 unavailable，不抛未捕获错误", async () => {
    mockedInvoke.mockRejectedValue(new Error("boom"));
    const read = await readRewards("mainland_optimized");
    expect(read.available).toBe(false);
    const claimed = await claimReward("mainland_optimized", "first_call");
    expect(claimed.status).toBe("unavailable");
    expect(claimed.reasonCode).toBe("temporarily_unavailable");
  });
});
