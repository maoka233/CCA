import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import vm from 'node:vm';
import ts from 'typescript';
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
const script=readFileSync(path.join(root,'src-tauri/src/antigravity_popup/retry.js'),'utf8');
const source=readFileSync(path.join(root,'src/App.tsx'),'utf8');
let passed=0;
async function test(name,run){await run();passed++;console.log('PASS',name);}
function fixture(buttons=[],body=true){
 let now=10000,next=1;const timers=new Map();const observers=[];let clicks=0;
 const context={window:{},Date:{now:()=>now},document:{body:body?{}:null,querySelectorAll:()=>buttons},
  MutationObserver:class{constructor(callback){this.callback=callback;this.disconnected=false;observers.push(this);}observe(){}disconnect(){this.disconnected=true;}},
  setTimeout(fn){const id=next++;timers.set(id,{fn,repeat:false});return id;},clearTimeout(id){timers.delete(id);},
  setInterval(fn){const id=next++;timers.set(id,{fn,repeat:true});return id;},clearInterval(id){timers.delete(id);}};
 const ctx=vm.createContext(context);
 const f={ctx,timers,observers,install:()=>vm.runInContext(script,ctx),advance:ms=>now+=ms,
  tick(){for(const[id,t]of [...timers]){if(!timers.has(id))continue;if(!t.repeat)timers.delete(id);t.fn();}},
  button(text,extra={}){return {tagName:'BUTTON',innerText:text,offsetParent:{},disabled:false,click(){clicks++;},...extra};},get clicks(){return clicks;},
  stop(){return ctx.window.__ccaAntigravityRetryV21?.stop();}};
 return f;
}
await test('visible Retry clicks, cooldown and heartbeat match existing behavior',()=>{const f=fixture();f.ctx.document.querySelectorAll=()=>[f.button('Retry')];assert.equal(f.install(),'installed');f.tick();assert.equal(f.clicks,1);f.tick();assert.equal(f.clicks,1);f.advance(801);f.install();f.tick();assert.equal(f.clicks,2);});
await test('Try again matches but other buttons and editable/disabled elements do not',()=>{const f=fixture();f.ctx.document.querySelectorAll=()=>[f.button('Delete'),f.button('Retry',{disabled:true}),f.button('Retry',{isContentEditable:true}),f.button('Retry',{offsetParent:null,getClientRects:()=>[]}),f.button('Try again')];f.install();f.tick();assert.equal(f.clicks,1);});
await test('disable removes observer, interval and scheduled timeout',()=>{const f=fixture();f.ctx.document.querySelectorAll=()=>[f.button('Retry')];f.install();assert.ok(f.timers.size>0);assert.equal(f.stop(),'stopped');assert.equal(f.timers.size,0);assert.ok(f.observers.every(o=>o.disconnected));f.advance(1000);f.tick();assert.equal(f.clicks,0);});
await test('install is idempotent; reinjection sends heartbeat rather than duplicates',()=>{const f=fixture();assert.equal(f.install(),'installed');const timers=f.timers.size;f.advance(1000);assert.equal(f.install(),'already-installed');assert.equal(f.timers.size,timers);assert.equal(f.observers.length,1);assert.equal(f.ctx.window.__ccaAntigravityRetryV21.lastHeartbeat,11000);});
await test('orphaned script stops after heartbeat expires without clicking',()=>{const f=fixture();f.ctx.document.querySelectorAll=()=>[f.button('Retry')];f.install();f.advance(6000);f.tick();assert.equal(f.clicks,0);assert.equal(f.timers.size,0);assert.equal(f.ctx.window.__ccaAntigravityRetryV21,undefined);});
await test('startup waiting for document body also expires',()=>{const f=fixture([],false);f.install();f.advance(6000);f.tick();assert.equal(f.timers.size,0);assert.equal(f.ctx.window.__ccaAntigravityRetryV21,undefined);});
await test('restart after disable creates only a fresh task',()=>{const f=fixture();f.install();f.stop();assert.equal(f.install(),'installed');assert.equal(f.observers.filter(o=>!o.disconnected).length,1);});
await test('legacy unremovable workers require client reload rather than stacking',()=>{for(const key of ['__aiToolManagerAntigravityDomRetryClickerV20','__aiToolManagerAntigravityTrafficRetryShieldV18']){const f=fixture();f.ctx.window[key]={};assert.equal(f.install(),'legacy-reload-required');assert.equal(f.timers.size,0);assert.equal(f.observers.length,0);}});
await test('DOM errors do not escape the retry task',()=>{const f=fixture();f.ctx.document.querySelectorAll=()=>[f.button('Retry',{click(){throw Error('removed');}})];f.install();assert.doesNotThrow(()=>f.tick());});
// Execute the real App clear handler with injected UI callbacks, rather than duplicating its logic.
function laneFixture({keep=false,success=true,busy=null}={}){
 const start=source.indexOf('  const clearCodexLane = async');const end=source.indexOf('  const toggleOrchestration',start);assert.ok(start>=0&&end>start);
 const js=ts.transpileModule(source.slice(start,end)+'\nglobalThis.run = clearCodexLane;', {compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.None}}).outputText;
 const calls=[];const ctx=vm.createContext({busy,hybridApi:keep?'peer-api':'',hybridAccount:keep?'peer-account':'',apiProfiles:keep?[{id:'peer-api'}]:[],accountProfiles:keep?[{id:'peer-account'}]:[],initializedRoute:{current:true},
  async switchProfile(p,preserve){calls.push(['switch',p.id,preserve]);return success;},async runNativeMaintenance(...args){calls.push(['clear',...args]);return success;},setHybridAccount(id){calls.push(['account',id]);},setHybridApi(id){calls.push(['api',id]);}});
 vm.runInContext(js,ctx);return {calls,run:ctx.run,ctx};
}
await test('failed peer-route switch does not clear selected lane',async()=>{for(const lane of ['account','api']){const f=laneFixture({keep:true,success:false});await f.run(lane);assert.equal(f.calls.length,1);assert.equal(f.calls[0][0],'switch');}});
await test('successful peer switch clears only requested lane without deleting last-login files',async()=>{const f=laneFixture({keep:true});await f.run('account');assert.deepEqual(f.calls,[['switch','peer-api',false],['account','']]);});
await test('failed native clear keeps UI selections and route marker',async()=>{const f=laneFixture({success:false});await f.run('api');assert.equal(f.calls.length,1);assert.equal(f.calls[0][0],'clear');assert.equal(f.ctx.initializedRoute.current,true);});
await test('successful native clear clears only requested lane',async()=>{const f=laneFixture();await f.run('api');assert.equal(f.calls[1][0],'api');assert.equal(f.calls[1][1],'');assert.equal(f.ctx.initializedRoute.current,false);});
await test('busy UI cannot start another clear operation',async()=>{const f=laneFixture({busy:'another-job'});await f.run('account');assert.equal(f.calls.length,0);});
await test('visible maintenance and account creation paths are native',()=>{
 for(const command of ['clear_current_login','import_claude_live_settings','reset_antigravity_login','toggle_antigravity_popup_suppressor','begin_antigravity_login'])assert.ok(source.includes(`"${command}"`) || readFileSync(path.join(root,'src-tauri/src/lib.rs'),'utf8').includes(command));
 assert.ok(!source.includes('runLegacyAndRefresh'));assert.ok(!source.includes('legacy_tool_action'));assert.ok(!source.includes('stop_current_task'));assert.ok(source.includes('createAntigravityAccount()'));
 const lib=readFileSync(path.join(root,'src-tauri/src/lib.rs'),'utf8');assert.ok(!lib.includes('legacy_bridge'));assert.ok(!lib.includes('CCA_PYTHON'));assert.ok(!lib.includes('ANTIGRAVITY_POPUP_PROCESS'));
});
console.log(`Native maintenance/UI/script checks: ${passed} passed, 0 failed`);
