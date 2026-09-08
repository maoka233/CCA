import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
export function TitleBar({ light, onToggleTheme }: { light:boolean; onToggleTheme:()=>void }) {
  const [maximized,setMaximized]=useState(false);
  const [error,setError]=useState("");
  useEffect(()=>{
    const update=()=> { try { getCurrentWindow().isMaximized().then(setMaximized).catch(()=>undefined); } catch { /* Preview. */ } };
    update(); window.addEventListener("resize",update); return ()=>window.removeEventListener("resize",update);
  },[]);
  async function action(kind:"minimize"|"maximize"|"close"|"drag") {
    setError("");
    try {
      const native=getCurrentWindow();
      if(kind==="minimize") await native.minimize();
      if(kind==="close") await native.close();
      if(kind==="drag") await native.startDragging();
      if(kind==="maximize") { await native.toggleMaximize();setMaximized(await native.isMaximized()); }
    } catch(reason) { setError(`窗口操作失败：${String(reason)}`); }
  }
  return <header className="appTitleBar" onMouseDown={event=>{if(event.button===0 && !(event.target as Element).closest("button")) void action(event.detail===2?"maximize":"drag");}}>
    <div className="windowIdentity"><img src="/cca-icon.png" alt="" width="21" height="21" draggable={false}/><span>CCA Manager</span><small>工作空间</small></div>
    {error && <span className="windowError" role="alert">{error}</span>}
    <div className="windowControls"><button className="themeToggle" title={light?"切换深色主题":"切换浅色主题"} aria-label={light?"切换深色主题":"切换浅色主题"} onClick={onToggleTheme}><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.5">{light?<path d="M20 14A8 8 0 0 1 10 4a8 8 0 1 0 10 10Z"/>:<><circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1"/></>}</svg></button>
    <button aria-label="最小化窗口" onClick={()=>action("minimize")}><svg width="12" height="12" viewBox="0 0 12 12"><path d="M1 6h10" stroke="currentColor"/></svg></button>
    <button aria-label={maximized?"还原窗口":"最大化窗口"} onClick={()=>action("maximize")}><svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor">{maximized?<path d="M3 1h8v8H9M1 3h8v8H1z"/>:<rect x="1.5" y="1.5" width="9" height="9"/>}</svg></button>
    <button className="windowClose" aria-label="关闭窗口" onClick={()=>action("close")}><svg width="12" height="12" viewBox="0 0 12 12"><path d="m1 1 10 10M1 11 11 1" stroke="currentColor"/></svg></button></div>
  </header>;
}
