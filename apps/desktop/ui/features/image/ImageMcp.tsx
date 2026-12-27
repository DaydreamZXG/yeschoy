import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import claudeIcon from "../../assets/icons/official-claude.png";
import codexIcon from "../../assets/icons/official-codex.png";
import cursorIcon from "../../assets/icons/cursorpp.svg";
import opencodeIcon from "../../assets/icons/official-opencode.svg";
import type { AccountLineId } from "../../domain/account/lineId";
import type { AccountModel } from "../../domain/account/session";
import { DEFAULT_BILLING_GROUP } from "../../domain/configuration/billing";
import { planLabelOf } from "../../domain/configuration/cardInfo";
import {
  IMAGE_MCP_CLIENTS,
  buildImageModelCandidates,
  configureImageMcp,
  disconnectImageMcp,
  readImageMcpStatus,
  type ClientMcpStatus,
  type ImageMcpClientId,
  type ImageMcpStatus,
  type ImageModelCandidate,
} from "../../domain/image-mcp/imageMcpApi";
import {
  drawerSpeaker,
  type Mood,
  type RosterId,
} from "../../domain/roster/roster";
import {
  reportFault,
  type ReportedFault,
} from "../../platform/diagnostics/faults";
import { isReasonCode } from "../../platform/ipc/contract";
import { writeClipboardText } from "../../platform/ipc/desktop";
import { sound } from "../../platform/sound/sound";
import { Drawer } from "../../shared/Drawer";
import { FaultNote } from "../../shared/FaultNote";

type Reach = "out" | "off" | "wait" | "ok";

interface Props {
  open: boolean;
  who: RosterId;
  reach: Reach;
  lineId: AccountLineId;
  models: readonly AccountModel[];
  onConnect: () => void;
  onClose: () => void;
}

interface ActionError {
  code: string;
  fault: ReportedFault;
}

function extractErrorCode(caught: unknown): string {
  const raw = caught instanceof Error ? caught.message : caught;
  return isReasonCode(raw) ? raw : "unknown_error";
}

const CLIENT_ICONS: Record<ImageMcpClientId, string> = {
  claude_code: claudeIcon,
  codex: codexIcon,
  cursor: cursorIcon,
  claude_desktop: claudeIcon,
  opencode: opencodeIcon,
};

const FALLBACK_CLIENTS: ClientMcpStatus[] = IMAGE_MCP_CLIENTS.map((client) => ({
  client,
  supported: true,
  detected: false,
  connected: false,
  needsRepair: false,
  requiresRestart:
    client === "codex" || client === "cursor" || client === "claude_desktop",
}));

/**
 * 生图 MCP 一键接入抽屉：
 * 选好当前中转站的生图模型（或手动补充型号 ID）与目标 AI 工具，
 * 一键注入本机 stdio MCP 配置并把限域密钥妥善收进系统钥匙串。
 */
export function ImageMcp({
  open,
  who,
  reach,
  lineId,
  models,
  onConnect,
  onClose,
}: Props) {
  const { t } = useTranslation();
  const [status, setStatus] = useState<ImageMcpStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ActionError | null>(null);
  const [appliedClients, setAppliedClients] = useState<ImageMcpClientId[]>([]);
  const [restartClients, setRestartClients] = useState<ImageMcpClientId[]>([]);
  const [copiedPrompt, setCopiedPrompt] = useState(false);

  // 用户选中的模型、每个模型的计费分组、默认模型、手动添加的自定义型号
  const [customModels, setCustomModels] = useState<ImageModelCandidate[]>([]);
  const [customInput, setCustomInput] = useState("");
  const [selectedModels, setSelectedModels] = useState<Set<string>>(new Set());
  const [groupByModel, setGroupByModel] = useState<Record<string, string>>({});
  const [defaultModel, setDefaultModel] = useState("");
  const [selectedClients, setSelectedClients] = useState<Set<ImageMcpClientId>>(
    new Set(),
  );

  const initializedForOpen = useRef(false);
  const alive = useRef(true);
  const loadRun = useRef(0);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const stationCandidates = useMemo(
    () => buildImageModelCandidates(models),
    [models],
  );

  const allCandidates = useMemo(() => {
    const map = new Map<string, ImageModelCandidate>();
    for (const c of stationCandidates) map.set(c.modelId, c);
    for (const c of customModels) {
      if (!map.has(c.modelId)) map.set(c.modelId, c);
    }
    if (status?.models) {
      for (const saved of status.models) {
        if (!map.has(saved.modelId)) {
          map.set(saved.modelId, {
            modelId: saved.modelId,
            protocol: saved.protocol,
            matchSource: "custom",
            defaultGroup: saved.billingGroup || "default",
            groups: [saved.billingGroup || "default"],
            supportedEndpointTypes: [],
            custom: true,
          });
        }
      }
    }
    return [...map.values()];
  }, [stationCandidates, customModels, status]);

  const hydrateSelections = useCallback(
    (nextStatus: ImageMcpStatus, candidates: ImageModelCandidate[]) => {
      // 模型默认勾选：已有配置则回显，否则自动勾选前 4 个站点生图模型
      if (nextStatus.models.length > 0) {
        const savedIds = new Set(nextStatus.models.map((m) => m.modelId));
        setSelectedModels(savedIds);
        const groups: Record<string, string> = {};
        for (const c of candidates) groups[c.modelId] = c.defaultGroup;
        for (const m of nextStatus.models) {
          groups[m.modelId] = m.billingGroup || DEFAULT_BILLING_GROUP;
        }
        setGroupByModel(groups);
        setDefaultModel(
          nextStatus.defaultModel && savedIds.has(nextStatus.defaultModel)
            ? nextStatus.defaultModel
            : nextStatus.models[0].modelId,
        );
      } else if (candidates.length > 0) {
        const initial = candidates.slice(0, 4);
        setSelectedModels(new Set(initial.map((c) => c.modelId)));
        const groups: Record<string, string> = {};
        for (const c of candidates) groups[c.modelId] = c.defaultGroup;
        setGroupByModel(groups);
        setDefaultModel(initial[0].modelId);
      } else {
        setSelectedModels(new Set());
        setDefaultModel("");
      }

      // 工具默认勾选：有已接入的回显已接入工具；否则默认勾选本机已检测到的全部工具
      const connectedClients = nextStatus.clients
        .filter((c) => c.supported && c.connected)
        .map((c) => c.client);
      if (connectedClients.length > 0) {
        setSelectedClients(new Set(connectedClients));
      } else {
        const detected = nextStatus.clients
          .filter((c) => c.supported && c.detected)
          .map((c) => c.client);
        setSelectedClients(new Set(detected));
      }
    },
    [],
  );

  // 打开抽屉时刷新本机 5 大客户端 MCP 状态
  useEffect(() => {
    if (!open) {
      initializedForOpen.current = false;
      setError(null);
      setAppliedClients([]);
      setRestartClients([]);
      setCopiedPrompt(false);
      return;
    }
    const run = ++loadRun.current;
    setLoading(true);
    setError(null);
    void readImageMcpStatus()
      .then((next) => {
        if (!alive.current || run !== loadRun.current) return;
        setStatus(next);
        if (!initializedForOpen.current) {
          initializedForOpen.current = true;
          hydrateSelections(next, stationCandidates);
        }
      })
      .catch((caught) => {
        if (!alive.current || run !== loadRun.current) return;
        const code = extractErrorCode(caught);
        setError({
          code,
          fault: reportFault({ area: "join", code }),
        });
      })
      .finally(() => {
        if (alive.current && run === loadRun.current) setLoading(false);
      });
  }, [open, hydrateSelections, stationCandidates]);

  // 站点模型列表晚于状态到达时补一次默认勾选
  useEffect(() => {
    if (!open || !status || selectedModels.size > 0) return;
    if (status.models.length === 0 && stationCandidates.length > 0) {
      const initial = stationCandidates.slice(0, 4);
      setSelectedModels(new Set(initial.map((c) => c.modelId)));
      const groups: Record<string, string> = {};
      for (const c of stationCandidates) {
        groups[c.modelId] = c.defaultGroup;
      }
      setGroupByModel((prev) => ({ ...groups, ...prev }));
      setDefaultModel((prev) => prev || initial[0].modelId);
    }
  }, [open, status, selectedModels.size, stationCandidates]);

  const groupLabel = useCallback(
    (id: string) =>
      planLabelOf(models, id) ??
      (id === DEFAULT_BILLING_GROUP
        ? t("configuration.defaultGroupLabel")
        : id),
    [models, t],
  );

  const stationGroups = useMemo(() => {
    const counts = new Map<string, number>();
    for (const c of allCandidates) {
      for (const g of c.groups) {
        counts.set(g, (counts.get(g) ?? 0) + 1);
      }
    }
    return [...counts.entries()].map(([id, count]) => ({ id, count }));
  }, [allCandidates]);

  const [preferredGroup, setPreferredGroup] = useState<string | null>(null);

  const activeUnifiedGroup = useMemo(() => {
    const active = allCandidates.filter((c) => selectedModels.has(c.modelId));
    const list = active.length > 0 ? active : allCandidates;
    if (list.length === 0) return null;
    const matched = stationGroups
      .filter(({ id }) => {
        const eligible = list.filter((c) => c.groups.includes(id));
        return (
          eligible.length > 0 &&
          eligible.every(
            (c) => (groupByModel[c.modelId] ?? c.defaultGroup) === id,
          )
        );
      })
      .map((g) => g.id);
    if (matched.length === 1) return matched[0];
    if (preferredGroup && matched.includes(preferredGroup))
      return preferredGroup;
    return null;
  }, [
    allCandidates,
    selectedModels,
    stationGroups,
    groupByModel,
    preferredGroup,
  ]);

  const applyGroupToAll = (groupId: string) => {
    setError(null);
    setPreferredGroup(groupId);
    sound.pop(580);
    setGroupByModel((prev) => {
      const next = { ...prev };
      for (const c of allCandidates) {
        if (c.groups.includes(groupId) || c.custom) {
          next[c.modelId] = groupId;
        }
      }
      return next;
    });
  };

  const toggleModel = (modelId: string) => {
    setError(null);
    setSelectedModels((prev) => {
      const next = new Set(prev);
      if (next.has(modelId)) {
        next.delete(modelId);
        if (defaultModel === modelId) {
          const remaining = [...next];
          setDefaultModel(remaining[0] ?? "");
        }
      } else {
        next.add(modelId);
        if (!defaultModel) setDefaultModel(modelId);
      }
      return next;
    });
  };

  const pickDefaultModel = (modelId: string) => {
    setError(null);
    setSelectedModels((prev) => {
      if (prev.has(modelId)) return prev;
      const next = new Set(prev);
      next.add(modelId);
      return next;
    });
    setDefaultModel(modelId);
  };

  const addCustomModel = () => {
    const trimmed = customInput.trim();
    if (!trimmed) return;
    setError(null);
    const inheritedGroups =
      stationGroups.length > 0
        ? stationGroups.map((g) => g.id)
        : [DEFAULT_BILLING_GROUP];
    const inheritedDefault =
      activeUnifiedGroup ?? inheritedGroups[0] ?? DEFAULT_BILLING_GROUP;
    const exists = allCandidates.some((c) => c.modelId === trimmed);
    if (!exists) {
      setCustomModels((prev) => [
        ...prev,
        {
          modelId: trimmed,
          protocol: "openai_images",
          matchSource: "custom",
          defaultGroup: inheritedDefault,
          groups: inheritedGroups,
          supportedEndpointTypes: [],
          custom: true,
        },
      ]);
    }
    setGroupByModel((prev) => ({
      ...prev,
      [trimmed]: prev[trimmed] ?? inheritedDefault,
    }));
    setSelectedModels((prev) => {
      const next = new Set(prev);
      next.add(trimmed);
      return next;
    });
    setDefaultModel((prev) => prev || trimmed);
    setCustomInput("");
  };

  const toggleClient = (client: ImageMcpClientId, supported: boolean) => {
    if (!supported || busy) return;
    setError(null);
    setSelectedClients((prev) => {
      const next = new Set(prev);
      if (next.has(client)) next.delete(client);
      else next.add(client);
      return next;
    });
  };

  const clients = status?.clients ?? FALLBACK_CLIENTS;
  const connectedCount = clients.filter((c) => c.connected).length;
  const canConfigure =
    reach === "ok" &&
    !busy &&
    !loading &&
    selectedModels.size > 0 &&
    selectedClients.size > 0;

  const handleConfigure = async () => {
    if (!canConfigure) return;
    setBusy(true);
    setError(null);
    setAppliedClients([]);
    setRestartClients([]);
    try {
      const chosenModels = allCandidates
        .filter((c) => selectedModels.has(c.modelId))
        .map((c) => ({
          modelId: c.modelId,
          billingGroup:
            groupByModel[c.modelId] ?? c.defaultGroup ?? DEFAULT_BILLING_GROUP,
          protocol: "openai_images" as const,
          supportedEndpointTypes: c.supportedEndpointTypes,
        }));
      const effectiveDefault =
        defaultModel && selectedModels.has(defaultModel)
          ? defaultModel
          : chosenModels[0].modelId;

      const result = await configureImageMcp({
        lineId,
        defaultModel: effectiveDefault,
        models: chosenModels,
        clients: [...selectedClients],
      });
      if (!alive.current) return;
      sound.ok();
      setStatus(result.status);
      setAppliedClients(result.appliedClients);
      setRestartClients(result.restartRequiredClients);
    } catch (caught) {
      if (!alive.current) return;
      sound.sad();
      const code = extractErrorCode(caught);
      setError({
        code,
        fault: reportFault({ area: "join", code }),
      });
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  const handleDisconnect = async (client: ImageMcpClientId | null) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    setAppliedClients([]);
    setRestartClients([]);
    try {
      const result = await disconnectImageMcp(client);
      if (!alive.current) return;
      sound.pop(520);
      setStatus(result.status);
      if (client) {
        setSelectedClients((prev) => {
          const next = new Set(prev);
          next.delete(client);
          return next;
        });
      } else {
        setSelectedClients(new Set());
      }
    } catch (caught) {
      if (!alive.current) return;
      sound.sad();
      const code = extractErrorCode(caught);
      setError({
        code,
        fault: reportFault({ area: "restore", code }),
      });
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  const samplePrompt = t("screens.image.samplePrompt");

  const copyPrompt = async () => {
    try {
      await writeClipboardText(samplePrompt);
      if (alive.current) {
        sound.pop(680);
        setCopiedPrompt(true);
      }
    } catch {
      // 忽略剪贴板权限拒绝，用户仍可直接选中复制
    }
  };

  const currentVoice: { text: string; mood: Mood } = busy
    ? { text: t("screens.image.saysBusy"), mood: "idle" }
    : error
      ? {
          text: t(`screens.image.fail.${error.code}`, {
            defaultValue: t("screens.image.fail.generic"),
          }),
          mood: "panic",
        }
      : appliedClients.length > 0
        ? {
            text: t("screens.image.saysApplied", {
              count: appliedClients.length,
            }),
            mood: "happy",
          }
        : reach !== "ok"
          ? { text: t("screens.image.saysSignedOut"), mood: "idle" }
          : connectedCount > 0
            ? {
                text: t("screens.image.saysConnected", {
                  count: connectedCount,
                }),
                mood: "happy",
              }
            : { text: t("screens.image.saysReady"), mood: "happy" };

  const foot =
    reach === "ok" ? (
      <div className="imgmcp-footer-actions">
        {(status?.configured || connectedCount > 0) && (
          <button
            type="button"
            className="sb"
            data-testid="kaifan-image-disconnect-all"
            disabled={busy}
            onClick={() => void handleDisconnect(null)}
          >
            {t("screens.image.disconnectAll")}
          </button>
        )}
        <button
          type="button"
          className="imgmcp-footer-primary"
          data-testid="kaifan-image-apply"
          disabled={!canConfigure}
          onClick={() => void handleConfigure()}
        >
          {busy
            ? t("screens.image.applying")
            : connectedCount > 0
              ? t("screens.image.update")
              : t("screens.image.apply")}
        </button>
      </div>
    ) : (
      <div className="imgmcp-footer-actions">
        {(status?.configured || connectedCount > 0) && (
          <button
            type="button"
            className="sb"
            data-testid="kaifan-image-disconnect-all"
            disabled={busy}
            onClick={() => void handleDisconnect(null)}
          >
            {t("screens.image.disconnectAll")}
          </button>
        )}
        <button
          type="button"
          className="imgmcp-footer-primary"
          data-testid="kaifan-image-connect-station"
          onClick={onConnect}
        >
          {t("screens.image.connectStation")}
        </button>
      </div>
    );

  return (
    <Drawer
      open={open}
      testId="kaifan-image"
      label={t("screens.image.nav")}
      {...drawerSpeaker(who, currentVoice.mood, t)}
      says={currentVoice.text}
      dismissOnBackdrop={!busy}
      foot={foot}
      onClose={onClose}
    >
      <FaultNote fault={error?.fault ?? null} />

      {restartClients.length > 0 && (
        <div
          className="imgmcp-banner"
          data-tone="warn"
          data-testid="kaifan-image-restart-banner"
        >
          {t("screens.image.restartBanner", {
            apps: restartClients
              .map((c) => t(`screens.image.clients.${c}.name`))
              .join(", "),
          })}
        </div>
      )}

      {appliedClients.length > 0 && restartClients.length === 0 && (
        <div
          className="imgmcp-banner"
          data-testid="kaifan-image-success-banner"
        >
          {t("screens.image.successBanner", { count: appliedClients.length })}
        </div>
      )}

      {reach !== "ok" ? (
        <section className="imgmcp-section">
          <div className="imgmcp-section-head">
            <h4>{t("screens.image.signedOutTitle")}</h4>
          </div>
          <p className="imgmcp-hint">{t("screens.image.signedOutBody")}</p>
        </section>
      ) : (
        <>
          <section className="imgmcp-section">
            <div className="imgmcp-section-head">
              <h4>{t("screens.image.modelsTitle")}</h4>
              <small>
                {t("screens.image.selectedCount", {
                  count: selectedModels.size,
                })}
              </small>
            </div>
            <p className="imgmcp-hint">{t("screens.image.modelsHint")}</p>

            {allCandidates.length > 0 && stationGroups.length > 0 && (
              <div
                className="imgmcp-group-bar"
                data-testid="kaifan-image-group-bar"
              >
                <div className="imgmcp-group-bar-head">
                  <span className="imgmcp-group-bar-label">
                    {t("screens.image.groupLabel")}
                  </span>
                  {stationGroups.length > 1 && (
                    <small className="imgmcp-group-bar-hint">
                      {t("screens.image.groupBarHint")}
                    </small>
                  )}
                </div>
                {stationGroups.length === 1 ? (
                  <div
                    className="imgmcp-group-single"
                    data-testid="kaifan-image-group-summary"
                  >
                    <span>{groupLabel(stationGroups[0].id)}</span>
                    <small className="imgmcp-group-pill-count">
                      {t("screens.image.groupModelsCount", {
                        count: stationGroups[0].count,
                      })}
                    </small>
                  </div>
                ) : stationGroups.length <= 6 ? (
                  <div
                    className="imgmcp-group-pills"
                    role="radiogroup"
                    aria-label={t("screens.image.groupLabel")}
                  >
                    {stationGroups.map((group) => {
                      const active = activeUnifiedGroup === group.id;
                      return (
                        <button
                          key={group.id}
                          type="button"
                          role="radio"
                          aria-checked={active}
                          className="imgmcp-group-pill"
                          data-testid={`kaifan-image-group-all-${group.id}`}
                          disabled={busy}
                          onClick={() => applyGroupToAll(group.id)}
                        >
                          <span>{groupLabel(group.id)}</span>
                          <small className="imgmcp-group-pill-count">
                            {group.count}
                          </small>
                        </button>
                      );
                    })}
                  </div>
                ) : (
                  <select
                    className="imgmcp-group-select"
                    aria-label={t("screens.image.groupLabel")}
                    disabled={busy}
                    value={activeUnifiedGroup ?? ""}
                    onChange={(event) => {
                      if (event.target.value)
                        applyGroupToAll(event.target.value);
                    }}
                  >
                    {!activeUnifiedGroup && (
                      <option value="">{t("screens.image.groupMixed")}</option>
                    )}
                    {stationGroups.map((group) => (
                      <option key={group.id} value={group.id}>
                        {groupLabel(group.id)} ({group.count})
                      </option>
                    ))}
                  </select>
                )}
              </div>
            )}

            {allCandidates.length === 0 ? (
              <p className="imgmcp-hint" data-testid="kaifan-image-no-models">
                {t("screens.image.noAutoModels")}
              </p>
            ) : (
              <div className="imgmcp-model-list">
                {allCandidates.map((item) => {
                  const isSelected = selectedModels.has(item.modelId);
                  const isDefault = defaultModel === item.modelId;
                  const currentGroup =
                    groupByModel[item.modelId] ?? item.defaultGroup;
                  const showRowGroupPills =
                    item.groups.length > 1 && item.groups.length <= 4;
                  const showRowGroupSelect = item.groups.length > 4;
                  const showRowGroupTag =
                    item.groups.length === 1 && stationGroups.length > 1;
                  return (
                    <div
                      key={item.modelId}
                      className="imgmcp-model-row"
                      data-selected={isSelected}
                      data-testid={`kaifan-image-model-${item.modelId}`}
                    >
                      <div className="imgmcp-model-head">
                        <button
                          type="button"
                          className="imgmcp-model-toggle"
                          aria-pressed={isSelected}
                          disabled={busy}
                          onClick={() => toggleModel(item.modelId)}
                        >
                          <span
                            className="imgmcp-model-check"
                            aria-hidden="true"
                          >
                            ✓
                          </span>
                          <span className="imgmcp-model-id">
                            {item.modelId}
                          </span>
                        </button>

                        <button
                          type="button"
                          className="imgmcp-default-btn"
                          aria-pressed={isDefault}
                          disabled={busy}
                          onClick={() => pickDefaultModel(item.modelId)}
                        >
                          {isDefault
                            ? t("screens.image.isDefault")
                            : t("screens.image.setDefault")}
                        </button>
                      </div>

                      <div className="imgmcp-model-controls">
                        <span
                          className="imgmcp-source-badge"
                          data-source={item.matchSource}
                          data-testid={`kaifan-image-source-${item.modelId}`}
                        >
                          {t(`screens.image.sources.${item.matchSource}`)}
                        </span>
                        {showRowGroupTag && (
                          <span
                            className="imgmcp-group-tag"
                            data-testid={`kaifan-image-group-${item.modelId}`}
                          >
                            {groupLabel(currentGroup)}
                          </span>
                        )}
                        {showRowGroupPills && (
                          <div
                            className="imgmcp-row-group-pills"
                            role="radiogroup"
                            aria-label={t("screens.image.groupLabel")}
                            data-testid={`kaifan-image-group-${item.modelId}`}
                          >
                            {item.groups.map((g) => {
                              const active = currentGroup === g;
                              return (
                                <button
                                  key={g}
                                  type="button"
                                  role="radio"
                                  aria-checked={active}
                                  className="imgmcp-row-group-pill"
                                  data-testid={`kaifan-image-group-${item.modelId}-${g}`}
                                  disabled={busy}
                                  onClick={() => {
                                    setError(null);
                                    sound.pop(560);
                                    setGroupByModel((prev) => ({
                                      ...prev,
                                      [item.modelId]: g,
                                    }));
                                  }}
                                >
                                  {groupLabel(g)}
                                </button>
                              );
                            })}
                          </div>
                        )}
                        {showRowGroupSelect && (
                          <select
                            className="imgmcp-group-select"
                            data-testid={`kaifan-image-group-${item.modelId}`}
                            aria-label={t("screens.image.groupLabel")}
                            disabled={busy}
                            value={currentGroup}
                            onChange={(event) => {
                              setError(null);
                              setGroupByModel((prev) => ({
                                ...prev,
                                [item.modelId]: event.target.value,
                              }));
                            }}
                          >
                            {item.groups.map((g) => (
                              <option key={g} value={g}>
                                {groupLabel(g)}
                              </option>
                            ))}
                          </select>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}

            <div className="imgmcp-custom-form">
              <input
                type="text"
                className="imgmcp-custom-input"
                data-testid="kaifan-image-custom-input"
                placeholder={t("screens.image.customPlaceholder")}
                value={customInput}
                disabled={busy}
                onChange={(event) => setCustomInput(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    addCustomModel();
                  }
                }}
              />
              <button
                type="button"
                className="sb"
                data-testid="kaifan-image-custom-add"
                disabled={busy || !customInput.trim()}
                onClick={addCustomModel}
              >
                {t("screens.image.addModel")}
              </button>
            </div>
          </section>

          <section className="imgmcp-section">
            <div className="imgmcp-section-head">
              <h4>{t("screens.image.clientsTitle")}</h4>
              <small>
                {t("screens.image.selectedCount", {
                  count: selectedClients.size,
                })}
              </small>
            </div>
            <p className="imgmcp-hint">{t("screens.image.clientsHint")}</p>

            <div className="imgmcp-client-list">
              {clients.map((item) => {
                const isSelected = selectedClients.has(item.client);
                const statusTone = !item.supported
                  ? "unsupported"
                  : item.needsRepair
                    ? "repair"
                    : item.connected
                      ? "connected"
                      : item.detected
                        ? "detected"
                        : "idle";
                const statusLabel = !item.supported
                  ? t("screens.image.status.unsupported")
                  : item.needsRepair
                    ? t("screens.image.status.repair")
                    : item.connected
                      ? t("screens.image.status.connected")
                      : item.detected
                        ? t("screens.image.status.detected")
                        : t("screens.image.status.notDetected");

                return (
                  <div
                    key={item.client}
                    className="imgmcp-client-card"
                    data-selected={isSelected}
                    data-unsupported={!item.supported}
                    data-testid={`kaifan-image-client-${item.client}`}
                  >
                    <button
                      type="button"
                      className="imgmcp-client-main"
                      aria-pressed={isSelected}
                      disabled={!item.supported || busy}
                      onClick={() => toggleClient(item.client, item.supported)}
                    >
                      <span className="imgmcp-model-check" aria-hidden="true">
                        ✓
                      </span>
                      <img
                        className="imgmcp-client-icon"
                        src={CLIENT_ICONS[item.client]}
                        alt=""
                      />
                      <span className="imgmcp-client-info">
                        <span className="imgmcp-client-name">
                          {t(`screens.image.clients.${item.client}.name`)}
                        </span>
                        <span className="imgmcp-client-sub">
                          {t(`screens.image.clients.${item.client}.desc`)}
                        </span>
                      </span>
                    </button>

                    <div className="imgmcp-client-right">
                      <span
                        className="imgmcp-status-pill"
                        data-tone={statusTone}
                      >
                        {statusLabel}
                      </span>
                      {item.connected && (
                        <button
                          type="button"
                          className="lnk"
                          data-testid={`kaifan-image-disconnect-${item.client}`}
                          disabled={busy}
                          onClick={() => void handleDisconnect(item.client)}
                        >
                          {t("screens.image.disconnectOne")}
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </section>

          {(connectedCount > 0 || appliedClients.length > 0) && (
            <section className="imgmcp-section">
              <div className="imgmcp-section-head">
                <h4>{t("screens.image.tryTitle")}</h4>
              </div>
              <div className="imgmcp-prompt-card">
                <code>{samplePrompt}</code>
                <div className="imgmcp-prompt-foot">
                  <span>{t("screens.image.tryToolsList")}</span>
                  <button
                    type="button"
                    className="sb"
                    data-testid="kaifan-image-copy-prompt"
                    onClick={() => void copyPrompt()}
                  >
                    {copiedPrompt
                      ? t("screens.image.copied")
                      : t("screens.image.copyPrompt")}
                  </button>
                </div>
              </div>
            </section>
          )}

          <p className="imgmcp-security-note">
            {t("screens.image.securityNote")}
          </p>
        </>
      )}
    </Drawer>
  );
}
