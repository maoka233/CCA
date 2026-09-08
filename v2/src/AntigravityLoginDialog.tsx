import type { AntigravityLoginStatus } from "./antigravity-login-flow";
export function AntigravityLoginDialog({ status, onCancel }: { status: AntigravityLoginStatus; onCancel: () => void }) {
  const cancelling = status.state === "cancelling";
  const stages: Record<string, string> = { preparing: "准备授权", waiting: "等待浏览器授权", exchanging: "验证长期凭据", account_state: "读取账号状态", validating: "后台认证验证", saving: "保存账号", cancelling: "正在取消" };
  return <div className="modalBackdrop"><section className="modalCard claudeLoginDialog" role="dialog" aria-modal="true" aria-label="Antigravity Google 授权">
    <div className="modalHeader"><div><span className="sectionLabel">ANTIGRAVITY · GOOGLE 账号</span><h2>添加账号</h2><p>浏览器授权后完成独立后台验证，当前客户端登录不变。</p></div><button className="iconButton" aria-label="取消 Antigravity 授权" disabled={cancelling} onClick={onCancel}>×</button></div>
    <div className="notice loginStatus" role="status"><strong>{stages[status.state] ?? status.state}</strong><p>{status.message}</p></div>
    {status.authorize_url && <div className="loginLink"><label>浏览器未打开时，复制 Google 官方授权地址<input aria-label="Google 官方授权地址" value={status.authorize_url} readOnly onFocus={event => event.target.select()} /></label></div>}
    <p className="modalLead">完成后账号保存在 CCA 列表中，再双击切换。关闭本窗口会请求取消授权和后台验证。</p>
    <div className="modalActions"><button className="ghost" disabled={cancelling} onClick={onCancel}>{cancelling ? "正在停止并清理…" : "取消授权"}</button></div>
  </section></div>;
}
