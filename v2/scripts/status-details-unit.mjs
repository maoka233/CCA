import assert from "node:assert/strict";
import fs from "node:fs";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const root = new URL("../", import.meta.url);
const compile = (file) => ts.transpileModule(fs.readFileSync(new URL(file, root), "utf8"), {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
}).outputText;
const dataModule = (source) => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const state = dataModule(compile("src/ui-state.ts"));
const helpers = await import(dataModule(compile("src/service-status.ts").replace('"./ui-state"', JSON.stringify(state))));
const { friendlyMessage, runtimeLine, runtimeStatusLabel, shortDetail } = helpers;
const checks = [];
function test(name, fn) { fn(); checks.push(name); }
const base = { service: "antigravity", health: "healthy", persisted: { account_profile: "saved" },
  runtime: { running: true, verified: true, reload_required: false, identity: { email: "user@example.test" } } };

test("Claude shared suffix never becomes Codex", () => {
  const text = friendlyMessage("Claude settings applied; runtime adoption remains unverified", "claude");
  assert.match(text, /Claude/); assert.doesNotMatch(text, /Codex/);
});
test("Codex route still has correct title", () => assert.match(friendlyMessage("Codex API route applied; runtime adoption remains unverified", "codex"), /Codex/));
test("shared suffix uses explicit source service", () => assert.match(friendlyMessage("runtime adoption remains unverified", "claude"), /Claude/));
test("unknown source never defaults to Codex", () => assert.doesNotMatch(friendlyMessage("runtime adoption remains unverified"), /Codex/));
test("unrelated errors are not swallowed", () => assert.equal(friendlyMessage("HTTP 401: rejected", "claude"), "HTTP 401: rejected"));
test("external running client is confirmed", () => assert.match(shortDetail(base), /运行账号与磁盘配置一致/));
test("runtime line contains independently observed identity", () => assert.match(runtimeLine(base), /user@example\.test/));
test("offline state does not say waiting for confirmation", () => {
  const stopped = { ...base, runtime: { ...base.runtime, running: false, verified: false } };
  assert.equal(runtimeStatusLabel(stopped), "未运行");
  assert.doesNotMatch(runtimeLine(stopped), /待确认|user@example/);
});
test("unknown identity is not treated as reload required", () => {
  const pending = { ...base, runtime: { running: true, verified: false, reload_required: false } };
  assert.match(runtimeStatusLabel(pending), /运行中/); assert.doesNotMatch(runtimeStatusLabel(pending), /重载/);
});
test("actual mismatch requests reload", () => assert.match(runtimeStatusLabel({ ...base, runtime: { ...base.runtime, verified: false, reload_required: true } }), /配置不一致，需重载/));
test("normal quota color follows green semantic token", () => {
  const css = fs.readFileSync(new URL("src/design-system.css", root), "utf8");
  assert.match(css, /\.quotaTrack i \{[^}]*background: var\(--green\)/);
  assert.match(css, /\.quotaTrack i\.warning \{[^}]*var\(--amber\)/);
  assert.match(css, /\.quotaTrack i\.error \{[^}]*var\(--red\)/);
});
test("Codex awaiting runtime verification is not a confirmed mismatch", () => {
  const pending = { service: "codex", health: "healthy", persisted: {api_profile:"test-api"}, runtime: {running:true,verified:false,reload_required:false} };
  assert.match(runtimeStatusLabel(pending), /运行态待确认/);
  assert.doesNotMatch(runtimeStatusLabel(pending), /需重载|状态不一致/);
  assert.match(shortDetail(pending), /不代表配置不一致/);
});
test("Codex badge distinguishes unverified runtime from known configuration review", () => {
  const source=fs.readFileSync(new URL("src/App.tsx",root),"utf8");
  assert.ok(source.includes('"● 运行态待确认"'));
  assert.ok(source.includes('"⚠ 配置待核对"'));
  assert.ok(!source.includes('"⚠ 客户端状态不一致"'));
});
const output = new URL("../../docs/screenshots/status-details/ui-unit.json", import.meta.url);
fs.mkdirSync(new URL("./", output), { recursive: true });
fs.writeFileSync(fileURLToPath(output), JSON.stringify({ ok: true, count: checks.length, checks }, null, 2));
console.log(JSON.stringify({ ok: true, count: checks.length, checks }, null, 2));
