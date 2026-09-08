export type SavedCodexAccount = { id: string; name: string };
export type CodexLoginStatus = {
  session_id: string;
  state: string;
  authorize_url?: string | null;
  message: string;
  profile?: SavedCodexAccount | null;
};
export type ConversationRecovery = {
  provider_rows_changed: number;
  rollout_files_changed: number;
  missing_rollout_files: number;
  user_event_rows_changed: number;
  project_assignments_added: number;
  project_roots_added: number;
  backup_path?: string | null;
  warnings: string[];
};
export type NativeInvoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
export class CodexLoginFlowError extends Error {
  constructor(message: string, readonly savedProfile: SavedCodexAccount | null) { super(message); }
}
export type LoginOutcome = {
  profile: SavedCodexAccount | null;
  activated: boolean;
  cancelled: boolean;
  conversations?: ConversationRecovery;
};
export async function runCodexLogin(options: {
  invoke: NativeInvoke;
  apiId: string | null;
  signal: AbortSignal;
  onStatus: (status: CodexLoginStatus) => void;
  pause?: () => Promise<void>;
}): Promise<LoginOutcome> {
  const { invoke, signal, onStatus } = options;
  const pause = options.pause ?? (() => new Promise<void>(resolve => setTimeout(resolve, 500)));
  let sessionId: string | null = null;
  let terminal = false;
  let saved: SavedCodexAccount | null = null;
  let cancelling: Promise<unknown> | null = null;
  const cancel = () => {
    if (sessionId && !terminal && !cancelling) {
      cancelling = invoke<CodexLoginStatus>("cancel_codex_login", { sessionId }).catch(() => undefined);
    }
  };
  signal.addEventListener("abort", cancel);
  try {
    if (signal.aborted) return { profile: null, activated: false, cancelled: true };
    let status = await invoke<CodexLoginStatus>("begin_codex_login", { input: {} });
    sessionId = status.session_id;
    if (!sessionId) throw new Error("没有收到有效的 Codex 登录会话。");
    const deadline = Date.now() + 11 * 60 * 1000;
    for (;;) {
      if (signal.aborted) cancel();
      onStatus(status);
      if (status.state === "completed") {
        terminal = true;
        if (!status.profile?.id || !status.profile.name) throw new Error("授权已结束，但未收到保存的账号；没有切换客户端。");
        saved = status.profile;
        break;
      }
      if (status.state === "cancelled") { terminal = true; return { profile: null, activated: false, cancelled: true }; }
      if (status.state === "error") { terminal = true; throw new Error(status.message); }
      if (!["waiting", "exchanging", "saving", "cancelling"].includes(status.state)) throw new Error("登录返回未知状态，没有切换客户端。");
      if (Date.now() > deadline) throw new Error("无法确认登录是否结束，已请求取消；没有切换客户端。");
      await pause();
      status = await invoke<CodexLoginStatus>("poll_codex_login", { sessionId });
    }
    // Cancellation after credential commit must never trigger an unwanted client switch.
    if (signal.aborted) return { profile: saved, activated: false, cancelled: true };
    onStatus({ session_id: sessionId, state: "activating", message: "账号已保存，正在切换客户端并恢复会话可见性。此阶段请勿强制结束程序。", profile: saved });
    const result = await invoke<{ conversations: ConversationRecovery }>("activate_new_codex_account", { accountId: saved.id, apiId: options.apiId });
    return { profile: saved, activated: true, cancelled: false, conversations: result.conversations };
  } catch (reason) {
    throw new CodexLoginFlowError(String(reason instanceof Error ? reason.message : reason), saved);
  } finally {
    signal.removeEventListener("abort", cancel);
    cancel();
    if (cancelling) await cancelling;
  }
}
