import {
  hasExactKeys,
  isReasonCode,
  isRecord,
} from "../../platform/ipc/contract";
import { invoke } from "../../platform/ipc/invoke";
import { nextRequestId } from "../../platform/ipc/requestId";

/**
 * 桌面客户端试用奖励：读取两档奖励状态与用户主动点击领取。
 *
 * 服务端未开启活动、未宣告 `rewards_path` 或走粘贴密钥连接时，`available` 为 false
 * 或 `rewards` 为空数组，界面据此隐藏奖励区；读取失败绝不阻断登录与接入。
 * 领取只能由用户显式点击触发，绝不自动调用。
 */
export const REWARD_STAGE_IDS = ["first_connect", "first_call"] as const;
export type RewardStageId = (typeof REWARD_STAGE_IDS)[number];

export const REWARD_STATUSES = [
  "claimable",
  "locked",
  "claimed",
  "expired",
] as const;
export type RewardStatus = (typeof REWARD_STATUSES)[number];

export const REWARD_LOCKED_REASONS = [
  "identity_binding",
  "desktop_key_missing",
  "qualifying_call_missing",
] as const;
export type RewardLockedReason = (typeof REWARD_LOCKED_REASONS)[number];

export const REWARD_CLAIM_STATUSES = [
  "claimed",
  "rejected",
  "unavailable",
] as const;
export type RewardClaimStatus = (typeof REWARD_CLAIM_STATUSES)[number];

export interface RewardStage {
  id: RewardStageId;
  amount: number;
  quota: number;
  status: RewardStatus;
  lockedReasons: RewardLockedReason[];
  expiresAtEpochMs: number;
}

export interface RewardsProjection {
  available: boolean;
  missed?: boolean;
  campaign: string;
  currency: "" | "CNY" | "USD";
  expiresAtEpochMs: number;
  rewards: RewardStage[];
}

export interface RewardClaimResult {
  status: RewardClaimStatus;
  reasonCode: string;
  id: RewardStageId;
  amount: number;
  quotaCredited: number;
  quota: number;
  claimedAtEpochMs: number;
}

const PROJECTION_KEYS = [
  "requestId",
  "available",
  "missed",
  "campaign",
  "currency",
  "expiresAtEpochMs",
  "rewards",
] as const;

const STAGE_KEYS = [
  "id",
  "amount",
  "quota",
  "status",
  "lockedReasons",
  "expiresAtEpochMs",
] as const;

const CLAIM_KEYS = [
  "requestId",
  "status",
  "reasonCode",
  "id",
  "amount",
  "quotaCredited",
  "quota",
  "claimedAtEpochMs",
] as const;

const UNAVAILABLE: RewardsProjection = {
  available: false,
  campaign: "",
  currency: "",
  expiresAtEpochMs: 0,
  rewards: [],
};

function isRewardStageId(value: unknown): value is RewardStageId {
  return (
    typeof value === "string" &&
    (REWARD_STAGE_IDS as readonly string[]).includes(value)
  );
}

function isRewardStatus(value: unknown): value is RewardStatus {
  return (
    typeof value === "string" &&
    (REWARD_STATUSES as readonly string[]).includes(value)
  );
}

function isRewardLockedReason(value: unknown): value is RewardLockedReason {
  return (
    typeof value === "string" &&
    (REWARD_LOCKED_REASONS as readonly string[]).includes(value)
  );
}

function isRewardClaimStatus(value: unknown): value is RewardClaimStatus {
  return (
    typeof value === "string" &&
    (REWARD_CLAIM_STATUSES as readonly string[]).includes(value)
  );
}

function nonNegativeNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : null;
}

function nonNegativeSafeInt(value: unknown): number | null {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
    ? value
    : null;
}

function decodeStage(value: unknown): RewardStage | null {
  if (!isRecord(value) || !hasExactKeys(value, STAGE_KEYS)) return null;
  if (!isRewardStageId(value.id)) return null;
  if (!isRewardStatus(value.status)) return null;
  const amount = nonNegativeNumber(value.amount);
  const quota = nonNegativeSafeInt(value.quota);
  const expiresAtEpochMs = nonNegativeSafeInt(value.expiresAtEpochMs);
  if (amount === null || quota === null || expiresAtEpochMs === null) {
    return null;
  }
  if (!Array.isArray(value.lockedReasons)) return null;
  const lockedReasons = value.lockedReasons.filter(isRewardLockedReason);
  return {
    id: value.id,
    amount,
    quota,
    status: value.status,
    lockedReasons,
    expiresAtEpochMs,
  };
}

export function decodeRewardsProjection(
  value: unknown,
  expectedRequestId: string,
): RewardsProjection | null {
  if (!isRecord(value) || !hasExactKeys(value, PROJECTION_KEYS)) return null;
  if (value.requestId !== expectedRequestId) return null;
  if (typeof value.available !== "boolean") return null;
  if (typeof value.missed !== "boolean") return null;
  if (typeof value.campaign !== "string") return null;
  if (
    value.currency !== "" &&
    value.currency !== "CNY" &&
    value.currency !== "USD"
  ) {
    return null;
  }
  const expiresAtEpochMs = nonNegativeSafeInt(value.expiresAtEpochMs);
  if (expiresAtEpochMs === null) return null;
  if (!Array.isArray(value.rewards)) return null;
  if (!value.available) {
    return value.missed ? { ...UNAVAILABLE, missed: true } : UNAVAILABLE;
  }
  const rewards = value.rewards
    .map(decodeStage)
    .filter((stage): stage is RewardStage => stage !== null);
  return {
    available: true,
    campaign: value.campaign,
    currency: value.currency,
    expiresAtEpochMs,
    rewards,
  };
}

export function decodeRewardClaimResult(
  value: unknown,
  expectedRequestId: string,
  expectedStage: RewardStageId,
): RewardClaimResult | null {
  if (!isRecord(value) || !hasExactKeys(value, CLAIM_KEYS)) return null;
  if (value.requestId !== expectedRequestId) return null;
  if (!isRewardClaimStatus(value.status)) return null;
  if (!isReasonCode(value.reasonCode)) return null;
  if (value.id !== expectedStage) return null;
  const amount = nonNegativeNumber(value.amount);
  const quotaCredited = nonNegativeSafeInt(value.quotaCredited);
  const quota = nonNegativeSafeInt(value.quota);
  const claimedAtEpochMs = nonNegativeSafeInt(value.claimedAtEpochMs);
  if (
    amount === null ||
    quotaCredited === null ||
    quota === null ||
    claimedAtEpochMs === null
  ) {
    return null;
  }
  return {
    status: value.status,
    reasonCode: value.reasonCode,
    id: expectedStage,
    amount,
    quotaCredited,
    quota,
    claimedAtEpochMs,
  };
}

export async function readRewards(lineId: string): Promise<RewardsProjection> {
  const requestId = nextRequestId("account-rewards-read");
  try {
    const raw = await invoke("account_rewards_read", {
      request: { requestId, lineId },
    });
    return decodeRewardsProjection(raw, requestId) ?? UNAVAILABLE;
  } catch {
    return UNAVAILABLE;
  }
}

export async function claimReward(
  lineId: string,
  stage: RewardStageId,
): Promise<RewardClaimResult> {
  const requestId = nextRequestId("account-reward-claim");
  try {
    const raw = await invoke("account_reward_claim", {
      request: { requestId, lineId, stage },
    });
    return (
      decodeRewardClaimResult(raw, requestId, stage) ?? {
        status: "unavailable",
        reasonCode: "temporarily_unavailable",
        id: stage,
        amount: 0,
        quotaCredited: 0,
        quota: 0,
        claimedAtEpochMs: 0,
      }
    );
  } catch {
    return {
      status: "unavailable",
      reasonCode: "temporarily_unavailable",
      id: stage,
      amount: 0,
      quotaCredited: 0,
      quota: 0,
      claimedAtEpochMs: 0,
    };
  }
}
