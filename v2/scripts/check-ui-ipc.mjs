// Verify actual TypeScript invoke expressions against the Tauri registration list.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
const v2 = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const lib = fs.readFileSync(path.join(v2, 'src-tauri/src/lib.rs'), 'utf8');
const registered = new Set((lib.match(/generate_handler!\[([\s\S]*?)\]/)?.[1] || '').match(/\b[a-z_][a-z0-9_]*\b/g) || []);
const direct = new Set(), dynamic = [];
function literals(node) {
  if (ts.isStringLiteral(node)) return [node.text];
  if (ts.isConditionalExpression(node)) return [...literals(node.whenTrue), ...literals(node.whenFalse)];
  return [];
}
for (const file of fs.readdirSync(path.join(v2, 'src')).filter(file => /\.tsx?$/.test(file))) {
  const source = ts.createSourceFile(file, fs.readFileSync(path.join(v2, 'src', file), 'utf8'), ts.ScriptTarget.Latest, true);
  function visit(node) {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'invoke') {
      const commands = node.arguments[0] ? literals(node.arguments[0]) : [];
      commands.forEach(command => direct.add(command));
      if (!commands.length) dynamic.push({ file, expression: node.arguments[0]?.getText(source) });
    }
    ts.forEachChild(node, visit);
  }
  visit(source);
}
// The service-specific quota dispatch is intentionally dynamic and tested in the browser suite.
const missing = [...direct, 'antigravity_quota', 'codex_quota'].filter(command => !registered.has(command));
const report = { ok: !missing.length, direct_command_count: direct.size, direct_commands: [...direct].sort(), dynamic_calls: dynamic, missing, scope: 'Registration check only; behavior is covered by browser/native tests separately.' };
const out = path.join(v2, '../docs/screenshots/ui-coherence');
fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(path.join(out, 'ipc-contract-report.json'), JSON.stringify(report, null, 2));
console.log(JSON.stringify(report, null, 2));
if (missing.length) process.exitCode = 1;
