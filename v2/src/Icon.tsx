type IconName = "grid" | "claude" | "codex" | "antigravity" | "settings" | "refresh" | "log" | "plus" | "chevron" | "shield" | "link" | "account" | "edit" | "trash" | "quota";
const paths: Record<IconName, string[]> = {
  grid: ["M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z"],
  claude: ["M12 2v20 M2 12h20 M5 5l14 14 M5 19L19 5 M8 3l8 18 M3 8l18 8 M3 16l18-8 M8 21l8-18"],
  codex: ["M8 6l-6 6 6 6 M16 6l6 6-6 6 M14 3l-4 18"],
  antigravity: ["M4 20 12 3l8 17 M7 15h10 M9 11h6"],
  settings: ["M9 3h6l1 3 3 1 2 5-2 5-3 1-1 3H9l-1-3-3-1-2-5 2-5 3-1z", "M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0"],
  refresh: ["M20 7v5h-5 M4 17v-5h5 M6 7a7 7 0 0 1 12-1l2 3 M4 15l2 3a7 7 0 0 0 12-1"],
  log: ["M6 3h9l4 4v14H6z M14 3v5h5 M9 12h7 M9 16h7"],
  plus: ["M12 5v14 M5 12h14"],
  chevron: ["m9 5 7 7-7 7"],
  shield: ["m12 2 9 4v6c0 5-5 8-9 10-4-2-9-5-9-10V6z M8 12l3 3 5-6"],
  link: ["m10 13 4-4 M8 15l-2 2a4 4 0 0 1-5-5l5-5a4 4 0 0 1 6 0 M16 9l2-2a4 4 0 0 1 5 5l-5 5a4 4 0 0 1-6 0"],
  account: ["M16 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0 M4 21v-2a8 8 0 0 1 16 0v2"],
  edit: ["m14 5 5 5 M4 20l5-1L21 7l-5-5L4 14z"],
  trash: ["M3 6h18 M9 6V3h6v3 M6 6l1 15h10l1-15 M10 10v7 M14 10v7"],
  quota: ["M4 20V10 M10 20V4 M16 20v-8 M22 20H2"],
};
export function Icon({ name, size = 18, className = "" }: { name: IconName; size?: number; className?: string }) {
  return <svg className={`icon ${className}`} width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[name].map((d, i) => <path d={d} key={i} />)}</svg>;
}
