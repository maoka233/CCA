import { Icon } from "./Icon";
import { runtimeStatusLabel } from "./service-status";

type Service = { service: string; health: string; persisted: { account_profile?: string | null; api_profile?: string | null }; runtime: { verified: boolean; running: boolean; reload_required: boolean }; detail: string };
type Client = { service: string; found: boolean; display_name: string; data_root?: string | null };
const titles = { claude: "Claude", codex: "Codex", antigravity: "Antigravity" } as const;
function healthLabel(health?: string) { return health === "healthy" ? "正常" : health === "warning" ? "需关注" : health === "error" ? "异常" : "待检测"; }

export function Dashboard({ services, clients, platform, configRoot, onNavigate, onRefresh, onSettings, onLogs }: {
  services: Service[]; clients: Client[]; platform: string; configRoot: string;
  onNavigate: (service: string) => void; onRefresh: () => void; onSettings: () => void; onLogs: () => void;
}) {
  const healthy = services.filter((service) => service.health === "healthy").length;
  const status = services.some((service) => service.health === "error") ? "error"
    : services.some((service) => service.health === "warning") ? "warning" : healthy === 3 ? "healthy" : "unknown";
  const hour = new Date().getHours();
  const greeting = hour >= 5 && hour < 12 ? "早上好" : hour >= 12 && hour < 18 ? "下午好" : "晚上好";
  return <section className="dashboardPage">
    <header className="dashboardHeader"><div><span className="pageEyebrow">工作台 / OVERVIEW</span><h1>{greeting}</h1><p>账号、连接与客户端状态，一目了然。</p></div><button className="ghost" onClick={onRefresh}><Icon name="refresh" />刷新状态</button></header>
    <section className={`dashboardStatusBand ${status}`} aria-label="环境状态">
      <span className="statusEmblem"><Icon name="shield" size={24} /></span>
      <div><b>{status === "healthy" ? "所有配置检查正常" : status === "unknown" ? "等待完成环境检查" : "部分服务需要关注"}</b><span>配置健康与客户端是否在线分别显示，不混为一个状态。</span></div>
      <strong>{healthy}<small> / 3 正常</small></strong>
    </section>
    <div className="dashboardGrid">
      {(Object.keys(titles) as Array<keyof typeof titles>).map((key) => {
        const service = services.find((item) => item.service === key);
        const client = clients.find((item) => item.service === key);
        const account = service?.persisted.account_profile;
        const api = service?.persisted.api_profile;
        return <article className={`dashboardServiceCard ${key}`} key={key} role="button" tabIndex={0}
          aria-label={`管理 ${titles[key]}`} onClick={() => onNavigate(key)} onKeyDown={(event) => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); onNavigate(key); } }}>
          <div className="dashboardServiceHead"><span className={`dashboardMark ${key}`}><Icon name={key} size={23} /></span><div><b>{titles[key]}</b><small>{key === "codex" && account && api ? "混合路由" : api ? "API 连接" : "账号管理"}</small></div><Icon className="cardArrow" name="chevron" size={16} /></div>
          <div className="dashboardConnection"><span>{account ? "当前账号" : api ? "当前 API" : "当前连接"}</span><strong title={account || api || ""}>{account || api || "尚未配置"}</strong></div>
          <dl>
            {key === "codex" && <div><dt>API</dt><dd title={api || ""}>{api || "未启用"}</dd></div>}
            {key !== "codex" && <div><dt>客户端</dt><dd title={client?.display_name}>{client?.found ? client.display_name : client?.data_root ? "已发现数据目录" : "未检测到"}</dd></div>}
            <div><dt>运行状态</dt><dd className="dashboardRuntime"><i className={`healthDot ${service?.runtime.running ? "healthy" : "unknown"}`} />{service?.runtime.running ? "在线" : "未运行"}</dd></div>
          </dl>
          <div className="dashboardCardFooter"><span className={`statusText ${service?.health || "unknown"}`}>{healthLabel(service?.health)}</span><span>{runtimeStatusLabel(service)}</span></div>
        </article>;
      })}
      <article className="dashboardServiceCard health">
        <div className="dashboardServiceHead"><span className="dashboardMark health"><Icon name="shield" size={23} /></span><div><b>环境健康</b><small>三项服务检查</small></div><span className="healthCount">{healthy}<small>/3</small></span></div>
        <div className="environmentRows">{(Object.keys(titles) as Array<keyof typeof titles>).map((key) => { const service = services.find((item) => item.service === key); return <div key={key}><span><Icon name={key} size={16} />{titles[key]}</span><b className={`statusText ${service?.health || "unknown"}`}>{healthLabel(service?.health)}</b></div>; })}</div>
        <button className="ghost dashboardLog" onClick={onLogs}><Icon name="log" />查看技术日志</button>
      </article>
    </div>
    <footer className="dashboardBottomCard"><span className="platformTag">{platform || "正在连接"}</span><span>配置目录</span><code title={configRoot}>{configRoot || "正在读取…"}</code><button className="ghost" onClick={onSettings}><Icon name="settings" size={16} />设置</button></footer>
  </section>;
}
