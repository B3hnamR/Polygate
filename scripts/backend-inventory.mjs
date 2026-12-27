import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

const root = fileURLToPath(new URL('../', import.meta.url))
// Inspect resolved compiler inputs, including type-only and indirect imports.
const config = ts.getParsedCommandLineOfConfigFile(root + 'tsconfig.dashboard.json', {}, ts.sys)
if (config.errors.length) throw Error(config.errors.map(e => e.messageText).join('\n'))
const program = ts.createProgram(config.fileNames, config.options)
const actual = program.getSourceFiles().map(f => f.fileName.replaceAll('\\', '/'))
const retired = actual.filter(f => f.startsWith(root.replaceAll('\\', '/') + 'backend/'))
const tracked = execFileSync('git', ['ls-files', '-z', '--', 'backend'], {
  cwd: root, encoding: 'utf8',
}).split('\0').filter(Boolean)
if (tracked.length || retired.length) {
  throw Error('Legacy backend files detected: ' + [...new Set([...tracked, ...retired])].join(', '))
}
console.log('No tracked legacy backend files or dashboard dependencies.')
