import { FormEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Icon } from "./Icon";
import { ApiProfileDialog } from "./ApiProfileDialog";
import { ClaudeLoginDialog } from "./ClaudeLoginDialog";
import { CodexLoginDialog } from "./CodexLoginDialog";
import { CodexLoginFlowError, runCodexLogin, type CodexLoginStatus } from "./codex-login-flow";
import { AntigravityLoginDialog } from "./AntigravityLoginDialog";
import { runAntigravityLogin, type AntigravityLoginStatus } from "./antigravity-login-flow";
import { AppearanceSettings, useAppearance } from "./Appearance";
import { TitleBar } from "./TitleBar";
import { Dashboard } from "./Dashboard";
import { NetworkSettings } from "./NetworkSettings";
import { configuredReasoningLevels, formatQuotaReset, normalizeQuota, quotaTarget } from "./ui-state";
import type { ModelSettings, QuotaSnapshot } from "./ui-state";
import { friendlyMessage, shortDetail, runtimeLine, runtimeStatusLabel } from "./service-status";

type HealthState = "unknown" | "healthy" | "warning" | "error";
type ProfileKind = "account" | "api";

type ProfileRecord = {
  id: string;
  service: string;
  name: string;
  kind: ProfileKind;
  account?: { subject?: string | null; email?: string | null; workspace_id?: string | null } | null;
  connection: Record<string, string>;
  secret_ref?: string | null;
};

type ServiceSnapshot = {
  service: string;
  desired: { account_profile?: string | null; api_profile?: string | null };
  persisted: { account_profile?: string | null; api_profile?: string | null };
  runtime: { verified: boolean; provider_id?: string | null; running: boolean; reload_required: boolean };
  health: HealthState;
  detail: string;
};

type BootstrapSnapshot = {
  platform: string;
  config_root: string;
  services: ServiceSnapshot[];
  errors: string[];
  demo_mode: boolean;
  demo_onboarding: boolean;
};

type ClientDiscoveryRecord = {
  service: string;
  found: boolean;
  display_name: string;
  executable?: string | null;
  data_root?: string | null;
  launchable: boolean;
};

type ReleaseInfo = {
  version: string;
  channel: string;
  update_endpoint?: string | null;
  updater_ready: boolean;
};

type UpdateInstallResult = {
  installed: boolean;
  version?: string | null;
  detail: string;
};

type UpdateCheckResult = {
  configured: boolean;
  current_version: string;
  latest_version?: string | null;
  update_available: boolean;
  download_url?: string | null;
  detail: string;
};

type CodexModelSyncResult = {
  profile_id: string;
  model_count: number;
  models: string[];
  catalog_path: string;
};


type CodexSessionSummary = {
  sessions_dir_exists: boolean;
  archived_sessions_dir_exists: boolean;
  session_index_exists: boolean;
  state_db_count: number;
  thread_rows?: number | null;
  thread_identity_sha256?: string | null;
  error?: string | null;
};

type CodexThreadRecord = {
  id: string;
  rollout_path: string;
  model_provider: string;
  model: string;
  cwd: string;
  title: string;
};

type RolloutMetadata = {
  thread_id: string;
  path: string;
  size: number;
  sha256: string;
  model_provider: string;
  multi_agent_version: string;
};

type NewlineRepairPlan = {
  status: "clean" | "repairable" | "unsafe";
  thread_id: string;
  rollout_path: string;
  invalid_physical_lines: number;
  recovered_records: number;
  errors: string[];
};

type NewlineRepairApplyReport = {
  changed: boolean;
  backup_path?: string | null;
  source_sha256: string;
  result_sha256: string;
  recovered_records: number;
};

type OperationEvent = {
  operation_id: string;
  phase: string;
  state: string;
  message: string;
  completed_steps?: number | null;
  total_steps?: number | null;
};

const serviceTitles: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  antigravity: "Antigravity",
};

const serviceMeta: Record<string, { glyph: string; subtitle: string }> = {
  claude: { glyph: "CL", subtitle: "账号与 API 路由" },
  codex: { glyph: "CX", subtitle: "账号、API 与混合路由" },
  antigravity: { glyph: "AG", subtitle: "账号切换与额度" },
};

type ProviderAction = { key: string; label: string; group: "常用" | "维护"; accent?: boolean; overflow?: boolean };
const providerActions: Record<string, ProviderAction[]> = {
  claude: [
    { group:"常用", key:"new_account", label:"新建账号", accent:true },
    { group:"常用", key:"account_detail", label:"账号详情" },
    { group:"常用", key:"edit_account", label:"重新授权" },
    { group:"常用", key:"new_api", label:"新建 API" },
    { group:"常用", key:"edit_api", label:"编辑 API" },
    { group:"常用", key:"global_settings", label:"全局设置…" },
    { group:"常用", key:"delete", label:"删除" },
    { group:"维护", key:"clear_account", label:"清除账号" },
    { group:"维护", key:"clear_api", label:"清除 API" },
    { group:"维护", key:"save_current", label:"保存当前 OAuth 登录" },
    { group:"维护", key:"import_live", label:"导入客户端设置", overflow:true },
    { group:"维护", key:"data_dir", label:"数据目录", overflow:true },
  ],
  codex: [
    { group:"常用", key:"new_account", label:"新建账号", accent:true },
    { group:"常用", key:"account_detail", label:"账号详情" },
    { group:"常用", key:"new_api", label:"新建 API" },
    { group:"常用", key:"edit_api", label:"编辑 API" },
    { group:"常用", key:"delete", label:"删除" },
    { group:"维护", key:"stop", label:"停止任务", overflow:true },
    { group:"维护", key:"data_dir", label:"数据目录", overflow:true },
  ],
  antigravity: [
    { group:"常用", key:"new_account", label:"新建账号", accent:true },
    { group:"常用", key:"delete", label:"删除" },
    { group:"常用", key:"quota", label:"额度" },
    { group:"维护", key:"clear_login", label:"清除登录信息" },
    { group:"维护", key:"popup_suppressor", label:"弹窗屏蔽" },
    { group:"维护", key:"save_current", label:"从当前登录生成账号", overflow:true },
    { group:"维护", key:"stop", label:"停止任务", overflow:true },
    { group:"维护", key:"data_dir", label:"数据目录", overflow:true },
  ],
};

function healthText(health?: HealthState) {
  if (health === "healthy") return "正常";
  if (health === "warning") return "需关注";
  if (health === "error") return "异常";
  return "待检测";
}

function greetingNow() {
  const hour = new Date().getHours();
  if (hour >= 5 && hour < 12) return "早上好";
  if (hour < 18) return "下午好";
  return "晚上好";
}

function overviewScore(services?: ServiceSnapshot[]) {
  const per = 100 / 3;
  let score = 0;
  for (const key of ["claude", "codex", "antigravity"]) {
    const health = services?.find((item) => item.service === key)?.health;
    if (health === "healthy") score += per;
    else if (health === "warning") score += per * 0.55;
    else if (health === "error") score += per * 0.1;
    else score += per * 0.35;
  }
  return Math.round(score);
}

function routeParts(service?: ServiceSnapshot) {
  if (!service) return [];
  const parts: string[] = [];
  if (service.persisted.account_profile) parts.push(`账号 · ${service.persisted.account_profile}`);
  if (service.persisted.api_profile) parts.push(`API · ${service.persisted.api_profile}`);
  return parts;
}

function currentLabel(service?: ServiceSnapshot) {
  const account = service?.persisted.account_profile;
  const api = service?.persisted.api_profile;
  if (account && api) return `${account} + ${api}`;
  return account || api || "未配置";
}

function profileDetail(profile: ProfileRecord) {
  return profile.account?.email || profile.connection.ANTHROPIC_BASE_URL || profile.connection.base_url || "本地账号";
}

export function App() {
  const appearance = useAppearance();
  const [editingApi, setEditingApi] = useState<ProfileRecord | null>(null);
  const [claudeLogin, setClaudeLogin] = useState<"new" | "reauthorize" | "capture" | null>(null);
  const [snapshot, setSnapshot] = useState<BootstrapSnapshot | null>(null);
  const [profiles, setProfiles] = useState<ProfileRecord[]>([]);
  const [codexSessions, setCodexSessions] = useState<CodexSessionSummary | null>(null);
  const [showSessionMaintenance, setShowSessionMaintenance] = useState(false);
  const [codexThreads, setCodexThreads] = useState<CodexThreadRecord[]>([]);
  const [selectedThreadId, setSelectedThreadId] = useState("");
  const [rolloutMetadata, setRolloutMetadata] = useState<RolloutMetadata | null>(null);
  const [newlinePlan, setNewlinePlan] = useState<NewlineRepairPlan | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [active, setActive] = useState("dashboard");
  const [search, setSearch] = useState("");
  const [showCreate, setShowCreate] = useState(false);
  const [showCapture, setShowCapture] = useState(false);
  const [hybridAccount, setHybridAccount] = useState("");
  const [hybridApi, setHybridApi] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [profileFilter, setProfileFilter] = useState<"all" | ProfileKind>("all");
  const [selectedProfileId, setSelectedProfileId] = useState("");
  const [operationEvents, setOperationEvents] = useState<OperationEvent[]>([]);
  const [clients, setClients] = useState<ClientDiscoveryRecord[]>([]);
  const [releaseInfo, setReleaseInfo] = useState<ReleaseInfo | null>(null);
  const [updateResult, setUpdateResult] = useState<UpdateCheckResult | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [clientActionBusy, setClientActionBusy] = useState(false);
  const [showOnboarding, setShowOnboarding] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [showCodexModelSettings, setShowCodexModelSettings] = useState(false);
  const [syncingModels, setSyncingModels] = useState(false);
  const [modelSyncMessage, setModelSyncMessage] = useState<{ profile: string; text: string } | null>(null);
  const reasoningDraftDirty = useRef(false);
  const [quotaByAccount, setQuotaByAccount] = useState<Record<string, QuotaSnapshot>>({});
  const [quotaPending, setQuotaPending] = useState<string | null>(null);
  const [quotaErrors, setQuotaErrors] = useState<Record<string, string>>({});
  const [quotaCheckedAt, setQuotaCheckedAt] = useState<Record<string, string>>({});
  const [showAccountDetail, setShowAccountDetail] = useState(false);
  const [modelSettings, setModelSettings] = useState<ModelSettings | null>(null);
  const [editingModel, setEditingModel] = useState("");
  const [reasoningLevels, setReasoningLevels] = useState<string[]>([]);
  const [modelSettingsLoading, setModelSettingsLoading] = useState(false);
  const [modelSettingsError, setModelSettingsError] = useState("");
  const activeRef = useRef(active);
  activeRef.current = active;
  const profileRequest = useRef(0);
  const initializedRoute = useRef(false);
  const [showClaudeGlobalSettings, setShowClaudeGlobalSettings] = useState(false);
  const [claudeGlobalStatus, setClaudeGlobalStatus] = useState<Record<string, unknown> | null>(null);
  const [codexLoginStatus, setCodexLoginStatus] = useState<CodexLoginStatus | null>(null);
  const codexLoginAbort = useRef<AbortController | null>(null);
  const [antigravityLoginStatus, setAntigravityLoginStatus] = useState<AntigravityLoginStatus | null>(null);
  const antigravityLoginAbort = useRef<AbortController | null>(null);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; codexLoginAbort.current?.abort(); antigravityLoginAbort.current?.abort(); }; }, []);
  useEffect(() => {
    if (!showClaudeGlobalSettings) return;
    let stopped = false;
    setClaudeGlobalStatus(null);
    invoke<Record<string, unknown>>("claude_global_settings_status")
      .then(status => { if (!stopped) setClaudeGlobalStatus(status); })
      .catch(reason => { if (!stopped) setError(String(reason)); });
    return () => { stopped = true; };
  }, [showClaudeGlobalSettings]);
  const [showTechnicalLog, setShowTechnicalLog] = useState(false);
  const [showMaintenance, setShowMaintenance] = useState(false);
  const [technicalLog, setTechnicalLog] = useState<string[]>([]);
  const [popupSuppressorOn, setPopupSuppressorOn] = useState(false);
  const [popupSuppressorDetail, setPopupSuppressorDetail] = useState("");
  const [orchestrationEnabled, setOrchestrationEnabled] = useState(false);
  const [orchestrationStatus, setOrchestrationStatus] = useState("未检查");

  useEffect(() => {
    if (active !== "antigravity") return;
    let disposed = false;
    const poll = () => invoke<{enabled: boolean; detail: string}>("antigravity_popup_status")
      .then(state => { if (!disposed) { setPopupSuppressorOn(state.enabled); setPopupSuppressorDetail(state.detail); } }).catch(() => undefined);
    void poll(); const timer = setInterval(poll, 2500);
    return () => { disposed = true; clearInterval(timer); };
  }, [active]);

  const snapshotRequest = useRef(0);
  const snapshotPending = useRef(0);
  const switching = useRef(false);
  switching.current = busy !== null || clientActionBusy;
  const refreshSnapshot = useCallback(async () => {
    const request = ++snapshotRequest.current;
    ++snapshotPending.current;
    try {
      const next = await invoke<BootstrapSnapshot>("bootstrap_snapshot");
      // A slow pre-switch/focus probe must not replace newer observations.
      if (request !== snapshotRequest.current) return;
      setSnapshot(next);
      if (next.demo_mode && next.demo_onboarding) setShowOnboarding(true);
    } finally {
      --snapshotPending.current;
    }
  }, []);

  useEffect(() => {
    const observe = () => {
      if (document.visibilityState === "hidden" || switching.current || snapshotPending.current) return;
      refreshSnapshot().catch((reason) => setError(`状态检测失败：${String(reason)}`));
    };
    const timer = window.setInterval(observe, 15000);
    window.addEventListener("focus", observe);
    document.addEventListener("visibilitychange", observe);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", observe);
      document.removeEventListener("visibilitychange", observe);
    };
  }, [refreshSnapshot]);

  const refreshProfiles = useCallback(async (service: string) => {
    const request = ++profileRequest.current;
    const next = await invoke<ProfileRecord[]>("list_profiles", { service });
    if (request === profileRequest.current && activeRef.current === service) setProfiles(next);
  }, []);

  const refreshCodexSessions = useCallback(async () => {
    const next = await invoke<CodexSessionSummary>("codex_session_summary");
    setCodexSessions(next);
  }, []);

  const inspectCodexThread = useCallback(async (threadId: string) => {
    if (!threadId) return;
    const [metadata, plan] = await Promise.all([
      invoke<RolloutMetadata>("codex_rollout_inspect", { threadId }),
      invoke<NewlineRepairPlan>("codex_rollout_newline_plan", { threadId }),
    ]);
    setRolloutMetadata(metadata);
    setNewlinePlan(plan);
  }, []);

  const openSessionMaintenance = useCallback(async () => {
    setError("");
    setBusy("__session_load__");
    try {
      const threads = await invoke<CodexThreadRecord[]>("codex_threads");
      setCodexThreads(threads);
      const initial = selectedThreadId && threads.some((thread) => thread.id === selectedThreadId)
        ? selectedThreadId
        : (threads[0]?.id || "");
      setSelectedThreadId(initial);
      if (initial) await inspectCodexThread(initial);
      else {
        setRolloutMetadata(null);
        setNewlinePlan(null);
      }
      setShowSessionMaintenance(true);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  }, [inspectCodexThread, selectedThreadId]);

  const chooseSessionThread = async (threadId: string) => {
    setSelectedThreadId(threadId);
    setError("");
    setBusy("__session_inspect__");
    try {
      await inspectCodexThread(threadId);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  const repairSelectedNewlines = async () => {
    if (!selectedThreadId || newlinePlan?.status !== "repairable") return;
    const confirmed = window.confirm(
      `将修复会话 ${selectedThreadId} 的 ${newlinePlan.invalid_physical_lines} 个异常物理行。CCA 会先生成并校验备份，是否继续？`,
    );
    if (!confirmed) return;
    setError("");
    setNotice("");
    setBusy("__session_repair__");
    try {
      const report = await invoke<NewlineRepairApplyReport>("codex_apply_rollout_newline_repair", {
        threadId: selectedThreadId,
      });
      setNotice(report.changed
        ? `会话断行已修复并校验，恢复点已保存。修复记录：${report.recovered_records}`
        : "该 rollout 已经干净，无需修改。");
      await Promise.all([inspectCodexThread(selectedThreadId), refreshCodexSessions()]);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  useEffect(() => {
    // Appearance owns the native and web theme together.
    refreshSnapshot().catch((reason) => setError(String(reason)));
    invoke<ClientDiscoveryRecord[]>("discover_clients")
      .then((records) => setClients(records))
      .catch((reason) => setError(String(reason)));
    invoke<ReleaseInfo>("release_info")
      .then((info) => setReleaseInfo(info))
      .catch((reason) => setError(String(reason)));
    try {
      setShowOnboarding(false);
    } catch {
      setShowOnboarding(false);
    }
  }, [refreshSnapshot]);

  useEffect(() => {
    setError("");
    setNotice("");
    setShowMaintenance(false);
    setShowCreate(false); setShowCapture(false); setShowAccountDetail(false);
    setClaudeLogin(null); setEditingApi(null);
    setShowClaudeGlobalSettings(false); setShowCodexModelSettings(false); setShowSessionMaintenance(false);
    setProfiles([]); setSelectedProfileId(""); setProfileFilter("all"); setSearch("");
    ++profileRequest.current;
    initializedRoute.current = false;
    if (active === "dashboard") return;
    refreshProfiles(active).catch((reason) => { if (activeRef.current === active) setError(String(reason)); });
    if (active === "codex") {
      refreshCodexSessions().catch((reason) => setError(String(reason)));
      invoke<Record<string, unknown>>("codex_orchestration_status")
        .then((data) => {
          if (activeRef.current !== "codex") return;
          const on = Boolean(data.ultra_v2_compatibility_enabled && data.proactive_multi_agent_enabled);
          const effective = Boolean(data.ultra_v2_compatibility_effective && data.proactive_multi_agent_effective);
          setOrchestrationEnabled(on); setOrchestrationStatus(on ? (effective ? "已生效" : "已保存，待客户端生效") : "已关闭");
        })
        .catch(() => setOrchestrationStatus("未检查"));
    }
  }, [active, refreshProfiles, refreshCodexSessions]);

  const selected = useMemo(
    () => snapshot?.services.find((item) => item.service === active),
    [snapshot, active],
  );
  const activeClient = useMemo(
    () => clients.find((client) => client.service === active),
    [clients, active],
  );
  const filteredProfiles = useMemo(() => {
    const query = search.trim().toLowerCase();
    return profiles.filter((profile) => {
      if (profileFilter !== "all" && profile.kind !== profileFilter) return false;
      if (!query) return true;
      return `${profile.name} ${profile.id} ${profileDetail(profile)}`.toLowerCase().includes(query);
    });
  }, [profiles, search, profileFilter]);
  const accountProfiles = useMemo(() => profiles.filter((profile) => profile.kind === "account"), [profiles]);
  const apiProfiles = useMemo(() => profiles.filter((profile) => profile.kind === "api"), [profiles]);
  const selectedProfile = useMemo(
    () => profiles.find((profile) => profile.service === active && profile.id === selectedProfileId) || null,
    [profiles, selectedProfileId, active],
  );
  const quotaProfileId = quotaTarget(active, selectedProfile, selected?.persisted.account_profile);
  const quotaKey = `${active}:${quotaProfileId}`;
  const quota = quotaByAccount[quotaKey] || null;
  const quotaBusy = quotaPending === quotaKey;
  const quotaError = quotaErrors[quotaKey] || "";
  const quotaAccountName = profiles.find((profile) => profile.kind === "account" && profile.id === quotaProfileId)?.name || quotaProfileId;
  const routeDirty = hybridAccount !== (selected?.persisted.account_profile || "") || hybridApi !== (selected?.persisted.api_profile || "");
  const selectedCodexModels = useMemo(() => {
    if (selectedProfile?.service !== "codex" || selectedProfile.kind !== "api") return [] as string[];
    try {
      const raw = selectedProfile.connection.synced_models_json;
      const rows = raw ? JSON.parse(raw) : [];
      return Array.isArray(rows) ? rows.map(String).filter(Boolean) : [];
    } catch {
      return [] as string[];
    }
  }, [selectedProfile]);

  useEffect(() => {
    if (active !== "codex" || !selected || initializedRoute.current) return;
    setHybridAccount(selected.persisted.account_profile || "");
    setHybridApi(selected.persisted.api_profile || "");
    initializedRoute.current = true;
  }, [active, selected]);

  useEffect(() => {
    if (!showCodexModelSettings || selectedProfile?.kind !== "api" || active !== "codex") return;
    let cancelled = false;
    setEditingModel(selectedProfile.connection.model || "");
    reasoningDraftDirty.current = false;
    setModelSyncMessage(null);
    setModelSettings(null); setModelSettingsError(""); setModelSettingsLoading(true);
    invoke<ModelSettings>("codex_model_settings", { profileId: selectedProfile.id })
      .then((result) => { if (!cancelled) setModelSettings(result); })
      .catch((reason) => { if (!cancelled) setModelSettingsError(String(reason)); })
      .finally(() => { if (!cancelled) setModelSettingsLoading(false); });
    return () => { cancelled = true; };
  }, [showCodexModelSettings, selectedProfile?.id, active]);

  useEffect(() => {
    if (selectedProfile?.kind === "api" && showCodexModelSettings && !reasoningDraftDirty.current) {
      setReasoningLevels(configuredReasoningLevels(selectedProfile.connection, editingModel, modelSettings));
    }
  }, [editingModel, modelSettings, selectedProfile, showCodexModelSettings]);

  const checkForUpdate = async () => {
    setCheckingUpdate(true);
    try {
      const result = await invoke<UpdateCheckResult>("check_for_update");
      setUpdateResult(result);
    } catch (reason) {
      setUpdateResult({
        configured: true,
        current_version: releaseInfo?.version || "unknown",
        update_available: false,
        detail: String(reason),
      });
    } finally {
      setCheckingUpdate(false);
    }
  };

  const installVerifiedUpdate = async () => {
    setInstallingUpdate(true);
    setError("");
    try {
      const result = await invoke<UpdateInstallResult>("install_verified_update");
      setNotice(result.detail);
      if (!result.installed) {
        await checkForUpdate();
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setInstallingUpdate(false);
    }
  };

  const runClientAction = async (kind: "launch" | "restart") => {
    if (!activeClient?.found) {
      setError(`未检测到 ${serviceTitles[active]} 客户端，无法执行该操作。`);
      return;
    }
    if (kind === "restart") {
      const confirmed = window.confirm(`CCA 将关闭并重新启动 ${serviceTitles[active]}。未保存的客户端界面状态可能丢失，是否继续？`);
      if (!confirmed) return;
    }
    setClientActionBusy(true);
    setError("");
    setNotice("");
    try {
      const detail = await invoke<string>(kind === "launch" ? "launch_client" : "restart_client", { service: active });
      setNotice(detail);
      await new Promise((resolve) => window.setTimeout(resolve, 700));
      await refreshSnapshot();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setClientActionBusy(false);
    }
  };

  const switchProfile = async (profile: ProfileRecord, preserveOtherLane = true) => {
    setError("");
    setNotice("");
    setBusy(profile.id);
    try {
      const live = snapshot?.services.find((service) => service.service === profile.service)?.persisted;
      const account = profile.kind === "account" ? profile.id : live?.account_profile;
      const api = profile.kind === "api" ? profile.id : live?.api_profile;
      const events = profile.service === "codex" && preserveOtherLane && account && api
        ? await invoke<OperationEvent[]>("switch_hybrid_and_activate", { accountId: account, apiId: api })
        : await invoke<OperationEvent[]>("switch_profile_and_activate", { service: profile.service, id: profile.id });
      if (profile.service === "codex") initializedRoute.current = false;
      setOperationEvents(events);
      setTechnicalLog((rows) => [...rows.slice(-180), ...events.map((item) => `[${item.phase}] ${item.message}`)]);
      if (activeRef.current === profile.service) setNotice(friendlyMessage(events.at(-1)?.message || "切换完成", profile.service));
      await Promise.all([refreshProfiles(profile.service), refreshSnapshot()]);
      return true;
    } catch (reason) {
      setError(String(reason));
      initializedRoute.current = false;
      await Promise.allSettled([refreshProfiles(profile.service), refreshSnapshot()]);
      return false;
    } finally {
      setBusy(null);
    }
  };

  const switchHybrid = async () => {
    if (!hybridAccount || !hybridApi) return;
    setError("");
    setNotice("");
    setBusy("__hybrid__");
    try {
      const events = await invoke<OperationEvent[]>("switch_hybrid_and_activate", {
        accountId: hybridAccount,
        apiId: hybridApi,
      });
      setOperationEvents(events);
      setTechnicalLog((rows) => [...rows.slice(-180), ...events.map((item) => `[${item.phase}] ${item.message}`)]);
      setNotice(events.at(-1)?.message || "Hybrid 路由已应用");
      await Promise.all([refreshProfiles("codex"), refreshSnapshot()]);
    } catch (reason) {
      setError(String(reason));
      initializedRoute.current = false;
      await Promise.allSettled([refreshProfiles("codex"), refreshSnapshot()]);
    } finally {
      setBusy(null);
    }
  };

  const applyCodexRoute = async () => {
    if (hybridAccount && hybridApi) {
      await switchHybrid();
      return;
    }
    const target = hybridAccount
      ? accountProfiles.find((profile) => profile.id === hybridAccount)
      : apiProfiles.find((profile) => profile.id === hybridApi);
    if (!target) {
      setError("请至少选择一个 Codex 登录账号或 API 配置。");
      return;
    }
    await switchProfile(target, false);
  };

  const captureCodexAccount = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const formElement = event.currentTarget;
    const form = new FormData(formElement);
    setError("");
    setBusy("__capture__");
    try {
      await invoke<ProfileRecord>("capture_codex_account", {
        input: {
          id: String(form.get("id") || "").trim(),
          name: String(form.get("name") || "").trim(),
        },
      });
      formElement.reset();
      setShowCapture(false);
      setNotice("当前 Codex ChatGPT 账号已保存；认证材料只进入系统凭据库。");
      await Promise.all([refreshProfiles("codex"), refreshSnapshot()]);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  const captureAntigravityAccount = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const formElement = event.currentTarget;
    const form = new FormData(formElement);
    setError("");
    setBusy("__capture__");
    try {
      await invoke<ProfileRecord>("capture_antigravity_account", {
        input: {
          id: String(form.get("id") || "").trim(),
          name: String(form.get("name") || "").trim(),
        },
      });
      formElement.reset();
      setShowCapture(false);
      setNotice("当前 Antigravity 账号已保存；OAuth 状态只进入系统凭据库。");
      await Promise.all([refreshProfiles("antigravity"), refreshSnapshot()]);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  const createProfile = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const formElement = event.currentTarget;
    const form = new FormData(formElement);
    setError("");
    setBusy("__create__");
    try {
      await invoke<ProfileRecord>("save_api_profile", {
        input: {
          service: active,
          id: String(form.get("id") || "").trim(),
          name: String(form.get("name") || "").trim(),
          base_url: String(form.get("base_url") || "").trim(),
          secret: String(form.get("secret") || ""),
          env: {},
        },
      });
      formElement.reset();
      setShowCreate(false);
      setNotice("Profile 已保存；密钥只进入系统凭据库。")
      await refreshProfiles(active);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  const saveCodexModelSettings = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const formElement = event.currentTarget;
    const form = new FormData(formElement);
    const profileId = String(form.get("profile_id") || "").trim();
    if (!profileId) return;
    setBusy("__codex_settings__");
    setError("");
    try {
      const updated = await invoke<ProfileRecord>("update_codex_api_settings", {
        input: {
          profile_id: profileId,
          name: String(form.get("profile_name") || ""),
          base_url: String(form.get("base_url") || ""),
          secret: String(form.get("secret") || ""),
          model: String(form.get("model") || ""),
          reasoning_effort: String(form.get("reasoning_effort") || ""),
          service_tier: String(form.get("service_tier") || ""),
          model_verbosity: String(form.get("model_verbosity") || ""),
          plan_reasoning_effort: String(form.get("plan_reasoning_effort") || ""),
          reasoning_summary: String(form.get("reasoning_summary") || ""),
          auto_compact_token_limit: String(form.get("auto_compact_token_limit") || ""),
          supported_reasoning_levels: form.getAll("supported_reasoning_levels").map(String),
        },
      });
      setNotice(`已保存 ${updated.name} 的模型设置。再次应用该 API/Hybrid 路由后写入 Codex config.toml。`);
      setShowCodexModelSettings(false);
      await refreshProfiles("codex");
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  const syncCodexModels = async (profileId?: string) => {
    const target = profileId || (selectedProfile?.kind === "api" ? selectedProfile.id : selected?.persisted.api_profile || "");
    if (!target) {
      setError("请先选择一个 Codex API，或先应用一个 API 路由。 ");
      return;
    }
    if (syncingModels) return;
    setSyncingModels(true);
    setModelSyncMessage(null);
    setNotice("");
    setError("");
    try {
      const result = await invoke<CodexModelSyncResult>("sync_codex_upstream_models", { profileId: target });
      const message = `已同步 ${result.model_count} 个上游模型，自定义模型设置已保留。`;
      setNotice(message);
      setModelSyncMessage({ profile: target, text: message });
      await refreshProfiles("codex");
      if (showCodexModelSettings && selectedProfile?.id === target && activeRef.current === "codex") {
        const settings = await invoke<ModelSettings>("codex_model_settings", { profileId: target });
        setModelSettings(settings);
        setModelSettingsError("");
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setSyncingModels(false);
    }
  };

  const queryQuota = async (service = active) => {
    if (service !== "codex" && service !== "antigravity") return;
    const account = snapshot?.services.find((item) => item.service === service)?.persisted.account_profile;
    const target = quotaTarget(service, selectedProfile, account);
    if (!target || quotaPending) return;
    const key = `${service}:${target}`;
    setQuotaPending(key); setQuotaErrors((rows) => ({ ...rows, [key]: "" }));
    try {
      const command = `${service}_quota`;
      const raw = await invoke<QuotaSnapshot>(command, { profileId: target });

      const result = normalizeQuota(raw, service, target);
      setQuotaByAccount((rows) => ({ ...rows, [key]: result }));
      setQuotaCheckedAt((rows) => ({ ...rows, [key]: new Date().toLocaleTimeString("zh-CN", { hour12: false }) }));
      if (result.state === "error") setQuotaErrors((rows) => ({ ...rows, [key]: result.detail || result.headline }));
    } catch (reason) {
      setQuotaErrors((rows) => ({ ...rows, [key]: friendlyMessage(String(reason)) }));
    } finally { setQuotaPending(null); }
  };

  const appendTechnicalLog = (line: string) => setTechnicalLog((rows) => [...rows.slice(-199), line]);

  const runNativeMaintenance = async (service: string, command: string, args: Record<string, unknown>, label: string): Promise<boolean> => {
    setBusy(label); setError("");
    try {
      const report = await invoke<{ message: string; warnings: string[]; backup_ref: string | null; backup_dir?: string }>(command, args);
      appendTechnicalLog(report.message);
      for (const warning of report.warnings) appendTechnicalLog(`[warn] ${warning}`);
      if (report.backup_ref) appendTechnicalLog(`[backup] ${report.backup_ref}`);
      if (report.backup_dir) appendTechnicalLog(`[backup-dir] ${report.backup_dir}`);
      await Promise.all([refreshSnapshot(), refreshProfiles(service)]);
      setNotice([report.message, ...report.warnings].join(" "));
      return true;
    } catch (reason) {
      const text = String(reason); appendTechnicalLog(`[error] ${text}`); setError(text);
      await Promise.allSettled([refreshSnapshot(), refreshProfiles(service)]);
      return false;
    } finally { setBusy(null); }
  };

  const captureClaudeAccount = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy !== null) return;
    const form = new FormData(event.currentTarget);
    const id = String(form.get("id") || "").trim();
    if (!id) return;
    setBusy("保存 Claude 账号"); setError("");
    try {
      await invoke("capture_claude_account", { input: { id, name: String(form.get("name") || id).trim() || id, email: "", replace: false } });
      setShowCapture(false);
      await Promise.all([refreshProfiles("claude"), refreshSnapshot()]);
      setNotice("Claude 当前账号已保存，现有登录和 API 未改变。");
    } catch (reason) { setError(String(reason)); }
    finally { setBusy(null); }
  };

  const cancelCodexLogin = () => {
    if (!codexLoginAbort.current || codexLoginStatus?.state === "activating") return;
    codexLoginAbort.current.abort();
    setCodexLoginStatus(status => status ? { ...status, state: "cancelling", authorize_url: null, message: "正在取消登录；不会继续自动切换客户端。" } : status);
  };

  const createCodexAccount = async () => {
    if (busy !== null || codexLoginAbort.current) return;
    const controller = new AbortController();
    codexLoginAbort.current = controller;
    const apiId = hybridApi || null;
    setBusy("Codex 登录"); setError(""); setNotice("");
    setCodexLoginStatus({ session_id: "", state: "starting", message: "正在准备独立浏览器授权。" });
    appendTechnicalLog("[run] Rust native Codex browser login");
    try {
      const outcome = await runCodexLogin({ invoke, apiId, signal: controller.signal,
        onStatus: status => {
          if (!mounted.current) return;
          setCodexLoginStatus(controller.signal.aborted && ["waiting", "exchanging"].includes(status.state)
            ? { ...status, state: "cancelling", authorize_url: null, message: "正在取消登录；不会继续自动切换客户端。" } : status);
        },
      });
      if (!mounted.current) return;
      if (outcome.profile) {
        setSelectedProfileId(outcome.profile.id);
        if (outcome.activated) { setHybridAccount(outcome.profile.id); initializedRoute.current = false; }
      }
      if (outcome.conversations) {
        appendTechnicalLog(JSON.stringify(outcome.conversations, null, 2));
        const warnings = [...outcome.conversations.warnings];
        if (outcome.conversations.missing_rollout_files) warnings.push(`${outcome.conversations.missing_rollout_files} 条历史记录的聊天文件已不存在，未重建聊天内容。`);
        if (warnings.length) setError(`账号已切换，但会话恢复有保留项：${warnings.join("；")}`);
      }
      setNotice(outcome.activated ? `Codex 账号 ${outcome.profile?.name} 已保存并切换。`
        : outcome.profile ? "授权结果已保存到列表；你已取消后续操作，因此未切换当前客户端。" : "Codex 登录已取消，当前账号与 API 未改变。");
      await Promise.allSettled([refreshSnapshot(), refreshProfiles("codex"), refreshCodexSessions()]);
    } catch (reason) {
      if (!mounted.current) return;
      const saved = reason instanceof CodexLoginFlowError ? reason.savedProfile : null;
      const detail = reason instanceof Error ? reason.message : String(reason);
      const message = saved ? `账号 ${saved.name} 已保存，但自动切换未完成：${detail}。可在账号列表中重试切换。` : detail;
      appendTechnicalLog(`[error] ${message}`); setError(message);
      if (saved) { setSelectedProfileId(saved.id); await Promise.allSettled([refreshProfiles("codex"), refreshSnapshot()]); }
    } finally {
      if (codexLoginAbort.current === controller) codexLoginAbort.current = null;
      if (mounted.current) { setCodexLoginStatus(null); setBusy(null); }
    }
  };

  const cancelAntigravityLogin = () => {
    if (!antigravityLoginAbort.current) return;
    antigravityLoginAbort.current.abort();
    setAntigravityLoginStatus(status => status && !["completed", "cancelled", "error"].includes(status.state)
      ? { ...status, state: "cancelling", authorize_url: null, message: "正在取消授权并清理独立验证进程。" } : status);
  };

  const createAntigravityAccount = async () => {
    if (busy !== null || antigravityLoginAbort.current) return;
    const controller = new AbortController();
    antigravityLoginAbort.current = controller;
    setBusy("Antigravity 登录"); setError(""); setNotice("");
    setAntigravityLoginStatus({ session_id: "", state: "starting", message: "正在准备独立 Google 浏览器授权。" });
    appendTechnicalLog("[run] Rust native Antigravity browser login");
    try {
      const profile = await runAntigravityLogin({ invoke, signal: controller.signal,
        onStatus: status => { if (mounted.current) setAntigravityLoginStatus(status); },
      });
      if (!mounted.current) return;
      if (profile) {
        setSelectedProfileId(profile.id);
        setNotice(`Antigravity 账号 ${profile.name} 已完成后台验证并保存；当前客户端未切换。`);
      } else setNotice("Antigravity 授权已取消，当前账号和聊天未改变。");
      await Promise.allSettled([refreshProfiles("antigravity"), refreshSnapshot()]);
    } catch (reason) {
      if (!mounted.current) return;
      const message = reason instanceof Error ? reason.message : String(reason);
      appendTechnicalLog(`[error] ${message}`); setError(message);
      await Promise.allSettled([refreshProfiles("antigravity"), refreshSnapshot()]);
    } finally {
      if (antigravityLoginAbort.current === controller) antigravityLoginAbort.current = null;
      if (mounted.current) { setAntigravityLoginStatus(null); setBusy(null); }
    }
  };

  const saveClaudeGlobalSettings = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy !== null) return;
    const form = new FormData(event.currentTarget);
    const input: Record<string, string> = {};
    for (const name of ["max_context_tokens", "autocompact_pct", "global_subagent_model", "managed_agent_effort"]) {
      const value = String(form.get(name) || "").trim();
      if (value) input[name] = value;
    }
    setBusy("Claude 全局设置"); setError("");
    try {
      const result = await invoke<Record<string, unknown>>("apply_claude_global_settings", { input });
      appendTechnicalLog(JSON.stringify(result, null, 2)); setClaudeGlobalStatus(result);
      setShowClaudeGlobalSettings(false);
      setNotice(`Claude 全局设置已保存；更新 ${Number(result.managed_agents_changed || 0)} 个受管 Agent。上下文与压缩设置需重新打开 Claude Code 会话确保生效。`);
      if (Array.isArray(result.warnings) && result.warnings.length) setError(result.warnings.map(String).join("；"));
    } catch (reason) { setError(String(reason)); }
    finally { setBusy(null); }
  };

  const clearCodexLane = async (lane: "account" | "api") => {
    if (busy !== null) return;
    const keepId = lane === "account" ? hybridApi : hybridAccount;
    const keep = lane === "account" ? apiProfiles.find((item) => item.id === keepId) : accountProfiles.find((item) => item.id === keepId);
    if (keep) {
      const switched = await switchProfile(keep, false);
      if (switched) { if (lane === "account") setHybridAccount(""); else setHybridApi(""); }
      return;
    }
    const cleared = await runNativeMaintenance("codex", "clear_current_login", { service: "codex", lane }, lane === "account" ? "清除 Codex 账号" : "清除 Codex API");
    if (cleared) { initializedRoute.current = false; if (lane === "account") setHybridAccount(""); else setHybridApi(""); }
  };

  const toggleOrchestration = async (checked: boolean) => {
    if (busy !== null) return;
    setBusy("多代理编排"); setError("");
    try {
      const data = await invoke<Record<string, unknown>>("apply_codex_orchestration_settings", { ultraEnabled: checked, proactiveEnabled: checked });
      const on = Boolean(data.ultra_v2_compatibility_enabled && data.proactive_multi_agent_enabled);
      const effective = Boolean(data.ultra_v2_compatibility_effective && data.proactive_multi_agent_effective);
      setOrchestrationEnabled(on); setOrchestrationStatus(on ? (effective ? "已生效" : "已保存，待客户端生效") : "已关闭");
      appendTechnicalLog(JSON.stringify(data, null, 2));
      setNotice(on && !effective ? "编排设置已保存；客户端尚未确认生效，本次未重启客户端。" : `多代理编排已${on ? "生效" : "关闭"}。`);
    } catch (reason) { setError(String(reason)); setOrchestrationStatus("准备失败，查看日志"); }
    finally { setBusy(null); }
  };

  const handleProviderAction = async (action: ProviderAction) => {
    if (busy !== null && action.key !== "stop") return;
    if (action.key === "data_dir") { try { const path = await invoke<string>("open_data_dir", { service: active }); appendTechnicalLog(`[open] ${path}`); } catch (reason) { setError(String(reason)); } return; }
    if (action.key === "delete") { await deleteSelectedProfile(); return; }
    if (action.key === "new_api") { setEditingApi(null); setShowCreate(true); setShowCapture(false); return; }
    if (action.key === "edit_api") { if (selectedProfile?.kind === "api") { if (active === "codex") setShowCodexModelSettings(true); else { setEditingApi(selectedProfile); setShowCreate(true); } } return; }
    if (action.key === "new_account") {
      if (active === "antigravity") { await createAntigravityAccount(); return; }
      if (active === "codex") { await createCodexAccount(); return; }
      setClaudeLogin("new"); setShowCreate(false); return;
    }
    if (action.key === "account_detail") { if (selectedProfile?.kind === "account") setShowAccountDetail(true); return; }
    if (action.key === "edit_account") {
      if (selectedProfile?.kind !== "account") { setError("请先选择账号 Profile。"); return; }
      setClaudeLogin("reauthorize"); return;
    }
    if (action.key === "global_settings") { setShowClaudeGlobalSettings(true); return; }
    if (action.key === "clear_account") { await runNativeMaintenance("claude", "clear_current_login", { service: "claude", lane: "account" }, "清除 Claude 账号"); return; }
    if (action.key === "clear_api") { await runNativeMaintenance("claude", "clear_current_login", { service: "claude", lane: "api" }, "清除 Claude API"); return; }
    if (action.key === "import_live") {
      const id = selectedProfile?.id || "imported-live";
      await runNativeMaintenance("claude", "import_claude_live_settings", { input: { id, name: id } }, "导入 Claude 客户端设置"); return;
    }
    if (action.key === "clear_login") { await runNativeMaintenance("antigravity", "reset_antigravity_login", {}, "清除 Antigravity 登录"); return; }
    if (action.key === "save_current") { if (active === "claude") setClaudeLogin("capture"); else setShowCapture(true); setShowCreate(false); return; }
    if (action.key === "quota") { await queryQuota(active); return; }
    if (action.key === "stop" && codexLoginAbort.current) { cancelCodexLogin(); return; }
    if (action.key === "stop" && antigravityLoginAbort.current) { cancelAntigravityLogin(); return; }
    if (action.key === "stop") { setNotice("当前任务没有可安全中断的后台阶段；登录任务可使用登录窗口中的取消按钮。"); return; }
    if (action.key === "popup_suppressor") { try { const state = await invoke<{enabled: boolean; detail: string}>("toggle_antigravity_popup_suppressor"); setPopupSuppressorOn(state.enabled); setPopupSuppressorDetail(state.detail); setNotice(state.detail); } catch (reason) { setError(String(reason)); } return; }
  };

  const deleteSelectedProfile = async () => {
    if (!selectedProfile) {
      setError("请先选择一个 Profile。");
      return;
    }
    if (!window.confirm(`删除 ${selectedProfile.name}？系统凭据库中的对应密钥也会删除。`)) return;
    setBusy("__delete__");
    setError("");
    try {
      await invoke<boolean>("delete_profile", { service: selectedProfile.service, id: selectedProfile.id });
      setSelectedProfileId("");
      setNotice(`已删除 ${selectedProfile.name}。`);
      await refreshProfiles(active);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="appFrame">
    <TitleBar light={appearance.resolved === "light"} onToggleTheme={() => appearance.setTheme(appearance.resolved === "light" ? "dark" : "light")} />
    <div className={`shell service-${active}`}>
      <aside className="sidebar">
        <div className="brand">
          <div className="brandMark"><span>CCA</span></div>
          <div>
            <strong>CCA Manager</strong>
            <span>Claude · Codex · Antigravity</span>
          </div>
        </div>
        <nav>
          <button className={active === "dashboard" ? "navItem active" : "navItem"} onClick={() => { setActive("dashboard"); setSelectedProfileId(""); setOperationEvents([]); setError(""); setNotice(""); setShowTechnicalLog(false); setShowMaintenance(false); }}>
            <span className="navGlyph"><Icon name="grid" /></span><span className="navCopy"><b>总览</b><small>服务状态与当前连接</small></span>
          </button>
          {Object.entries(serviceTitles).map(([key, title]) => {
            const service = snapshot?.services.find((item) => item.service === key);
            return (
              <button key={key} className={active === key ? "navItem active" : "navItem"} onClick={() => { setActive(key); setSelectedProfileId(""); setOperationEvents([]); setError(""); setNotice(""); setShowMaintenance(false); }}>
                <span className={`navGlyph ${key}`}><Icon name={key as "claude" | "codex" | "antigravity"} /></span>
                <span className="navCopy"><b>{title}</b><small>{serviceMeta[key]?.subtitle}</small></span>
                <i className={`healthDot ${service?.health ?? "unknown"}`} title={healthText(service?.health)} />
              </button>
            );
          })}
        </nav>
        <button className={showTechnicalLog ? "navUtilityButton active" : "navUtilityButton"} onClick={() => setShowTechnicalLog((value) => !value)}><Icon name="log" />技术日志</button>
        {showTechnicalLog && <div className="sideLogPanel"><div className="sideLogHeader"><b>日志</b><button onClick={() => setTechnicalLog([])}>清空</button></div><pre>{technicalLog.length ? technicalLog.join("\n") : "暂无技术日志。"}</pre></div>}
        <div className={busy ? "taskProgress active" : "taskProgress"}><i /></div>
        <div className="busyLabel">{busy ? `处理中 · ${busy.replace(/^legacy:/, "")}` : "就绪"}</div>
      </aside>

      <main>
        {active === "dashboard" && error && <div className="notice error" role="alert">{friendlyMessage(error)}</div>}
        {active === "dashboard" ? (
          <Dashboard services={snapshot?.services || []} clients={clients} platform={snapshot?.platform || ""} configRoot={snapshot?.config_root || ""}
            onNavigate={setActive} onRefresh={() => refreshSnapshot().catch((reason) => setError(String(reason)))}
            onSettings={() => setShowSettings(true)} onLogs={() => setShowTechnicalLog(true)} />
        ) : <>
        <header className="topbar qtHeader">
          <div className="titleGroup">
            <h1>{serviceTitles[active]}</h1>
            <p>{active === "codex" ? "账号和 API 可单独切换，也可组合成混合路由。" : serviceMeta[active]?.subtitle}</p>
          </div>
          <div className="topActions">
            <button className="ghost" onClick={() => refreshSnapshot().catch((reason) => setError(String(reason)))}><Icon name="refresh" size={16} />刷新</button>
            <button className="ghost" onClick={() => setShowSettings(true)}><Icon name="settings" size={16} />设置</button>
            {activeClient?.launchable && !selected?.runtime.running && <button className="ghost" disabled={clientActionBusy} onClick={() => runClientAction("launch")}>{clientActionBusy ? "启动中…" : "打开客户端"}</button>}
          </div>
        </header>
        <div className="qtStatusStrip">
          <b className={`qtBadge ${selected?.health ?? "unknown"}`}>{healthText(selected?.health)}</b>
          <span title={selected?.detail || ""}>{shortDetail(selected)}</span>
          <small>{runtimeLine(selected)}</small>
          {active === "antigravity" && selected?.runtime.reload_required && <button className="ghost compactStatusButton" onClick={() => runClientAction("restart")}>完整重启恢复</button>}
        </div>

        {error && <div className="notice error">{friendlyMessage(error)}</div>}
        {notice && !error && <div className="notice success">{friendlyMessage(notice)}</div>}
        {snapshot?.errors.map((item) => <div className="notice" key={item}>{item}</div>)}

        {false && (!activeClient?.found || profiles.length === 0 || !selected?.persisted.account_profile && !selected?.persisted.api_profile) && (
          <section className="setupCard">
            <div className="setupHeader">
              <div><span className="sectionLabel">Quick start</span><h3>把 {serviceTitles[active]} 配到可切换状态</h3></div>
              <span className="setupScore">{[activeClient?.found, profiles.length > 0, Boolean(selected?.persisted.account_profile || selected?.persisted.api_profile)].filter(Boolean).length}/3</span>
            </div>
            <div className="setupSteps">
              <div className={activeClient?.found ? "done" : "todo"}><i>{activeClient?.found ? "✓" : "1"}</i><span><b>检测客户端</b><small>{activeClient?.found ? `已发现 ${activeClient?.display_name || serviceTitles[active]}` : "安装客户端后点刷新；也可以先创建 Profile"}</small></span></div>
              <div className={profiles.length > 0 ? "done" : "todo"}><i>{profiles.length > 0 ? "✓" : "2"}</i><span><b>添加账号或 API</b><small>{profiles.length > 0 ? `已有 ${profiles.length} 个 Profile` : active === "antigravity" ? "先登录 Antigravity，再保存当前账号" : "保存当前账号或添加 API"}</small></span></div>
              <div className={selected?.persisted.account_profile || selected?.persisted.api_profile ? "done" : "todo"}><i>{selected?.persisted.account_profile || selected?.persisted.api_profile ? "✓" : "3"}</i><span><b>应用路由</b><small>{selected?.persisted.account_profile || selected?.persisted.api_profile ? "已有持久化路由" : "选择一个 Profile 点击切换"}</small></span></div>
            </div>
          </section>
        )}

        {false && (error || selected?.runtime.reload_required) && (
          <section className="recoveryCard">
            <div>
              <span className="sectionLabel">恢复建议</span>
              <h3>{error ? "操作没有完成" : "当前窗口需要重新加载"}</h3>
              <p>{error || "磁盘配置已经更新，但运行中的客户端尚未确认采用新状态。先刷新状态；仍未确认时，再重新加载对应客户端。"}</p>
            </div>
            <div className="recoveryActions">
              <button className="ghost" onClick={() => { setError(""); refreshSnapshot().catch((reason) => setError(String(reason))); }}>重新检测</button>
              {selected?.runtime.reload_required && activeClient?.launchable && <button className="ghost" disabled={clientActionBusy} onClick={() => runClientAction("restart")}>{clientActionBusy ? "重启中…" : "重启客户端"}</button>}
              <button className="ghost" onClick={() => setShowSettings(true)}>查看详情</button>
            </div>
          </section>
        )}

        {showCapture && (active === "claude" || active === "codex" || active === "antigravity") && (
          <form className="createCard" onSubmit={active === "claude" ? captureClaudeAccount : active === "codex" ? captureCodexAccount : captureAntigravityAccount}>
            <div>
              <span className="sectionLabel">当前账号</span>
              <h3>{active === "claude" ? "保存当前 Claude 账号" : active === "codex" ? "保存当前 Codex 账号" : "保存当前 Antigravity 账号"}</h3>
              <p>{active === "claude" ? "保存当前 Claude Auth 凭据；V1 已验证导入逻辑完成后自动同步到 V2。" : active === "codex"
                ? "从当前 Codex auth.json 提取稳定身份元数据；完整认证材料保存到 Keychain / Windows Credential Manager。"
                : "从 Antigravity state.vscdb 读取账号身份与必要认证状态；敏感 OAuth bundle 保存到系统凭据库。"}</p>
            </div>
            <div className="formGrid">
              <label>标识<input name="id" placeholder={active === "codex" ? "personal-chatgpt" : "personal-antigravity"} required pattern="[A-Za-z0-9._-]+" /></label>
              <label>名称<input name="name" placeholder={active === "codex" ? "Personal ChatGPT" : "Personal Antigravity"} required /></label>
            </div>
            <div className="formActions">
              <button type="button" className="ghost" onClick={() => setShowCapture(false)}>取消</button>
              <button className="primary" disabled={busy === "__capture__"}>{busy === "__capture__" ? "保存中…" : "保存当前账号"}</button>
            </div>
          </form>
        )}

        {showCreate && active !== "antigravity" && <ApiProfileDialog service={active} profile={editingApi} onClose={() => setShowCreate(false)} onSaved={async () => { await refreshProfiles(active); setNotice("API 配置已保存，当前路由未自动切换。"); }} />}
        {claudeLogin && active === "claude" && <ClaudeLoginDialog profile={claudeLogin === "reauthorize" ? selectedProfile : null} capture={claudeLogin === "capture"} onClose={() => setClaudeLogin(null)} onSaved={async () => { await Promise.all([refreshProfiles("claude"), refreshSnapshot()]); setNotice("Claude OAuth 账号已保存，可在列表中双击切换。"); }} />}

        {active === "codex" && (
          <section className="codexRouteCard">
            <div className="codexRouteTitleRow">
              <h3>当前 Codex 路由</h3>
              <b>{selected?.persisted.account_profile && selected.persisted.api_profile ? "当前 · 混合路由" : selected?.persisted.account_profile ? "当前 · 纯账号" : selected?.persisted.api_profile ? "当前 · 纯 API" : "当前 · 未设置"}{routeDirty && <span className="unsavedTag">待应用</span>}</b>
            </div>
            <p className="codexRouteHelp">账号管登录，API 管模型通道。选好后点“应用这个组合”。</p>
            <div className="codexRouteForm">
              <label><span>登录账号</span><select value={hybridAccount} onChange={(event) => setHybridAccount(event.target.value)} disabled={busy !== null}><option value="">不使用账号</option>{accountProfiles.map((profile) => <option key={profile.id} value={profile.id}>{profile.name}{profile.account?.email ? `  ${profile.account.email}` : ""}</option>)}</select></label>
              <label><span>API 配置</span><select value={hybridApi} onChange={(event) => setHybridApi(event.target.value)} disabled={busy !== null}><option value="">不使用 API</option>{apiProfiles.map((profile) => <option key={profile.id} value={profile.id}>{profile.name}  {profile.connection.base_url || ""}</option>)}</select></label>
            </div>
            <div className="codexRoutePreview">{hybridAccount && hybridApi ? `将应用混合模式：账号 ${hybridAccount} + API ${hybridApi}` : hybridAccount ? `将应用纯账号模式：${hybridAccount}` : hybridApi ? `将应用纯 API 模式：${hybridApi}` : "请至少选择一个账号或 API"}</div>
            <div className="codexRouteActions"><button className="primary" type="button" onClick={applyCodexRoute} disabled={(!hybridAccount && !hybridApi) || busy !== null}>{busy === "__hybrid__" ? "应用中…" : "应用这个组合"}</button><button className="ghost" type="button" disabled={!hybridAccount || busy !== null} onClick={() => clearCodexLane("account")}>清除账号</button><button className="ghost" type="button" disabled={!hybridApi || busy !== null} onClick={() => clearCodexLane("api")}>清除 API</button><span className="routeActionSpacer" /><button className="ghost" type="button" disabled={!hybridApi || busy !== null} onClick={() => { setSelectedProfileId(hybridApi); setShowCodexModelSettings(true); }}>模型与思考强度</button><button className="ghost" type="button" disabled={!hybridApi || syncingModels || busy !== null} onClick={() => syncCodexModels(hybridApi)}><Icon name="refresh" size={15} />{syncingModels ? "同步中…" : "同步上游模型"}</button></div>
            <div className="codexOrchestrationRow"><label><input type="checkbox" checked={orchestrationEnabled} disabled={busy !== null} onChange={(event) => toggleOrchestration(event.target.checked)} /><span>多代理编排</span></label><span>{orchestrationStatus}</span><i className="routeSyncSpacer" /><b className={selected?.runtime.verified ? "syncOk" : selected?.runtime.reload_required ? "syncWarn" : "syncIdle"}>{selected?.runtime.verified ? "● 已与客户端同步" : selected?.runtime.reload_required ? "⚠ 配置待核对" : selected?.runtime.running ? "● 运行态待确认" : "● 客户端未运行"}</b></div>
          </section>
        )}

        {false && active !== "codex" && <section className="routeConsole">
          <div className="routeConsoleHead">
            <div>
              <span className="sectionLabel">ACTIVE ROUTE</span>
              <h2>{selected ? currentLabel(selected) : "正在读取…"}</h2>
              <div className="routeChips">
                {routeParts(selected).length ? routeParts(selected).map((part) => <span key={part}>{part}</span>) : <span>尚未配置</span>}
              </div>
            </div>
            <div className={`runtimeBadge ${selected?.health ?? "unknown"}`}>
              <i />
              <div>
                <b>{runtimeStatusLabel(selected)}</b>
                <small>{selected?.runtime.running ? "CLIENT RUNNING" : "CLIENT OFFLINE"}</small>
              </div>
            </div>
          </div>
          <div className="routeDetail">{selected?.detail ?? "从跨平台内核读取客户端状态。"}</div>
          <div className="routeStateTable">
            <div><span>Desired</span><b>{selected?.desired.account_profile || selected?.desired.api_profile || "—"}</b><small>目标状态</small></div>
            <div><span>Persisted</span><b>{selected?.persisted.account_profile || selected?.persisted.api_profile || "—"}</b><small>磁盘状态</small></div>
            <div><span>Runtime</span><b>{selected?.runtime.provider_id || (selected?.runtime.verified ? "verified" : "unknown")}</b><small>{selected?.runtime.running ? (selected?.runtime.reload_required ? "运行中 · 待重载" : "运行中") : "未运行"}</small></div>
          </div>
        </section>}

        {false && operationEvents.length > 0 && (
          <section className="operationCard">
            <div className="operationHeader">
              <div><span className="sectionLabel">最近操作</span><strong>{operationEvents.at(-1)?.message}</strong></div>
              <button className="iconButton compact" title="关闭" onClick={() => setOperationEvents([])}>×</button>
            </div>
            <div className="operationSteps">
              {operationEvents.map((event, index) => (
                <div className={`operationStep ${index === operationEvents.length - 1 ? "current" : "done"}`} key={`${event.operation_id}:${event.phase}:${index}`}>
                  <i>{index < operationEvents.length - 1 ? "✓" : index + 1}</i>
                  <span><b>{event.phase.replaceAll("_", " ")}</b><small>{event.message}</small></span>
                </div>
              ))}
            </div>
          </section>
        )}

        {active === "codex" && showSessionMaintenance && codexSessions && (
          <section className="contentCard sessionCard">
            <div className="cardHeader">
              <div>
                <span className="sectionLabel">Session continuity</span>
                <h3>Codex 会话存储</h3>
              </div>
              <button className="ghost" onClick={() => refreshCodexSessions().catch((reason) => setError(String(reason)))}>刷新</button>
            </div>
            <div className="stateGrid compactGrid">
              <article><span>Threads</span><strong>{codexSessions.thread_rows ?? "—"}</strong><p>只读扫描 state*.sqlite</p></article>
              <article><span>Databases</span><strong>{codexSessions.state_db_count}</strong><p>{codexSessions.session_index_exists ? "session_index 存在" : "未发现 session_index"}</p></article>
              <article><span>Identity</span><strong>{codexSessions.thread_identity_sha256?.slice(0, 12) || "—"}</strong><p>{codexSessions.error || (codexSessions.sessions_dir_exists ? "sessions 目录存在" : "未发现 sessions 目录")}</p></article>
            </div>
            {!showSessionMaintenance ? (
              <div className="maintenanceGate">
                <p>默认只读取会话索引。需要诊断具体 rollout 时再加载维护视图，CCA 不会自动改写历史会话。</p>
                <button className="ghost" disabled={busy !== null} onClick={() => openSessionMaintenance()}>
                  {busy === "__session_load__" ? "加载中…" : "打开会话维护"}
                </button>
              </div>
            ) : (
              <div className="maintenancePanel">
                <div className="maintenanceToolbar">
                  <label>
                    会话
                    <select value={selectedThreadId} disabled={busy !== null} onChange={(event) => chooseSessionThread(event.target.value)}>
                      {codexThreads.map((thread) => (
                        <option key={`${thread.id}:${thread.rollout_path}`} value={thread.id}>
                          {thread.title || thread.id} · {thread.id.slice(0, 8)}
                        </option>
                      ))}
                    </select>
                  </label>
                  <button className="ghost" onClick={() => setShowSessionMaintenance(false)}>收起</button>
                </div>
                {rolloutMetadata && newlinePlan && (
                  <div className="maintenanceDetail">
                    <div><span>Provider</span><strong>{rolloutMetadata.model_provider || "openai"}</strong></div>
                    <div><span>Rollout</span><strong>{Math.max(1, Math.round(rolloutMetadata.size / 1024))} KB</strong></div>
                    <div><span>JSONL</span><strong>{newlinePlan.status}</strong></div>
                    <div><span>SHA256</span><strong>{rolloutMetadata.sha256.slice(0, 12)}</strong></div>
                  </div>
                )}
                {newlinePlan?.status === "repairable" && (
                  <div className="repairCallout">
                    <div>
                      <b>检测到可无损修复的 JSONL 断行</b>
                      <p>{newlinePlan.invalid_physical_lines} 个异常物理行，可恢复为 {newlinePlan.recovered_records} 条 JSONL 记录。写入前会生成并校验备份。</p>
                    </div>
                    <button className="primary" disabled={busy !== null} onClick={repairSelectedNewlines}>
                      {busy === "__session_repair__" ? "修复中…" : "修复断行"}
                    </button>
                  </div>
                )}
                {newlinePlan?.status === "unsafe" && (
                  <div className="notice error">CCA 拒绝自动修复：{newlinePlan.errors.join("；") || "无法证明修改是无损的"}</div>
                )}
                {newlinePlan?.status === "clean" && <div className="notice success">该 rollout JSONL 结构正常，无需修复。</div>}
              </div>
            )}
          </section>
        )}

        <div className="qtMiddle">
          <aside className="qtActions">
            <span className="qtGroupLabel">账号</span>
            {providerActions[active]?.filter((action) => action.group === "常用").map((action) => (
              <button key={action.key} className={action.accent ? "primary" : action.key === "delete" ? "ghost dangerButton" : "ghost"} disabled={busy !== null || (action.key === "delete" && !selectedProfile) || ((action.key === "edit_account" || action.key === "account_detail") && selectedProfile?.kind !== "account") || (action.key === "edit_api" && selectedProfile?.kind !== "api") || (action.key === "quota" && (!quotaProfileId || quotaPending !== null))} onClick={() => handleProviderAction(action)}><Icon name={action.key === "new_account" || action.key === "new_api" ? "plus" : action.key === "delete" ? "trash" : action.key === "quota" ? "quota" : action.key === "global_settings" ? "settings" : "edit"} size={16} />{action.label}</button>
            ))}
            <div className={`qtMaintenance ${showMaintenance ? "open" : ""}`}>
              <button type="button" className="qtMaintenanceToggle" onClick={() => setShowMaintenance((value) => !value)}>维护</button>
              {showMaintenance && <>
              {providerActions[active]?.filter((action) => action.group === "维护").map((action) => (
                <button key={action.key} className="ghost" title={action.key === "popup_suppressor" ? popupSuppressorDetail : undefined} disabled={action.key === "stop" ? !(codexLoginAbort.current || antigravityLoginAbort.current) : busy !== null} onClick={() => handleProviderAction(action)}>{action.key === "popup_suppressor" && popupSuppressorOn ? "关闭屏蔽" : action.label}</button>
              ))}
              {active === "codex" && <button className="ghost" disabled={selectedProfile?.kind !== "api" || syncingModels} onClick={() => syncCodexModels()}>{syncingModels ? "同步中…" : "同步上游模型"}</button>}
              {active === "codex" && <button className="ghost" onClick={() => openSessionMaintenance()}>会话维护</button>}
              </>}
            </div>
          </aside>
          <div className="qtRight">
          <section className="contentCard qtProfileCard">
          <div className="cardHeader profileHeader">
            <div>
              <span className="sectionLabel">配置列表</span>
              <h3>{active === "codex" ? "账号 / 地址" : "账号与连接"}</h3>
              <p>{profiles.length} 个配置 · {accountProfiles.length} 个账号 · {apiProfiles.length} 个 API</p>
            </div>
            <div className="profileTools">
              <div className="segmented">
                <button className={profileFilter === "all" ? "active" : ""} onClick={() => setProfileFilter("all")}>全部</button>
                <button className={profileFilter === "account" ? "active" : ""} onClick={() => setProfileFilter("account")}>账号</button>
                <button className={profileFilter === "api" ? "active" : ""} onClick={() => setProfileFilter("api")}>API</button>
              </div>
              <input value={search} onChange={(event) => setSearch(event.target.value)} placeholder="搜索名称、标识或地址" />
            </div>
          </div>
          {filteredProfiles.length ? (
            <div className="profileTable">
              <div className="profileTableHead"><span>类型</span><span>名称 / 地址</span><span>状态 / 标识</span><span>操作</span></div>
              <div className="profileList">
              {filteredProfiles.map((profile) => {
                const isPersisted = selected?.persisted.account_profile === profile.id || selected?.persisted.api_profile === profile.id;
                const isSelected = selectedProfileId === profile.id;
                return (
                  <div className={`profileRow ${isSelected ? "selected" : ""}`} key={profile.id} onDoubleClick={() => busy === null && switchProfile(profile)} onClick={() => setSelectedProfileId(profile.id)}>
                    <span className={`kindBadge ${profile.kind}`}>{profile.kind === "api" ? "API" : "账号"}</span>
                    <span className="profileIdentity"><b>{profile.name}</b><small>{profileDetail(profile)}</small></span>
                    <span className="profileMeta">{isPersisted && <em>当前</em>}<small>{profile.id}</small></span>
                    <button className={isPersisted ? "routeButton current" : "routeButton"} disabled={busy !== null || isPersisted} onClick={(event) => { event.stopPropagation(); switchProfile(profile); }}>
                      {busy === profile.id ? "切换中…" : isPersisted ? "使用中" : "切换"}
                    </button>
                  </div>
                );
              })}
              </div>
            </div>
          ) : (
            <div className="emptyState">
              <div className="emptyIcon">↗</div>
              <strong>{profiles.length ? "没有匹配的配置" : "还没有保存的账号或连接"}</strong>
              <p>{profiles.length ? "尝试清空搜索，或切换到“全部”。" : active === "antigravity" ? "点击“新建账号”开始登录，或在维护中保存当前登录。" : "点击左侧“新建账号”或“新建 API”添加配置。"}</p>
            </div>
          )}
          </section>
          {(active === "codex" || active === "antigravity") && (
            <section className="contentCard quotaCard">
              <div className="cardHeader quotaHeader"><div><h3>{quota && !quotaError ? quota.headline : "模型额度"}</h3><p>{quotaProfileId ? `查询账号 · ${quotaAccountName}` : active === "codex" ? "选择账号以查询订阅额度；API 本身没有订阅额度" : "请先选择一个 Antigravity 账号"}{quotaCheckedAt[quotaKey] ? ` · 上次查询 ${quotaCheckedAt[quotaKey]}` : ""}</p></div><button className="ghost" disabled={quotaPending !== null || !quotaProfileId} onClick={() => queryQuota(active)}><Icon name="refresh" size={15} />{quotaBusy ? "查询中…" : "查询额度"}</button></div>
              {quotaError ? <div className="notice error quotaError" role="alert">{quotaError}</div> : quotaBusy ? <div className="quotaPlaceholder" role="status">正在查询 {quotaAccountName} 的真实额度…</div> : quota?.tiers.length ? <div className="quotaRows">{quota.tiers.map((tier, index) => <div className="quotaRow" key={`${tier.name}:${index}`}><div className="quotaMeta"><b>{tier.name}</b><span>{tier.resets_at ? `重置 ${formatQuotaReset(tier.resets_at)}` : tier.used_label}</span></div><div className="quotaTrack" role="progressbar" aria-label={`${tier.name}剩余额度`} aria-valuenow={Math.round(tier.remaining)} aria-valuemin={0} aria-valuemax={100}><i className={tier.remaining < 20 ? "error" : tier.remaining < 50 ? "warning" : "ok"} style={{width:`${tier.remaining}%`}} /></div><strong>{tier.remaining.toFixed(0)}%</strong></div>)}</div> : <div className="quotaPlaceholder">{quota ? quota.detail || "接口未返回可显示的额度，不代表额度为零。" : "尚未查询。不会用示例进度代替真实额度。"}</div>}
            </section>
          )}
          </div>
        </div>
        </>}
      </main>

      {showAccountDetail && selectedProfile?.kind === "account" && (
        <div className="modalBackdrop" onMouseDown={() => setShowAccountDetail(false)}>
          <section className="modalCard accountDetailDialog" role="dialog" aria-modal="true" aria-label="账号详情" onMouseDown={(event) => event.stopPropagation()}>
            <div className="modalHeader"><div><span className="sectionLabel">{serviceTitles[active]}</span><h2>账号详情</h2></div><button className="iconButton compact" aria-label="关闭账号详情" onClick={() => setShowAccountDetail(false)}>×</button></div>
            <dl className="accountDetails"><div><dt>名称</dt><dd>{selectedProfile.name}</dd></div><div><dt>标识</dt><dd>{selectedProfile.id}</dd></div><div><dt>邮箱</dt><dd>{selectedProfile.account?.email || "未提供"}</dd></div><div><dt>组织 / 工作区</dt><dd>{selectedProfile.account?.workspace_id || "未提供"}</dd></div><div><dt>认证材料</dt><dd>{selectedProfile.secret_ref ? "已关联系统凭据库" : "未关联凭据"}</dd></div></dl>
            <p className="modalLead">这是列表中选中账号的信息，不会重新捕获或覆盖当前客户端登录。</p>
            <div className="modalActions"><button className="primary" onClick={() => setShowAccountDetail(false)}>完成</button></div>
          </section>
        </div>
      )}

      {showCodexModelSettings && active === "codex" && (
        <div className="modalBackdrop" onMouseDown={() => setShowCodexModelSettings(false)}>
          <section className="modalCard codexModelDialog" onMouseDown={(event) => event.stopPropagation()}>
            <div className="modalHeader">
              <div>
                <span className="sectionLabel">Codex API</span>
                <h2>模型与推理设置</h2>
                <p>{selectedProfile?.kind === "api" ? selectedProfile.name : "请先在配置列表选择一个 API"}</p>
              </div>
              <button className="iconButton compact" onClick={() => setShowCodexModelSettings(false)}>×</button>
            </div>
            {selectedProfile?.kind === "api" ? (
              <form className="codexSettingsForm" onSubmit={saveCodexModelSettings}>
                {(modelSettingsError || error) && <div className="notice error" role="alert">{modelSettingsError || error}</div>}
                {!error && modelSyncMessage?.profile === selectedProfile.id && <div className="notice success" role="status">{modelSyncMessage.text}</div>}
                <input type="hidden" name="profile_id" value={selectedProfile.id} />
                <div className="codexSettingsGrid">
                  <label><span>配置名称</span><input name="profile_name" defaultValue={selectedProfile.name} required /></label>
                  <label><span>API 地址</span><input name="base_url" defaultValue={selectedProfile.connection.base_url || ""} type="url" required /></label>
                  <label className="wide"><span>API Key / Token</span><input name="secret" type="password" autoComplete="new-password" placeholder="留空保留已保存的密钥" /></label>
                  <label><span>模型</span><input name="model" list="codex-model-options" value={editingModel} onChange={(event) => { reasoningDraftDirty.current = false; setEditingModel(event.target.value); }} placeholder="留空继承当前设置" /></label>
                  <label><span>思考强度</span><select name="reasoning_effort" defaultValue={selectedProfile.connection.model_reasoning_effort || ""}><option value="">继承</option><option value="minimal">Minimal</option><option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option><option value="xhigh">XHigh</option><option value="max">Max</option><option value="ultra">Ultra</option></select></label>
                  <label><span>Service Tier</span><select name="service_tier" defaultValue={selectedProfile.connection.service_tier || ""}><option value="">继承</option><option value="priority">Fast / Priority</option><option value="default">Default</option><option value="flex">Flex</option></select></label>
                  <label><span>输出详细度</span><select name="model_verbosity" defaultValue={selectedProfile.connection.model_verbosity || ""}><option value="">继承</option><option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option></select></label>
                  <label><span>Plan 模式思考强度</span><select name="plan_reasoning_effort" defaultValue={selectedProfile.connection.plan_mode_reasoning_effort || ""}><option value="">继承</option><option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option><option value="xhigh">XHigh</option></select></label>
                  <label><span>Reasoning Summary</span><select name="reasoning_summary" defaultValue={selectedProfile.connection.model_reasoning_summary || ""}><option value="">继承</option><option value="auto">Auto</option><option value="concise">Concise</option><option value="detailed">Detailed</option><option value="none">None</option></select></label>
                  <label><span>自动压缩阈值</span><input name="auto_compact_token_limit" type="number" min="1" step="1" placeholder="留空继承" defaultValue={selectedProfile.connection.model_auto_compact_token_limit || ""} /></label>
                  <fieldset className="reasoningLevels wide" disabled={modelSettingsLoading || Boolean(modelSettingsError) || !editingModel.trim()}><legend>该模型可选推理强度（自定义）</legend>{["minimal","low","medium","high","xhigh","max","ultra"].map((level) => <label key={level}><input type="checkbox" name="supported_reasoning_levels" value={level} checked={reasoningLevels.includes(level)} onChange={(event) => { reasoningDraftDirty.current = true; setReasoningLevels((levels) => event.target.checked ? [...levels, level] : levels.filter((item) => item !== level)); }} /><span>{level}</span></label>)}<p>{modelSettingsLoading ? "正在读取已保存的模型设置…" : "按模型保存；再次打开或同步上游模型时保留自定义值。可选值不代表上游一定支持。"}</p></fieldset>
                </div>
                <datalist id="codex-model-options">{selectedCodexModels.map((model) => <option key={model} value={model} />)}</datalist>
                <div className="catalogPanel">
                  <div><b>模型目录</b><small>{selectedProfile.connection.model_catalog_json || "尚未同步模型目录"}</small></div>
                  <button type="button" className="ghost" disabled={syncingModels} onClick={() => syncCodexModels(selectedProfile.id)}>{syncingModels ? "同步中…" : "同步上游模型"}</button>
                </div>
                <p className="modalLead compactLead">这些设置属于当前 API Profile。保存后再次应用纯 API / Hybrid 路由时，V2 Rust Core 会写入 Codex config.toml；不会修改其他 API Profile。</p>
                <div className="modalActions">
                  <button type="button" className="ghost" onClick={() => setShowCodexModelSettings(false)}>取消</button>
                  <button className="primary" disabled={busy !== null || modelSettingsLoading || Boolean(modelSettingsError)}>{busy === "__codex_settings__" ? "保存中…" : "保存设置"}</button>
                </div>
              </form>
            ) : (
              <div className="emptyState"><strong>先选择一个 Codex API</strong><p>模型与推理设置只属于 API Profile；账号 Profile 不暴露 API 模型目录。</p></div>
            )}
          </section>
        </div>
      )}

      {codexLoginStatus && <CodexLoginDialog status={codexLoginStatus} onCancel={cancelCodexLogin} />}
      {antigravityLoginStatus && <AntigravityLoginDialog status={antigravityLoginStatus} onCancel={cancelAntigravityLogin} />}

      {showClaudeGlobalSettings && (
        <div className="modalBackdrop" onMouseDown={() => busy === null && setShowClaudeGlobalSettings(false)}>
          <section className="modalCard codexModelDialog" onMouseDown={(event) => event.stopPropagation()}>
            <div className="modalHeader"><div><span className="sectionLabel">Claude</span><h2>全局设置</h2><p>留空表示不修改；输入 clear 清除。现有账号、API 与会话保持不变。</p></div><button className="iconButton compact" onClick={() => busy === null && setShowClaudeGlobalSettings(false)}>×</button></div>
            <form className="codexSettingsForm" onSubmit={saveClaudeGlobalSettings}>
              {claudeGlobalStatus && <p className="modalLead">当前：上下文 {String(claudeGlobalStatus.max_context_tokens || "默认")}；压缩 {String(claudeGlobalStatus.autocompact_pct || "默认")}%{claudeGlobalStatus.fixed_autocompact_window ? `（固定窗口 ${String(claudeGlobalStatus.fixed_autocompact_window)} 优先）` : ""}；子代理模型 {String(claudeGlobalStatus.subagent_model || "继承")}；受管思考强度 {String(claudeGlobalStatus.managed_agent_effort || "继承")}。</p>}
              <div className="codexSettingsGrid">
                <label><span>最大上下文 Tokens</span><input disabled={busy !== null} name="max_context_tokens" placeholder="例如 200000" /></label>
                <label><span>自动压缩百分比</span><input disabled={busy !== null} name="autocompact_pct" placeholder="1 - 100" /></label>
                <label><span>全局 Subagent 模型</span><input disabled={busy !== null} name="global_subagent_model" placeholder="inherit / 模型 ID" /></label>
                <label><span>受管 Agent 思考强度</span><select disabled={busy !== null} name="managed_agent_effort" defaultValue=""><option value="">不修改</option><option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option><option value="xhigh">XHigh</option><option value="max">Max</option><option value="clear">清除</option></select></label>
              </div>
              <div className="modalActions"><button type="button" className="ghost" onClick={() => busy === null && setShowClaudeGlobalSettings(false)}>取消</button><button className="primary" disabled={busy !== null}>{busy === "Claude 全局设置" ? "正在保存…" : "保存"}</button></div>
            </form>
          </section>
        </div>
      )}

      {showOnboarding && (
        <div className="modalBackdrop">
          <section className="modalCard onboardingCard">
            <div className="modalHeader">
              <div><span className="sectionLabel">Welcome to CCA V2</span><h2>先确认你的客户端环境</h2></div>
            </div>
            <p className="modalLead">CCA 会先识别已安装的客户端，再让你保存账号或 API。密钥进入系统凭据库，运行态与磁盘状态分开验证。</p>
            <div className="clientDiscoveryGrid">
              {clients.map((client) => (
                <article key={client.service} className={client.found ? "clientFound" : "clientMissing"}>
                  <div className="clientGlyph">{serviceMeta[client.service]?.glyph}</div>
                  <div><b>{client.display_name}</b><span>{client.found ? (client.launchable ? "已检测到桌面客户端" : "已检测到 CLI / 运行实例") : client.data_root ? "未检测到可执行程序，但已发现数据目录" : "未检测到"}</span><small>{client.executable || client.data_root || "仍可先配置 Profile，之后再安装客户端"}</small></div>
                </article>
              ))}
            </div>
            <div className="onboardingPoints">
              <span>① 保存当前账号或添加 API</span><span>② 双击或点击“切换”</span><span>③ 以“运行态已确认”为最终成功标准</span>
            </div>
            <div className="modalActions">
              <button className="ghost" onClick={() => setShowSettings(true)}>查看诊断</button>
              <button className="primary" onClick={() => { try { localStorage.setItem("cca-v2:onboarding-complete", "1"); } catch {} setShowOnboarding(false); }}>开始使用</button>
            </div>
          </section>
        </div>
      )}

      {showSettings && (
        <div className="modalBackdrop" onMouseDown={() => setShowSettings(false)}>
          <section className="modalCard settingsCard" onMouseDown={(event) => event.stopPropagation()}>
            <div className="modalHeader">
              <div><span className="sectionLabel">CCA</span><h2>设置</h2></div>
              <button className="iconButton compact" onClick={() => setShowSettings(false)}>×</button>
            </div>
            <div className="settingsSection">
              <span>配置目录</span><strong>{snapshot?.config_root || "—"}</strong>
            </div>
            <div className="settingsSection">
              <span>客户端发现</span>
              <div className="diagnosticList">
                {clients.map((client) => <div key={client.service}><i className={client.found ? "ok" : client.data_root ? "warn" : "off"} /><b>{client.display_name}</b><small>{client.executable ? `程序：${client.executable}` : client.data_root ? `数据目录：${client.data_root}（未发现可执行程序）` : "未发现可执行程序或数据目录"}</small></div>)}
              </div>
            </div>
            <div className="settingsSection">
              <span>服务状态</span>
              <div className="diagnosticList">
                {snapshot?.services.map((service) => <div key={service.service}><i className={service.health === "healthy" ? "ok" : service.health === "error" ? "bad" : "warn"} /><b>{serviceTitles[service.service]}</b><small>{service.detail}</small></div>)}
              </div>
            </div>
            <AppearanceSettings theme={appearance.theme} onChange={appearance.setTheme} />
            <NetworkSettings />
            <div className="settingsSection updateSection">
              <span>版本与更新</span>
              <div className="updateSummary">
                <div><b>CCA {releaseInfo?.version || "—"}</b><small>{releaseInfo?.channel || "alpha"} channel</small></div>
                <button className="ghost" disabled={checkingUpdate} onClick={checkForUpdate}>{checkingUpdate ? "检查中…" : "检查更新"}</button>
              </div>
              <p>{updateResult?.detail || (releaseInfo?.update_endpoint ? "已配置更新源，可手动检查最新版本。" : "当前未绑定正式更新源；GitHub Release 地址确定后无需改代码即可启用。")}</p>
              {updateResult?.update_available && (
                <div className="updateAvailable">
                  <span>发现新版本 {updateResult.latest_version}。{releaseInfo?.updater_ready ? "更新包将由 Tauri 签名校验后安装。" : "当前构建未内置 updater 公钥，只提供版本提示。"}</span>
                  {releaseInfo?.updater_ready && <button className="primary" disabled={installingUpdate} onClick={installVerifiedUpdate}>{installingUpdate ? "安装中…" : "验签并安装"}</button>}
                </div>
              )}
            </div>
            <div className="modalActions"><button className="ghost" onClick={() => setShowOnboarding(true)}>重新运行首次引导</button><button className="primary" onClick={() => setShowSettings(false)}>完成</button></div>
          </section>
        </div>
      )}
    </div>
    </div>
  );
}
