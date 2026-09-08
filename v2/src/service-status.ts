import { isMissingCommand } from "./ui-state";

export type ObservedService = {
  service: string;
  health: string;
  persisted: { account_profile?: string | null; api_profile?: string | null };
  runtime: {
    verified: boolean; running: boolean; reload_required: boolean;
    identity?: { profile_id?: string; email?: string | null } | null;
  };
};

export function friendlyMessage(raw: string, service?: string): string {
  const text = String(raw || "");
  if (!text) return "";
  if (isMissingCommand(text, "antigravity_quota") || isMissingCommand(text, "codex_quota")) {
    return "当前运行的后台版本不支持此额度命令，请重新打开已更新的 CCA。";
  }
  if (text.includes("Codex API route applied") || text.includes("runtime adoption remains")) {
    // The shared runtime-adoption suffix is also emitted by Claude. Never infer Codex from it.
    const source = text.match(/\b(Claude|Codex|Antigravity)\b/i)?.[1]?.toLowerCase() || service;
    const title = ({ claude: "Claude", codex: "Codex", antigravity: "Antigravity" } as Record<string, string>)[source || ""];
    return `已写入${title ? ` ${title} ` : ""}路由，客户端是否生效请看运行状态。`;
  }
  return text;
}

export function runtimeStatusLabel(service?: Pick<ObservedService, "runtime"> & { service?: string }): string {
  if (!service) return "待检测";
  if (!service.runtime.running) return "未运行";
  if (service.runtime.reload_required) return service.service === "antigravity" ? "运行中 · 配置不一致，需重载" : "运行中 · 需重载";
  if (service.runtime.verified) return "运行中 · 已确认";
  return service.service === "codex" ? "运行中 · 运行态待确认" : "运行中 · 账号待确认";
}

export function shortDetail(service?: ObservedService): string {
  if (!service) return "尚未检查状态。";
  if (service.runtime.running) {
    if (service.runtime.reload_required) return service.service === "antigravity"
      ? "客户端运行中，运行配置与磁盘不一致，需要重新加载。" : "客户端运行中，磁盘配置待客户端重新加载。";
    if (service.runtime.verified) return service.service === "antigravity"
      ? "客户端运行中，运行账号与磁盘配置一致。" : "客户端运行中，运行配置已确认。";
    if (service.health === "error") return "客户端运行中，配置异常，请查看检测详情。";
    if (service.service === "codex" && service.health === "healthy") return "客户端已运行，磁盘配置正常；运行态尚未确认，不代表配置不一致。";
    return "客户端运行中，运行账号暂无法确认；请查看检测详情。";
  }
  if (service.health === "healthy") return "磁盘配置正常，客户端未运行。";
  if (service.health === "error") return "客户端未运行，当前配置异常，需要检查。";
  if (!service.persisted.account_profile && !service.persisted.api_profile) return "客户端未运行，尚未配置账号或 API。";
  return "客户端未运行，请检查磁盘配置。";
}

export function runtimeLine(service?: ObservedService): string {
  if (!service) return "磁盘 待检测 · 客户端 待检测";
  const persisted = [service.persisted.account_profile, service.persisted.api_profile].filter(Boolean).join(" / ") || "未配置";
  const identity = service.runtime.running ? service.runtime.identity : null;
  const account = identity?.email || identity?.profile_id;
  return `磁盘 ${persisted} · ${runtimeStatusLabel(service)}${account ? ` · ${account}` : ""}`;
}
