import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  claimReward,
  readRewards,
  type RewardClaimResult,
  type RewardClaimStatus,
  type RewardStage,
  type RewardStageId,
} from "../../domain/account/rewards";

const REFRESH_MS = 30 * 60 * 1000;
const FOCUS_REFRESH_MS = 5 * 60 * 1000;
/** 常规打开账本时的最小重拉间隔：避免反复开关抽屉触发高频请求。 */
const RELOAD_COOLDOWN_MS = 30 * 1000;

export interface RewardOutcomeNotice {
  stage: RewardStageId;
  status: RewardClaimStatus;
  reasonCode: string;
  amount: number;
}

export interface Rewards {
  /** 这个站是否宣告并启用了桌面试用奖励。 */
  available: boolean;
  currency: "" | "CNY" | "USD";
  expiresAtEpochMs: number;
  rewards: RewardStage[];
  loading: boolean;
  claimingStage: RewardStageId | null;
  lastOutcome: RewardOutcomeNotice | null;
  /** 当前可直接点击领取的档位数量，用于导航红点与接入完成页提示。 */
  claimableCount: number;
  reload: (options?: { force?: boolean }) => void;
  /** 仅由用户点击按钮触发领取；不会在加载或渲染时自动调用。 */
  claim: (stage: RewardStageId) => Promise<RewardClaimResult>;
}

interface RewardsState {
  available: boolean;
  currency: "" | "CNY" | "USD";
  expiresAtEpochMs: number;
  rewards: RewardStage[];
  loading: boolean;
}

const EMPTY: RewardsState = {
  available: false,
  currency: "",
  expiresAtEpochMs: 0,
  rewards: [],
  loading: false,
};

/** 桌面试用奖励状态：登录后拉取，切回窗口超过两分钟再看一次，接入或打开账本时即时刷新。 */
export function useRewards(
  lineId: string,
  signedIn: boolean,
  onClaimed?: () => void,
): Rewards {
  const [state, setState] = useState<RewardsState>(EMPTY);
  const [claimingStage, setClaimingStage] = useState<RewardStageId | null>(
    null,
  );
  const [lastOutcome, setLastOutcome] = useState<RewardOutcomeNotice | null>(
    null,
  );
  const readAt = useRef(0);
  const readTurn = useRef(0);
  const inFlight = useRef(false);
  // 与 readTurn 分开：只在切换站点或登出时递增，避免后台刷新把进行中的领取误判为过期。
  const sessionEpoch = useRef(0);
  const claiming = useRef<RewardStageId | null>(null);
  const onClaimedRef = useRef(onClaimed);
  onClaimedRef.current = onClaimed;

  const load = useCallback(async () => {
    const mine = ++readTurn.current;
    inFlight.current = true;
    readAt.current = Date.now();
    setState((current) => ({ ...current, loading: true }));
    const result = await readRewards(lineId);
    if (mine !== readTurn.current) return;
    inFlight.current = false;
    setState((current) => {
      if (result.available) {
        return {
          available: true,
          currency: result.currency,
          expiresAtEpochMs: result.expiresAtEpochMs,
          rewards: result.rewards,
          loading: false,
        };
      }
      if (result.missed) {
        return { ...current, loading: false };
      }
      return EMPTY;
    });
  }, [lineId]);

  useEffect(() => {
    sessionEpoch.current += 1;
    readTurn.current += 1;
    inFlight.current = false;
    readAt.current = 0;
    claiming.current = null;
    setState(EMPTY);
    setClaimingStage(null);
    setLastOutcome(null);
    if (!signedIn) return;
    void load();
    const timer = window.setInterval(() => {
      if (document.visibilityState !== "hidden") void load();
    }, REFRESH_MS);
    const onVisible = () => {
      if (
        document.visibilityState === "visible" &&
        Date.now() - readAt.current > FOCUS_REFRESH_MS
      ) {
        void load();
      }
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [signedIn, load]);

  const claim = useCallback(
    async (stage: RewardStageId): Promise<RewardClaimResult> => {
      if (!signedIn || claiming.current !== null) {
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
      const epoch = sessionEpoch.current;
      claiming.current = stage;
      setClaimingStage(stage);
      setLastOutcome(null);
      const outcome = await claimReward(lineId, stage);
      if (epoch !== sessionEpoch.current) {
        return outcome;
      }
      claiming.current = null;
      setClaimingStage(null);
      setLastOutcome({
        stage,
        status: outcome.status,
        reasonCode: outcome.reasonCode,
        amount: outcome.amount,
      });
      if (outcome.status === "claimed") {
        setState((current) => ({
          ...current,
          rewards: current.rewards.map((item) =>
            item.id === stage
              ? { ...item, status: "claimed", lockedReasons: [] }
              : item,
          ),
        }));
        onClaimedRef.current?.();
        void load();
      } else if (
        outcome.reasonCode === "reward_not_claimable" ||
        outcome.reasonCode === "reward_campaign_ended" ||
        outcome.reasonCode === "reward_identity_taken"
      ) {
        void load();
      }
      return outcome;
    },
    [lineId, load, signedIn],
  );

  const claimableCount = useMemo(
    () => state.rewards.filter((item) => item.status === "claimable").length,
    [state.rewards],
  );

  return {
    ...state,
    claimingStage,
    lastOutcome,
    claimableCount,
    reload: (options?: { force?: boolean }) => {
      if (!signedIn) return;
      if (!options?.force) {
        if (inFlight.current) return;
        if (Date.now() - readAt.current < RELOAD_COOLDOWN_MS) return;
      }
      void load();
    },
    claim,
  };
}
