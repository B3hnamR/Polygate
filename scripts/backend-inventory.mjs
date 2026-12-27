// Trace literal imports, including type-only and dynamic references. Review other
// entry points manually before deleting anything. No application modules execute.
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { posix as path } from 'node:path'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

const root = fileURLToPath(new URL('../', import.meta.url))
const files = new Set(execFileSync('git', ['ls-files', '-z', '--', 'src', 'backend', 'shared', 'scripts', 'tests', 'desktop'], {
  cwd: root, encoding: 'utf8',
}).split('\0').filter(f => /\.(?:[cm]?[jt]sx?|json)$/.test(f)))
const edges = new Map()
const computed = new Set()
function imports(file, runtime) {
  const key = runtime ? "js:" + file : file
  if (edges.has(key)) return edges.get(key)
  const refs = new Set()
  edges.set(key, refs)
  if (file.endsWith('.json')) return refs
  let code = readFileSync(root + file, 'utf8')
  if (runtime && /\.tsx?$/.test(file)) {
    if (file.endsWith('.d.ts')) return refs
    code = ts.transpileModule(code, {
      fileName: file,
      compilerOptions: { target: ts.ScriptTarget.ESNext, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX },
    }).outputText
  }
  const source = ts.createSourceFile(file, code, ts.ScriptTarget.Latest)
  function resolve(node) {
    if (!node || !ts.isStringLiteralLike(node)) {
      computed.add(file)
      return
    }
    if (!node.text.startsWith('.')) return
    const base = path.join(path.dirname(file), node.text)
    const candidates = [base, base.replace(/\.js$/, '.ts'), ...['.ts', '.tsx', '.js', '.mjs', '.json', '/index.ts', '/index.tsx'].map(ext => base + ext)]
    const target = candidates.find(name => files.has(name))
    if (target) refs.add(target)
    else if (base.startsWith('backend/')) throw Error(`Unresolved import from ${file}: ${node.text}`)
  }
  function visit(node) {
    if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier) resolve(node.moduleSpecifier)
    if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) resolve(node.argument.literal)
    if (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
      (ts.isIdentifier(node.expression) && node.expression.text === 'require'))) resolve(node.arguments[0])
    ts.forEachChild(node, visit)
  }
  visit(source)
  return refs
}

const backend = [...files].filter(f => f.startsWith('backend/'))
const roots = {
  dashboard: ['src/'],
  types: ['src/'],
  worker: ['backend/v2-worker.ts'],
  linux: ['backend/main.ts', 'backend/manage.ts'],
  checks: ['scripts/', 'tests/'],
}
const usage = new Map(backend.map(f => [f, []]))
for (const [label, entries] of Object.entries(roots)) {
  const seen = new Set()
  function trace(file) {
    if (seen.has(file)) return
    seen.add(file)
    if (label !== 'types' || !usage.get(file)?.includes('dashboard')) usage.get(file)?.push(label)
    for (const ref of imports(file, label === 'dashboard')) trace(ref)
  }
  for (const file of files) if (entries.some(e => e.endsWith('/') ? file.startsWith(e) : file === e)) trace(file)
}
const totals = new Map()
for (const [file, groups] of usage) {
  const summary = groups.join(',') || 'review'
  totals.set(summary, (totals.get(summary) ?? 0) + 1)
  if (process.argv.includes('--list') || !groups.length) console.log(file, summary)
}
console.log(backend.length, 'tracked backend files', Object.fromEntries(totals))
for (const file of computed) console.log('Computed import, check manually:', file)
