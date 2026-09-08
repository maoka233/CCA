import type { CodexLoginStatus } from "./codex-login-flow";

export function CodexLoginDialog({ status, onCancel }: { status: CodexLoginStatus; onCancel: () => void }) {
  const cancellable = ["starting", "waiting", "exchanging"].includes(status.state);
  return <div className="modalBackdrop">
    <section className="modalCard claudeLoginDialog" role="dialog" aria-modal="true" aria-label="Codex 浏览器账号登录">
      <div className="modalHeader"><div><span className="sectionLabel">CODEX · 官方账号</span><h2>浏览器授权</h2><p>使用独立授权流程，不接收或保存你的登录密码。</p></div>
        <button className="iconButton" aria-label="取消 Codex 登录" disabled={!cancellable} onClick={onCancel}>×</button>
      </div>
      <div className="notice loginStatus" role="status">{status.message}</div>
      {status.authorize_url && status.state === "waiting" && <div className="loginLink"><label>浏览器没有自动打开？复制官方授权地址到浏览器
        <input aria-label="Codex 官方授权地址" value={status.authorize_url} readOnly onFocus={event => event.target.select()} />
      </label></div>}
      <p className="modalLead">授权等待期间，当前账号、API 和会话不变。成功保存后将沿用当前 API 路由切换，并恢复历史会话可见性。</p>
      <div className="modalActions"><button className="ghost" disabled={!cancellable} onClick={onCancel}>{status.state === "cancelling" ? "正在取消…" : status.state === "activating" ? "正在完成切换…" : "取消登录"}</button></div>
    </section>
  </div>;
}
