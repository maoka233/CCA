export type AntigravityLoginProfile = { id: string; name: string; service: string; kind: string };
export type AntigravityLoginStatus = {
  session_id: string; state: string; authorize_url?: string | null; message: string;
  profile?: AntigravityLoginProfile | null;
};
export type LoginInvoker = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
export async function runAntigravityLogin(options: {
  invoke: LoginInvoker; signal: AbortSignal; onStatus: (status: AntigravityLoginStatus) => void;
  delay?: (ms: number) => Promise<void>; maxPolls?: number;
}): Promise<AntigravityLoginProfile | null> {
  if (options.signal.aborted) return null;
  const delay = options.delay ?? (ms => new Promise(resolve => setTimeout(resolve, ms)));
  let status: AntigravityLoginStatus | null = null;
  let terminal = false;
  let cancelling = false;
  try {
    status = await options.invoke<AntigravityLoginStatus>("begin_antigravity_login", { input: {} });
    for (let count = 0; count < (options.maxPolls ?? 2000); count++) {
      if (options.signal.aborted && !cancelling && !["completed", "cancelled", "error"].includes(status.state)) {
        cancelling = true;
        status = await options.invoke<AntigravityLoginStatus>("cancel_antigravity_login", { sessionId: status.session_id });
      }
      options.onStatus(status);
      if (status.state === "completed") {
        terminal = true;
        if (!status.profile?.id || status.profile.service !== "antigravity" || status.profile.kind !== "account") {
          throw new Error("后台报告授权完成，但缺少有效账号记录；请刷新列表确认。");
        }
        // Adding an Antigravity account never activates it, including cancellation racing with commit.
        return status.profile;
      }
      if (status.state === "cancelled") { terminal = true; return null; }
      if (status.state === "error") { terminal = true; throw new Error(status.message || "Antigravity 授权失败。"); }
      await delay(400);
      status = await options.invoke<AntigravityLoginStatus>("poll_antigravity_login", { sessionId: status.session_id });
    }
    throw new Error("无法确认授权最终状态，已请求停止后台任务；请刷新后检查。");
  } finally {
    if (status && !terminal) {
      try { await options.invoke("cancel_antigravity_login", { sessionId: status.session_id }); }
      catch { /* The original error remains visible; no cancellation success is claimed. */ }
    }
  }
}
