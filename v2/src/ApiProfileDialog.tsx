import { FormEvent, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
type Profile = { id: string; name: string; service: string; connection: Record<string, string> };
const claudeFields = [
  ["ANTHROPIC_MODEL", "默认模型"], ["ANTHROPIC_DEFAULT_OPUS_MODEL", "Opus 模型映射"],
  ["ANTHROPIC_DEFAULT_SONNET_MODEL", "Sonnet 模型映射"], ["ANTHROPIC_DEFAULT_HAIKU_MODEL", "Haiku 模型映射"],
] as const;
export function ApiProfileDialog({ service, profile, onClose, onSaved }: {
  service: string; profile: Profile | null; onClose: () => void; onSaved: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    setBusy(true); setError("");
    try {
      const env: Record<string, string> = {};
      if (service === "claude") for (const [key] of claudeFields) env[key] = String(form.get(key) || "");
      await invoke("save_api_profile", { input: {
        service, id: profile?.id || String(form.get("id") || "").trim(), name: String(form.get("name") || "").trim(),
        base_url: String(form.get("base_url") || "").trim(), secret: String(form.get("secret") || ""), env, update: Boolean(profile),
      } });
      await onSaved(); onClose();
    } catch (reason) { setError(String(reason)); }
    finally { setBusy(false); }
  }
  return <div className="modalBackdrop" onMouseDown={() => !busy && onClose()}><section className="modalCard apiProfileDialog" role="dialog" aria-modal="true" aria-label={profile ? "编辑 API" : "新建 API"} onMouseDown={e => e.stopPropagation()}>
    <div className="modalHeader"><div><span className="sectionLabel">{service === "claude" ? "Claude Code" : "Codex"}</span><h2>{profile ? "编辑 API" : "新建 API"}</h2><p>{profile ? "更新连接信息，未修改的设置会保留。" : "API 与 OAuth 账号分别管理。"}</p></div><button className="iconButton" disabled={busy} aria-label="关闭 API 编辑" onClick={onClose}>×</button></div>
    <form onSubmit={save}>
      {error && <div className="notice error" role="alert">{error}</div>}
      <div className="formGrid">
        <label>标识<input name="id" defaultValue={profile?.id || ""} readOnly={Boolean(profile)} required pattern="[A-Za-z0-9._-]+" placeholder="work-api" /></label>
        <label>名称<input name="name" defaultValue={profile?.name || ""} required placeholder="工作 API" /></label>
        <label className="wide">API 地址<input name="base_url" type="url" defaultValue={profile?.connection.ANTHROPIC_BASE_URL || profile?.connection.base_url || ""} required placeholder="https://api.example.com" /></label>
        <label className="wide">API Key / Token<input name="secret" type="password" autoComplete="new-password" required={!profile} placeholder={profile ? "留空保留原密钥" : "密钥仅保存到系统凭据库"} /></label>
        {service === "claude" && claudeFields.map(([key,label]) => <label key={key}>{label}<input name={key} defaultValue={profile?.connection[key] || ""} placeholder="留空使用默认值" /></label>)}
      </div>
      <p className="modalLead">保存只更新此配置，不会自动切换当前账号或终止会话。再次切换到此 API 后，客户端配置才会更新。</p>
      <div className="modalActions"><button type="button" className="ghost" disabled={busy} onClick={onClose}>取消</button><button className="primary" disabled={busy}>{busy ? "保存中…" : "保存"}</button></div>
    </form>
  </section></div>;
}
