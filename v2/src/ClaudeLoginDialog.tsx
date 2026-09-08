import { FormEvent, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
type Account = {id:string;name:string;account?:{email?:string|null}|null};
type Status = {session_id:string;state:string;authorize_url?:string|null;message:string};
export function ClaudeLoginDialog({ profile, capture=false, onClose, onSaved }: {profile:Account|null;capture?:boolean;onClose:()=>void;onSaved:()=>Promise<void>}) {
  const [status,setStatus]=useState<Status|null>(null);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  const callbacks=useRef({onSaved,onClose});callbacks.current={onSaved,onClose};
  const sessionRef=useRef<string|null>(null);
  useEffect(()=>()=>{if(sessionRef.current) void invoke("cancel_claude_login",{sessionId:sessionRef.current}).catch(()=>undefined);},[]);
  useEffect(()=>{
    if(!status?.session_id || status.state!=="waiting") return;
    let stopped=false;let timer:ReturnType<typeof setTimeout>;
    const poll=async()=>{
      try {
        const next=await invoke<Status>("poll_claude_login",{sessionId:status.session_id});
        if(stopped)return;
        setStatus(next);
        if(next.state==="completed") {sessionRef.current=null;await callbacks.current.onSaved();callbacks.current.onClose();return;}
        if(next.state==="waiting") timer=setTimeout(poll,1000);
      } catch(reason) {if(!stopped){setError(String(reason));timer=setTimeout(poll,2000);}}
    };
    timer=setTimeout(poll,800);return()=>{stopped=true;clearTimeout(timer);};
  },[status?.session_id,status?.state]);
  async function submit(event:FormEvent<HTMLFormElement>){
    event.preventDefault();setBusy(true);setError("");const form=new FormData(event.currentTarget);
    const input={id:profile?.id||String(form.get("id")||"").trim(),name:String(form.get("name")||"").trim(),email:String(form.get("email")||"").trim(),replace:Boolean(profile)};
    try {
      if(capture){await invoke("capture_claude_account",{input});await onSaved();onClose();}
      else {const next=await invoke<Status>("begin_claude_login",{input});sessionRef.current=next.session_id;setStatus(next);}
    }catch(reason){setError(String(reason));}finally{setBusy(false);}
  }
  async function close(){
    if(status?.state==="waiting") {try{await invoke("cancel_claude_login",{sessionId:status.session_id});sessionRef.current=null;}catch(reason){setError(String(reason));return;}}
    onClose();
  }
  const waiting=status?.state==="waiting";
  return <div className="modalBackdrop"><section className="modalCard claudeLoginDialog" role="dialog" aria-modal="true" aria-label={capture?"保存当前 Claude 账号":"Claude OAuth 登录"}>
    <div className="modalHeader"><div><span className="sectionLabel">CLAUDE CODE · 官方账号</span><h2>{capture?"保存当前登录":profile?"重新授权账号":"添加 OAuth 账号"}</h2><p>{capture?"只读取当前登录，保存到 CCA 账号列表。":"由官方 Claude CLI 打开浏览器完成授权，CCA 不接收你的密码。"}</p></div><button className="iconButton" aria-label="关闭 Claude 登录" disabled={busy} onClick={close}>×</button></div>
    {error&&<div className="notice error" role="alert">{error}</div>}
    <form onSubmit={submit}><div className="formGrid">
      <label>标识<input name="id" defaultValue={profile?.id||`claude-${Date.now().toString(36)}`} required pattern="[A-Za-z0-9._-]+" readOnly={Boolean(profile)} disabled={waiting||busy}/></label>
      <label>名称<input name="name" defaultValue={profile?.name||""} required placeholder="个人 / 工作账号" disabled={waiting||busy}/></label>
      {!capture&&<label className="wide">登录邮箱（可选）<input name="email" type="email" defaultValue={profile?.account?.email||""} placeholder="用于预填官方登录页" disabled={waiting||busy}/></label>}
    </div>
    {status&&<div className={`notice ${status.state==="error"?"error":"loginStatus"}`} role="status">{status.message}</div>}
    {status?.authorize_url&&waiting&&<div className="loginLink"><label>浏览器没有自动打开？复制官方授权地址到浏览器<input aria-label="官方授权地址" value={status.authorize_url} readOnly onFocus={e=>e.target.select()}/></label></div>}
    <p className="modalLead">{capture?"账号认证材料保存在系统凭据库。":"新建授权使用独立登录目录，不覆盖现有 Claude 账号、API 或会话。完成后再双击账号切换。"}</p>
    <div className="modalActions"><button type="button" className="ghost" disabled={busy} onClick={close}>{waiting?"取消授权":"取消"}</button><button className="primary" disabled={busy||waiting}>{busy?"处理中…":waiting?"等待浏览器授权…":capture?"保存当前账号":"打开浏览器授权"}</button></div></form>
  </section></div>;
}
