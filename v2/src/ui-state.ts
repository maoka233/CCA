// Pure view-state helpers. Keep service/account identity alongside every quota result.
export type QuotaTier = { name: string; utilization: number; remaining: number; resets_at: string; used_label: string };
export type QuotaSnapshot = { service: string; profile: string; state: string; headline: string; detail: string; tiers: QuotaTier[] };
export type ModelEntry = { id: string; display_name: string; supported_reasoning_levels: string[] };
export type ModelSettings = { profile_id: string; selected_model?: string | null; models: ModelEntry[] };

export function isMissingCommand(reason: unknown, command: string): boolean {
  const text = String(reason).trim();
  return new RegExp(`^(?:Error: )?(?:command\\s+['\"]?${command}['\"]?\\s+(?:not found|does not exist)|unknown command[\\s:'\"]+${command}['\"]?)\\.?$`, "i").test(text);
}

export function normalizeQuota(value: unknown, service: string, profile: string): QuotaSnapshot {
  if (!value || typeof value !== "object") throw new Error("额度接口未返回有效数据。");
  const raw = value as Record<string, unknown>;
  if (raw.service !== service || raw.profile !== profile || !Array.isArray(raw.tiers) || typeof raw.state !== "string") {
    throw new Error("额度结果的账号或服务不匹配，请重新查询。");
  }
  const tiers = raw.tiers.map((item: unknown): QuotaTier => {
    if (!item || typeof item !== "object") throw new Error("额度项目格式不正确。");
    const tier = item as Record<string, unknown>;
    const remaining = typeof tier.remaining === "number" ? tier.remaining
      : typeof tier.utilization === "number" ? 100 - tier.utilization : NaN;
    if (!Number.isFinite(remaining)) throw new Error("额度项目缺少有效的剩余比例。");
    const bounded = Math.max(0, Math.min(100, remaining));
    return { name: String(tier.name || "额度"), remaining: bounded, utilization: 100 - bounded,
      resets_at: String(tier.resets_at || ""), used_label: String(tier.used_label || `剩余 ${Math.round(bounded)}%`) };
  });
  return { service, profile, state: String(raw.state), headline: String(raw.headline || "模型额度"), detail: String(raw.detail || ""), tiers };
}

export function quotaTarget(service: string, selected: { service: string; kind: string; id: string } | null,
  persistedAccount?: string | null): string {
  return selected?.service === service && selected.kind === "account" ? selected.id : persistedAccount || "";
}

export function formatQuotaReset(value: string): string {
  if (!value) return "";
  const numeric = /^\d+(\.\d+)?$/.test(value) ? Number(value) : NaN;
  const date = new Date(Number.isFinite(numeric) ? (numeric < 1e11 ? numeric * 1000 : numeric) : value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hour12: false });
}

export function configuredReasoningLevels(connection: Record<string, string>, model: string, settings: ModelSettings | null): string[] {
  try {
    const overrides = JSON.parse(connection.reasoning_levels_by_model_json || "{}");
    if (Array.isArray(overrides[model])) return overrides[model].filter((level: unknown) => typeof level === "string");
  } catch { /* Older profiles have no override map. */ }
  const saved = settings?.models.find((entry) => entry.id === model)?.supported_reasoning_levels;
  return saved?.length ? saved : ["low", "medium", "high"];
}
