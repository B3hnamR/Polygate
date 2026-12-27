// Explicit browser checks only. The Rust debug host owns the disposable profile.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'

export function startFixture(token) {
  const name = process.platform === 'win32' ? 'polygate-v2.exe' : 'polygate-v2'
  const exe = fileURLToPath(new URL('../native/target/debug/' + name, import.meta.url))
  const child = spawn(exe, ['--fixture'], {
    env: { ...process.env, V2_TEST_TOKEN: token },
    windowsHide: true, stdio: ['pipe', 'pipe', 'inherit']
  })
  return new Promise((resolve, reject) => {
    let output = ''
    const timer = setTimeout(() => {
      child.kill()
      fail(new Error('Native fixture startup timed out'))
    }, 30000)
    function fail(error) {
      clearTimeout(timer)
      reject(error)
    }
    child.once('error', fail)
    child.once('exit', () => fail(new Error('Native fixture exited before readiness')))
    child.stdout.on('data', data => {
      output += data
      if (!output.includes('"polygateReady":true,"port":14318}')) return
      clearTimeout(timer)
      child.stdout.removeAllListeners('data')
      resolve({ port: 14318, child })
    })
  })
}

export async function stopFixture(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return
  await new Promise(resolve => {
    const timer = setTimeout(() => child.kill(), 8000)
    child.once('exit', () => { clearTimeout(timer); resolve() })
    child.stdin.end()
  })
}
