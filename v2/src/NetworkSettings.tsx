import { FormEvent, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Settings = { mode: "system" | "direct" | "custom"; proxy_url: string };

export function NetworkSettings() {
  const [settings, setSettings] = useState<Settings>({ mode: "system", proxy_url: "" });
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  useEffect(() => {
    let cancelled = false;
    invoke<Settings>("network_settings").then((value) => { if (!cancelled) setSettings(value); })
      .catch((reason) => { if (!cancelled) setError(String(reason)); })
      .finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
  }, []);
  const save = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault(); setSaving(true); setError(""); setMessage("");
    try {
      setSettings(await invoke<Settings>("save_network_settings", { input: settings }));
      setMessage("已保存，下次额度查询或模型同步立即生效。无需重启客户端。");
    } catch (reason) { setError(String(reason)); }
    finally { setSaving(false); }
  };
  return <div className="settingsSection networkSection">
    <span>网络连接</span>
    <form onSubmit={save} aria-label="网络代理设置">
      <div className="networkFields">
        <label>连接方式<select aria-label="连接方式" value={settings.mode} disabled={loading || saving} onChange={(event) => { setSettings({ ...settings, mode: event.target.value as Settings["mode"] }); setMessage(""); }}>
          <option value="system">自动（系统 / 环境代理）</option><option value="direct">直接连接</option><option value="custom">自定义 HTTP 代理</option>
        </select></label>
        {settings.mode === "custom" && <label className="networkAddress">代理地址<input aria-label="代理地址" type="url" required disabled={loading || saving} value={settings.proxy_url} placeholder="http://127.0.0.1:端口" onChange={(event) => { setSettings({ ...settings, proxy_url: event.target.value }); setMessage(""); }} /></label>}
        <button className="ghost" disabled={loading || saving}>{saving ? "保存中…" : "保存网络设置"}</button>
      </div>
      <p className="modalLead">仅用于 CCA 的额度查询和上游模型同步，不修改系统或其他客户端的代理。代理地址不含用户名、密码；直连受限时可填写本机代理软件的 HTTP 监听地址。</p>
      {error && <div className="notice error" role="alert">{error}</div>}
      {message && <div className="notice success" role="status">{message}</div>}
    </form>
  </div>;
}
