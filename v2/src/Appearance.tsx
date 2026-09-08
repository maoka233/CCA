import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
export type Theme = "dark" | "light" | "system";
export function useAppearance() {
  const [theme, setTheme] = useState<Theme>(() => { try { const value=localStorage.getItem("cca:theme"); return value === "light" || value === "system" ? value : "dark"; } catch { return "dark"; } });
  const [resolved, setResolved] = useState<"dark" | "light">("dark");
  useEffect(() => {
    const media=matchMedia("(prefers-color-scheme: dark)");
    const update=() => {
      const mode=theme==="system" ? (media.matches ? "dark" : "light") : theme;
      document.documentElement.dataset.theme=mode;
      document.documentElement.style.colorScheme=mode;
      setResolved(mode);
      try { getCurrentWindow().setTheme(mode).catch(() => undefined); } catch { /* Browser preview has no native window. */ }
    };
    try { localStorage.setItem("cca:theme",theme); } catch { /* Session-local choice still works. */ }
    update(); media.addEventListener("change",update);
    return () => media.removeEventListener("change",update);
  },[theme]);
  return {theme,resolved,setTheme};
}
export function AppearanceSettings({ theme, onChange }: { theme:Theme; onChange:(theme:Theme)=>void }) {
  return <section className="settingsSection appearanceSettings"><span>外观</span><div className="themeChoices" role="radiogroup" aria-label="主题皮肤">{(["dark","light","system"] as Theme[]).map(value => <label className={`themeChoice ${theme===value?"selected":""}`} key={value}><input type="radio" name="cca-theme" value={value} checked={theme===value} onChange={()=>onChange(value)} /><span className={`themeSwatch ${value}`} /><b>{value==="dark"?"深色":value==="light"?"浅色":"跟随系统"}</b></label>)}</div><p className="modalLead">主题会同时应用到标题栏、卡片、列表和弹窗，并在下次启动时恢复。</p></section>;
}
