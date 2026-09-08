// Development-only regression checks for the actual TypeScript login controller.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, copyFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
const root = resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = mkdtempSync(join(tmpdir(), 'cca-native-ui-flow-'));
let count = 0;
try {
  execFileSync(process.execPath, [join(root, 'node_modules/typescript/bin/tsc'), join(root, 'src/codex-login-flow.ts'), '--target', 'ES2022', '--module', 'ES2022', '--lib', 'ES2022,DOM', '--skipLibCheck', '--strict', '--outDir', temporary], { stdio: 'pipe' });
  copyFileSync(join(temporary, 'codex-login-flow.js'), join(temporary, 'codex-login-flow.mjs'));
  const { runCodexLogin, CodexLoginFlowError } = await import(pathToFileURL(join(temporary, 'codex-login-flow.mjs')).href);
  const status = (state, extra = {}) => ({ session_id: 'synthetic-session', state, message: state, ...extra });
  const profile = { id: 'native-account', name: 'Synthetic account' };
  const recovery = { provider_rows_changed: 1, rollout_files_changed: 1, missing_rollout_files: 0, user_event_rows_changed: 1, project_assignments_added: 1, project_roots_added: 1, warnings: [] };
  async function test(name, fn) { await fn(); ++count; console.log(`PASS ${name}`); }
  function mock(sequence, overrides = {}) {
    const calls = [];
    const invoke = async (command, args) => {
      calls.push({ command, args });
      if (overrides[command]) return overrides[command](args);
      if (command === 'begin_codex_login') return status('waiting');
      if (command === 'poll_codex_login') { assert.ok(sequence.length); return sequence.shift(); }
      if (command === 'cancel_codex_login') return status('cancelling');
      if (command === 'activate_new_codex_account') return { conversations: recovery };
      throw new Error(`Unexpected command ${command}`);
    };
    return { calls, invoke };
  }
  const options = invoke => ({ invoke, apiId: 'existing-api', signal: new AbortController().signal, pause: async () => {}, onStatus: () => {} });
  await test('native login preserves hybrid API and activates the exact saved ID', async () => {
    const m = mock([status('exchanging'), status('completed', { profile })]);
    const seen = []; const result = await runCodexLogin({ ...options(m.invoke), onStatus: s => seen.push(s.state) });
    assert.equal(result.activated, true); assert.equal(result.profile.id, profile.id); assert.deepEqual(result.conversations, recovery);
    assert.deepEqual(m.calls.at(-1), { command: 'activate_new_codex_account', args: { accountId: profile.id, apiId: 'existing-api' } });
    assert.deepEqual(seen, ['waiting', 'exchanging', 'completed', 'activating']);
    assert.ok(m.calls.every(c => !c.command.includes('legacy') && !c.command.includes('migrate')));
  });
  await test('already-cancelled request does not create a backend login', async () => {
    const m = mock([]); const controller = new AbortController(); controller.abort();
    assert.equal((await runCodexLogin({ ...options(m.invoke), signal: controller.signal })).cancelled, true); assert.equal(m.calls.length, 0);
  });
  await test('cancellation during begin is forwarded as soon as the session arrives', async () => {
    const controller = new AbortController(); const m = mock([status('cancelled')], { begin_codex_login: () => { controller.abort(); return status('waiting'); } });
    const result = await runCodexLogin({ ...options(m.invoke), signal: controller.signal });
    assert.equal(result.cancelled, true); assert.equal(result.activated, false); assert.ok(m.calls.some(c => c.command === 'cancel_codex_login')); assert.ok(!m.calls.some(c => c.command === 'activate_new_codex_account'));
  });
  await test('cancellation at credential commit preserves account but prevents activation', async () => {
    const controller = new AbortController(); const m = mock([status('completed', { profile })]);
    const result = await runCodexLogin({ ...options(m.invoke), signal: controller.signal, onStatus: s => { if (s.state === 'completed') controller.abort(); } });
    assert.equal(result.profile.id, profile.id); assert.equal(result.cancelled, true); assert.equal(result.activated, false); assert.ok(!m.calls.some(c => c.command === 'activate_new_codex_account'));
  });
  await test('server cancellation never switches the desktop', async () => {
    const m = mock([status('cancelled')]); const result = await runCodexLogin(options(m.invoke)); assert.equal(result.cancelled, true); assert.equal(result.profile, null); assert.ok(!m.calls.some(c => c.command === 'activate_new_codex_account'));
  });
  await test('authorization failure is not mistaken for a saved account', async () => {
    const m = mock([status('error', { message: 'synthetic rejected login' })]);
    await assert.rejects(runCodexLogin(options(m.invoke)), e => e instanceof CodexLoginFlowError && e.savedProfile === null && e.message.includes('rejected'));
    assert.ok(!m.calls.some(c => c.command === 'activate_new_codex_account'));
  });
  await test('activation failure keeps the successfully saved profile in the error', async () => {
    const m = mock([status('completed', { profile })], { activate_new_codex_account: () => { throw new Error('synthetic launch failure'); } });
    await assert.rejects(runCodexLogin(options(m.invoke)), e => e instanceof CodexLoginFlowError && e.savedProfile.id === profile.id && e.message.includes('launch failure'));
  });
  await test('missing terminal profile never activates a parsed or guessed ID', async () => {
    const m = mock([status('completed')]); await assert.rejects(runCodexLogin(options(m.invoke))); assert.ok(!m.calls.some(c => c.command === 'activate_new_codex_account'));
  });
  await test('polling failure requests cancellation before returning to the UI', async () => {
    const m = mock([], { poll_codex_login: () => { throw new Error('synthetic IPC error'); } });
    await assert.rejects(runCodexLogin(options(m.invoke))); assert.equal(m.calls.at(-1).command, 'cancel_codex_login');
  });
  await test('quota, Claude settings/capture and new Codex account UI paths have no Python bridge calls', async () => {
    const app = readFileSync(join(root, 'src/App.tsx'), 'utf8');
    for (const [start, end] of [['const captureClaudeAccount =', 'const cancelCodexLogin ='], ['const createCodexAccount =', 'const saveClaudeGlobalSettings ='], ['const saveClaudeGlobalSettings =', 'const clearCodexLane =']]) {
      const block = app.slice(app.indexOf(start), app.indexOf(end)); assert.ok(block.length > 50); assert.ok(!block.includes('legacy_tool_action')); assert.ok(!block.includes('runLegacyAndRefresh')); assert.ok(!block.includes('migrate_v1_profiles'));
    }
    const quota = app.slice(app.indexOf('const command = `${service}_quota`'), app.indexOf('const appendTechnicalLog ='));
    assert.ok(quota.length > 50); assert.ok(!quota.includes('legacy_tool_action'));
  });
  console.log(`Native UI flow: ${count} passed, 0 failed`);
} finally { rmSync(temporary, { recursive: true, force: true }); }
