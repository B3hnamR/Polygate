// Read-only retirement checks. Never run either binary or a packaging recipe.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const cwd = fileURLToPath(new URL('../', import.meta.url))
const metadata = JSON.parse(execFileSync('cargo', [
  'metadata', '--offline', '--locked', '--no-deps', '--format-version', '1',
  '--manifest-path', 'native/Cargo.toml'
], { cwd, encoding: 'utf8' }))
const pkg = metadata.packages.find(p => p.name === 'polygate-v2')
assert.ok(pkg)
assert.ok(!('legacy-worker' in pkg.features))
assert.ok(pkg.targets.some(t => t.name === 'polygate-v2' && t.kind.includes('bin')))
for (const target of pkg.targets) {
  if (target.crate_types.includes('cdylib')) {
    assert.deepEqual(target.kind, ['example'], 'DLL must be an explicit test fixture')
  }
}
for (const file of [
  'run.ps1', 'scripts/preview.ps1', 'scripts/check-preview-inputs.ps1',
  'scripts/build-native-linux.sh', 'native/src/gateway/mod.rs', 'native/src/desktop/mod.rs',
  'native/src/cli/mod.rs'
]) {
  const source = readFileSync(new URL('../' + file, import.meta.url), 'utf8')
  assert.doesNotMatch(source,
    /POLYGATE_NATIVE_ONLY|IncludeLegacyWorker|legacy[-_]worker|polygate_vault|backend[\\/](?:main|v2-worker)\.ts|runtime[\\/]bun/i, file)
}
console.log('Native gateway entry points and optional DLL target verified.')
