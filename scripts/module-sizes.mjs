// Advisory inventory of tracked first-party runtime sources in the working tree.
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const cwd = fileURLToPath(new URL('../', import.meta.url))
const files = execFileSync('git', ['ls-files', '-z', '--', 'native/src', 'backend', 'src'], {
  cwd, encoding: 'utf8',
}).split('\0')

for (const area of ['native/src', 'backend', 'src']) {
  const rows = files
    .filter(file => file.startsWith(area + '/') && /\.(rs|sql|[jt]sx?|css)$/.test(file))
    .map(file => {
      const source = readFileSync(new URL('../' + file, import.meta.url), 'utf8')
      return { file, lines: source.trimEnd().split('\n').length }
    })
    .sort((a, b) => b.lines - a.lines)
  console.log(area, rows.length, 'files,', rows.filter(r => r.lines > 1000).length, 'over 1,000 lines')
  for (const { file, lines } of rows.slice(0, 5)) console.log(String(lines).padStart(6), file)
}
