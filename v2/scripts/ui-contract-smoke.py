"""Browser-only UI regression checks. IPC is mocked; no real account is switched.
Run after npm run build. Screenshots and a JSON report go to docs/screenshots/ui-coherence.
"""
from __future__ import annotations
import functools
import http.server
import json
from pathlib import Path
import threading
import time
from playwright.sync_api import sync_playwright, expect

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "docs" / "screenshots" / "ui-coherence"
FIXTURE = r"""
(() => {
  const services = ['claude','codex','antigravity'].map(service => ({service,
    health: 'healthy', desired: {}, persisted: service === 'codex' ? {account_profile:'mao-gpt',api_profile:'sub-kmixy'} : {account_profile:service === 'claude' ? 'work-claude' : 'personal-ag'},
    runtime: {verified:true,running:true,reload_required:false}, detail:'Fixture: configuration verified'}));
  const account = (service,id) => ({service,id,name:id,kind:'account',account:{email:id+'@example.test',workspace_id:'fixture-team'},connection:{},secret_ref:id});
  const api = (id) => ({service:'codex',id,name:id,kind:'api',connection:{base_url:'https://gateway.example.test/v1',model:'test-model',model_reasoning_effort:'ultra'},secret_ref:id});
  const profiles = {claude:[account('claude','work-claude')],codex:[account('codex','mao-gpt'),account('codex','other-account'),api('sub-kmixy'),api('official-codex')],antigravity:[account('antigravity','personal-ag'),account('antigravity','second-ag')]};
  window.__uiAudit = {calls:[], quotaMode:'ok', releaseLogin:null, profiles};
  const modelSettings = (id) => ({profile_id:id, selected_model:'test-model',models:[{id:'test-model',display_name:'Test model',supported_reasoning_levels:['high','ultra']}]});
  window.__TAURI_INTERNALS__ = {metadata:{currentWindow:{label:'main'},currentWebview:{label:'main'}},
    invoke: async (cmd,args={}) => {
      const audit=window.__uiAudit;
      audit.calls.push({cmd,args:JSON.parse(JSON.stringify(args))});
      if(cmd==='plugin:window|is_maximized') return Boolean(audit.maximized);
      if(cmd==='plugin:window|toggle_maximize') {audit.maximized=!audit.maximized;return;}
      if(cmd.startsWith('plugin:window|')) return;
      if(cmd==='bootstrap_snapshot') return {platform:'Windows',config_root:'C:\\Users\\Example\\AppData\\Roaming\\CCA',services,errors:[],demo_mode:false,demo_onboarding:false};
      if(cmd==='discover_clients') return services.map(s=>({service:s.service,found:true,display_name:s.service==='antigravity'?'Antigravity':'Desktop',launchable:true}));
      if(cmd==='release_info') return {version:'0.2.0-1',channel:'alpha',updater_ready:false};
      if(cmd==='network_settings') return audit.network || {mode:'system',proxy_url:''};
      if(cmd==='save_network_settings') { audit.network=args.input; return args.input; }
      if(cmd==='list_profiles') { await new Promise(r=>setTimeout(r,40)); return structuredClone(profiles[args.service] || []); }
      if(cmd==='begin_claude_login') { audit.loginInput=args.input; audit.loginDone=false; return {session_id:'login-fixture',state:'waiting',message:'请在浏览器中完成 Claude 官方授权。',authorize_url:'https://claude.ai/oauth/authorize?fixture=1'}; }
      if(cmd==='poll_claude_login') {
        if(audit.loginDone) { const input=audit.loginInput; const row={...account('claude',input.id),name:input.name}; if(!profiles.claude.some(p=>p.id===input.id)) profiles.claude.push(row); return {session_id:args.sessionId,state:'completed',message:'已保存',profile:row}; }
        return {session_id:args.sessionId,state:'waiting',message:'等待浏览器授权',authorize_url:'https://claude.ai/oauth/authorize?fixture=1'};
      }
      if(cmd==='cancel_claude_login') { audit.loginCancelled=true; return; }
      if(cmd==='capture_claude_account') { const row={...account('claude',args.input.id),name:args.input.name}; profiles.claude.push(row); return row; }
      if(cmd==='codex_session_summary') return {sessions_dir_exists:true,archived_sessions_dir_exists:true,session_index_exists:true,state_db_count:1,thread_rows:2};
      if(cmd==='codex_model_settings') return modelSettings(args.profileId);
      if(cmd==='begin_antigravity_login') { audit.agLoginDone=false; return {session_id:'ag-login-fixture',state:'waiting',message:'等待 Google 浏览器授权',authorize_url:'https://accounts.google.com/o/oauth2/v2/auth?fixture=1'}; }
      if(cmd==='poll_antigravity_login') { return audit.agLoginDone ? {session_id:args.sessionId,state:'cancelled',message:'已取消'} : {session_id:args.sessionId,state:'waiting',message:'等待 Google 浏览器授权',authorize_url:'https://accounts.google.com/o/oauth2/v2/auth?fixture=1'}; }
      if(cmd==='cancel_antigravity_login') { audit.agLoginDone=true; return {session_id:args.sessionId,state:'cancelling',message:'正在取消'}; }
      if(cmd==='codex_quota' || cmd==='antigravity_quota') {
        await new Promise(r=>setTimeout(r,60));
        if(audit.quotaMode==='missing-profile') throw new Error('profile not found: '+args.profileId);
        if(audit.quotaMode==='missing-command') throw new Error('Command '+cmd+' not found');
        const service=cmd.replace('_quota','');
        return {service,profile:args.profileId,state:'ok',headline:service==='codex'?'Codex 订阅额度':'Antigravity 模型额度',detail:'',tiers:[{name:service==='codex'?'5 小时窗口':'Claude · 5 小时',remaining:72,utilization:28,resets_at:'2026-09-07T00:00:00Z',used_label:'剩余 72%'}]};
      }
      if(cmd==='switch_hybrid_and_activate' || cmd==='switch_profile_and_activate') {
        const service=cmd==='switch_hybrid_and_activate'?'codex':args.service;
        const state=services.find(s=>s.service===service);
        if(cmd==='switch_hybrid_and_activate') state.persisted={account_profile:args.accountId,api_profile:args.apiId};
        else { const p=profiles[service].find(p=>p.id===args.id); state.persisted=p.kind==='account'?{account_profile:p.id}:{api_profile:p.id}; }
        return [{operation_id:'fixture',phase:'complete',state:'succeeded',message:'Fixture switch completed'}];
      }
      if(cmd==='save_api_profile') {
        await new Promise(r=>setTimeout(r,50));
        const old=profiles[args.input.service].find(p=>p.id===args.input.id);
        const p={...api(args.input.id),service:args.input.service,name:args.input.name,connection:{...old?.connection,...args.input.env,[args.input.service==='claude'?'ANTHROPIC_BASE_URL':'base_url']:args.input.base_url}};
        if(args.input.update && old) profiles[p.service]=profiles[p.service].map(row=>row.id===p.id?p:row); else profiles[p.service].push(p); return p;
      }
      if(cmd==='update_codex_api_settings') return profiles.codex.find(p=>p.id===args.input.profile_id);
      if(cmd==='codex_threads') return [{id:'fixture-thread',title:'Test conversation',rollout_path:'fixture.jsonl',model_provider:'fixture',model:'test-model',cwd:'fixture'}];
      if(cmd==='codex_rollout_inspect') return {thread_id:args.threadId,path:'fixture.jsonl',size:1000,sha256:'123456789abcdef',model_provider:'fixture',multi_agent_version:''};
      if(cmd==='codex_rollout_newline_plan') return {thread_id:args.threadId,status:'clean',invalid_physical_lines:0,recovered_records:0,errors:[]};
      if(cmd==='sync_codex_upstream_models') {
        await new Promise(r=>setTimeout(r,100));
        if(audit.syncMode==='error') throw new Error('HTTP 401: fixture key rejected; original catalog preserved');
        const profile=profiles.codex.find(p=>p.id===args.profileId);
        profile.connection.synced_models_json=JSON.stringify(['test-model','synced-model']);
        profile.connection.model_catalog_json='fixture-catalog.json';
        return {profile_id:args.profileId,model_count:2,models:['test-model','synced-model'],catalog_path:'fixture-catalog.json'};
      }
      throw new Error('Unhandled fixture command: '+cmd);
    }
  };
})();
"""

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_args):
        pass

def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(QuietHandler, directory=str(ROOT / "v2" / "dist")))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    checks: list[str] = []
    errors: list[str] = []
    report: dict = {"mode": "mocked IPC; no real-account writes", "checks": checks}
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch(headless=True)
            context = browser.new_context(viewport={"width": 1180, "height": 760}, device_scale_factor=1)
            context.add_init_script(FIXTURE)
            page = context.new_page()
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(f"http://127.0.0.1:{server.server_port}")
            expect(page.locator(".dashboardGrid .dashboardServiceCard")).to_have_count(4)
            page.screenshot(path=str(OUT / "dashboard.png"))
            checks.append("dashboard renders four cards")
            page.get_by_role("button", name="设置", exact=True).click()
            page.get_by_label("连接方式", exact=True).select_option("custom")
            page.get_by_label("代理地址", exact=True).fill("http://127.0.0.1:8765")
            page.get_by_role("button", name="保存网络设置", exact=True).click()
            expect(page.locator(".networkSection .notice.success")).to_be_visible()
            page.locator(".settingsCard").get_by_role("button", name="完成", exact=True).click()
            page.get_by_role("button", name="设置", exact=True).click()
            expect(page.get_by_label("代理地址", exact=True)).to_have_value("http://127.0.0.1:8765")
            page.locator(".settingsCard").get_by_role("button", name="完成", exact=True).click()
            checks.append("app-local network settings save and reload through IPC")
            def nav(service: str) -> None:
                page.locator("nav .navItem").filter(has=page.locator("b", has_text=service)).click()
                if service != "总览":
                    expect(page.locator(".profileRow").first).to_be_visible()
            nav("Codex")
            selects = page.locator(".codexRouteForm select")
            expect(selects.nth(0)).to_have_value("mao-gpt")
            expect(selects.nth(1)).to_have_value("sub-kmixy")
            selects.nth(0).select_option("")
            page.wait_for_timeout(150)
            expect(selects.nth(0)).to_have_value("")
            expect(page.locator(".unsavedTag")).to_have_text("待应用")
            selects.nth(0).select_option("mao-gpt")
            checks.append("persisted route initialization; empty lane remains empty")
            page.locator(".profileRow", has_text="other-account").dblclick()
            page.wait_for_timeout(150)
            assert page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='switch_hybrid_and_activate' && c.args.accountId==='other-account' && c.args.apiId==='sub-kmixy')")
            checks.append("double-click account retains existing API lane")
            page.locator(".profileRow", has_text="mao-gpt").click()
            page.get_by_role("button", name="账号详情", exact=True).click()
            expect(page.get_by_role("dialog", name="账号详情")).to_be_visible()
            expect(page.locator(".accountDetailDialog")).to_contain_text("mao-gpt@example.test")
            assert page.locator(".apiProfileDialog").count() == 0
            page.get_by_role("button", name="关闭账号详情").click()
            checks.append("account detail is read-only selected-account dialog")
            page.get_by_role("button", name="模型与思考强度", exact=True).click()
            expect(page.locator('input[name="supported_reasoning_levels"][value="ultra"]')).to_be_checked()
            expect(page.locator('input[name="supported_reasoning_levels"][value="medium"]')).not_to_be_checked()
            expect(page.locator('input[name="auto_compact_token_limit"]')).to_have_value("")
            expect(page.locator('input[name="base_url"]')).to_be_editable()
            page.screenshot(path=str(OUT / "models.png"))
            # Model sync must refresh the open dialog without discarding an unsaved effort choice.
            page.locator('input[name="supported_reasoning_levels"][value="medium"]').check()
            page.locator('.codexModelDialog').get_by_role('button',name='同步上游模型',exact=True).click()
            expect(page.locator('.codexModelDialog .notice.success')).to_contain_text('已同步 2 个')
            expect(page.locator('#codex-model-options option[value="synced-model"]')).to_have_count(1)
            expect(page.locator('input[name="supported_reasoning_levels"][value="medium"]')).to_be_checked()
            assert page.evaluate("window.__uiAudit.calls.filter(c=>c.cmd==='codex_model_settings').length >= 2")
            checks.append('model sync refreshes open dialog and options without dropping unsaved effort edits')
            page.evaluate("window.__uiAudit.syncMode='error'")
            page.locator('.codexModelDialog').get_by_role('button',name='同步上游模型',exact=True).click()
            expect(page.locator('.codexModelDialog .notice.error')).to_contain_text('HTTP 401')
            expect(page.locator('#codex-model-options option[value="synced-model"]')).to_have_count(1)
            expect(page.locator('.codexModelDialog').get_by_role('button',name='同步上游模型',exact=True)).to_be_enabled()
            checks.append('failed model sync shows actionable error, keeps catalog, and releases query button')
            page.evaluate("window.__uiAudit.syncMode='ok'")
            page.locator(".codexModelDialog").get_by_role("button", name="取消", exact=True).click()
            checks.append("model settings load persisted reasoning levels and preserve inherited threshold")
            page.locator(".quotaHeader button").click()
            expect(page.get_by_role("progressbar")).to_have_attribute("aria-valuenow", "72")
            page.screenshot(path=str(OUT / "codex.png"))
            page.locator(".qtMaintenanceToggle").click()
            page.get_by_role("button", name="会话维护", exact=True).click()
            expect(page.locator(".sessionCard")).to_be_visible()
            expect(page.locator(".sessionCard")).to_contain_text("Test conversation")
            checks.append("session maintenance is not hidden by CSS")
            nav("Claude")
            page.get_by_role("button", name="全局设置…", exact=True).click()
            expect(page.locator(".modalBackdrop")).to_have_count(1)
            page.locator(".modalBackdrop").get_by_role("button", name="取消", exact=True).click()
            checks.append("Claude global settings opens one modal only")
            page.get_by_role("button", name="新建 API", exact=True).click()
            for name, value in {"id":"fixture-api","name":"Fixture API","base_url":"https://example.test/v1","secret":"fixture-not-real-key"}.items():
                page.locator(f'.apiProfileDialog input[name="{name}"]').fill(value)
            page.locator(".apiProfileDialog").get_by_role("button", name="保存", exact=True).click()
            expect(page.locator(".apiProfileDialog")).to_have_count(0)
            expect(page.locator(".profileRow", has_text="Fixture API")).to_be_visible()
            checks.append("async API save resets form without null currentTarget error")
            page.locator('.profileRow', has_text='Fixture API').click()
            page.get_by_role('button', name='编辑 API', exact=True).click()
            expect(page.locator('.apiProfileDialog input[name="id"]')).to_have_attribute('readonly', '')
            expect(page.locator('.apiProfileDialog input[name="base_url"]')).to_have_value('https://example.test/v1')
            page.locator('.apiProfileDialog input[name="name"]').fill('Edited Claude API')
            page.locator('.apiProfileDialog input[name="ANTHROPIC_DEFAULT_OPUS_MODEL"]').fill('custom-opus')
            page.locator('.apiProfileDialog').get_by_role('button', name='保存', exact=True).click()
            expect(page.locator('.profileRow', has_text='Edited Claude API')).to_be_visible()
            assert page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='save_api_profile' && c.args.input.update===true && c.args.input.secret==='' && c.args.input.env.ANTHROPIC_DEFAULT_OPUS_MODEL==='custom-opus')")
            checks.append('Claude API edit sends explicit update; blank secret preserves existing key')
            page.locator('.profileRow', has_text='work-claude').click()
            expect(page.get_by_role('button',name='编辑 API',exact=True)).to_be_disabled()
            page.get_by_role('button',name='重新授权',exact=True).click()
            expect(page.locator('.claudeLoginDialog input[name="id"]')).to_have_value('work-claude')
            page.get_by_role('button',name='打开浏览器授权',exact=True).click()
            expect(page.get_by_role('button',name='等待浏览器授权…',exact=True)).to_be_disabled()
            page.get_by_role('button',name='取消授权',exact=True).click()
            assert page.evaluate('window.__uiAudit.loginCancelled===true')
            assert page.evaluate('window.__uiAudit.loginInput.replace===true')
            checks.append('Claude reauthorization targets selected account and cancellation reaches backend')
            page.get_by_role('button',name='新建账号',exact=True).click()
            page.locator('.claudeLoginDialog input[name="id"]').fill('new-oauth')
            page.locator('.claudeLoginDialog input[name="name"]').fill('New OAuth Account')
            page.get_by_role('button',name='打开浏览器授权',exact=True).click()
            expect(page.get_by_label('官方授权地址',exact=True)).to_have_value('https://claude.ai/oauth/authorize?fixture=1')
            page.evaluate('window.__uiAudit.loginDone=true')
            expect(page.locator('.claudeLoginDialog')).to_have_count(0)
            expect(page.locator('.profileRow',has_text='New OAuth Account')).to_be_visible()
            assert page.evaluate("!window.__uiAudit.calls.some(c=>c.cmd==='switch_profile_and_activate' && c.args.id==='new-oauth')")
            checks.append('Claude OAuth completion refreshes account list without silently switching')
            nav("Antigravity")
            expect(page.get_by_role("progressbar")).to_have_count(0)
            page.locator(".quotaHeader button").click()
            expect(page.get_by_role("progressbar")).to_have_attribute("aria-valuenow", "72")
            page.screenshot(path=str(OUT / "antigravity.png"))
            page.locator(".profileRow", has_text="second-ag").click()
            expect(page.get_by_role("progressbar")).to_have_count(0)
            page.evaluate("window.__uiAudit.quotaMode='missing-profile'")
            page.locator(".quotaHeader button").click()
            expect(page.locator(".quotaError")).to_contain_text("profile not found")
            assert not page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='legacy_tool_action' && c.args.args[0]==='quota')")
            checks.append("quota bound to service+account; missing profile is not a missing command")
            page.evaluate("window.__uiAudit.quotaMode='missing-command'")
            page.locator(".quotaHeader button").click()
            expect(page.locator(".quotaError")).to_contain_text("当前运行的后台版本不支持此额度命令")
            assert not page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='legacy_tool_action')")
            checks.append("missing native quota IPC is reported without Python fallback")
            page.get_by_role("button", name="新建账号", exact=True).click()
            expect(page.get_by_role("dialog", name="Antigravity Google 授权")).to_be_visible()
            page.get_by_role("button", name="取消 Antigravity 授权").click()
            expect(page.locator(".busyLabel")).to_have_text("就绪")
            assert page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='cancel_antigravity_login')")
            assert not page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='stop_current_task' || c.cmd==='legacy_tool_action')")
            checks.append("Antigravity account creation and cancellation use native IPC")
            for width, height in [(820, 600), (1180, 760), (1440, 900)]:
                page.set_viewport_size({"width": width, "height": height})
                nav("总览")
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), f"horizontal overflow at {width}"
                nav("Codex")
                assert page.evaluate("document.querySelector('main').scrollWidth <= document.querySelector('main').clientWidth"), f"main overflow at {width}"
                page.screenshot(path=str(OUT / f"codex-{width}x{height}.png"))
            checks.append("no horizontal overflow at 820x600, 1180x760, 1440x900")
            page.set_viewport_size({'width':1180,'height':760})
            nav('总览')
            page.get_by_role('button',name='切换浅色主题',exact=True).click()
            expect(page.locator('html')).to_have_attribute('data-theme','light')
            page.reload()
            expect(page.locator('html')).to_have_attribute('data-theme','light')
            expect(page.locator('.dashboardGrid .dashboardServiceCard')).to_have_count(4)
            page.screenshot(path=str(OUT/'dashboard-light.png'))
            nav('Codex')
            page.screenshot(path=str(OUT/'codex-light.png'))
            page.get_by_role('button',name='模型与思考强度',exact=True).click()
            page.screenshot(path=str(OUT/'models-light.png'))
            page.locator('.codexModelDialog').get_by_role('button',name='取消',exact=True).click()
            for width,height in [(820,600),(1180,760),(1440,900)]:
                page.set_viewport_size({'width':width,'height':height})
                assert page.evaluate("document.querySelector('main').scrollWidth <= document.querySelector('main').clientWidth"), f'light main overflow at {width}'
            checks.append('light theme persists after reload; complete cards/modal and three viewport checks')
            page.get_by_role('button',name='最大化窗口',exact=True).click()
            expect(page.get_by_role('button',name='还原窗口',exact=True)).to_be_visible()
            page.get_by_role('button',name='还原窗口',exact=True).click()
            page.get_by_role('button',name='最小化窗口',exact=True).click()
            assert page.evaluate("window.__uiAudit.calls.some(c=>c.cmd==='plugin:window|minimize')")
            checks.append('custom title bar maximize, restore and minimize invoke native commands')
            page.get_by_role('button',name='切换深色主题',exact=True).click()
            expect(page.locator('html')).to_have_attribute('data-theme','dark')
            page.set_viewport_size({'width':1180,'height':760})
            nav('总览')
            page.screenshot(path=str(OUT/'dashboard-dark.png'))
            checks.append('dark theme restored without affecting backend profiles')
            assert not errors, errors
            report.update(ok=True, count=len(checks), page_errors=errors)
            browser.close()
    except Exception as error:
        report.update(ok=False, error=str(error), page_errors=errors)
        raise
    finally:
        server.shutdown()
        (OUT / "browser-report.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        print(json.dumps(report, ensure_ascii=False, indent=2), flush=True)

if __name__ == "__main__":
    main()
