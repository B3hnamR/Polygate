import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { logEvent } from './logbook';
import { GatewayError } from './queue';
import { redactError } from './state';
import {
  defaultPlaywrightBrowsersDir, findBundledPlaywrightBrowsersDir, hasRunnablePlaywrightChromium,
  playwrightBrowsersDir, writablePlaywrightBrowsersDir,
} from './providers/zai/doctor';

const CHROMIUM_EXES = process.platform === 'win32'
  ? ['chrome-win64/chrome.exe', 'chrome-win/chrome.exe']
  : process.platform === 'darwin'
    ? ['chrome-mac/Chromium.app/Contents/MacOS/Chromium', 'chrome-mac-arm64/Chromium.app/Contents/MacOS/Chromium']
    : ['chrome-linux/chrome', 'chrome-linux64/chrome'];

function revisionOf(name: string): number {
  const m = /^chromium-(\d+)$/.exec(name);
  return m ? Number(m[1]) : -1;
}

function chromiumInDir(dir: string): string {
  let names: string[];
  try { names = readdirSync(dir); } catch { return ''; }
  const builds = names.filter(name => revisionOf(name) >= 0).sort((a, b) => revisionOf(b) - revisionOf(a));
  for (const build of builds) {
    for (const rel of CHROMIUM_EXES) {
      const exe = join(dir, build, rel);
      if (existsSync(exe)) return exe;
    }
  }
  return '';
}

export function browserInstallDir(): string {
  return (process.env.PLAYWRIGHT_BROWSERS_PATH || '').trim() || writablePlaywrightBrowsersDir();
}

export function findChromiumExecutable(): string {
  const candidates = [
    browserInstallDir(),
    playwrightBrowsersDir(),
    findBundledPlaywrightBrowsersDir(),
    defaultPlaywrightBrowsersDir(),
  ].filter(Boolean);
  for (const dir of new Set(candidates)) {
    const exe = chromiumInDir(dir);
    if (exe) return exe;
  }
  return '';
}

const DEFAULT_CHROMIUM_REVISION = '1248';
const DEFAULT_CHROMIUM_VERSION = '156.0.8078.4';

export type ChromiumSpec = {
  revision: string;
  version: string;
  platform: 'win64' | 'linux64' | 'mac-x64' | 'mac-arm64';
  url: string;
  executableRel: string;
};

export function resolveChromiumSpec(manifestPath?: string): ChromiumSpec {
  let revision = DEFAULT_CHROMIUM_REVISION;
  let version = DEFAULT_CHROMIUM_VERSION;
  const candidate = manifestPath || resolve(process.cwd(), 'node_modules', 'playwright-core', 'browsers.json');
  if (candidate && existsSync(candidate)) {
    try {
      const parsed = JSON.parse(readFileSync(candidate, 'utf8'));
      const entry = Array.isArray(parsed?.browsers) ? parsed.browsers.find((b: any) => b?.name === 'chromium') : undefined;
      if (entry && /^\d+$/.test(String(entry.revision || '')) && /^\d+(?:\.\d+)+$/.test(String(entry.browserVersion || ''))) {
        revision = String(entry.revision);
        version = String(entry.browserVersion);
      }
    } catch { /* fall back to pinned revision */ }
  }
  const platform: ChromiumSpec['platform'] =
    process.platform === 'win32' ? 'win64'
      : process.platform === 'darwin' ? (process.arch === 'arm64' ? 'mac-arm64' : 'mac-x64')
        : 'linux64';
  const executableRel =
    platform === 'win64' ? 'chrome-win64/chrome.exe'
      : platform === 'linux64' ? 'chrome-linux64/chrome'
        : `chrome-${platform}/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;
  return {
    revision,
    version,
    platform,
    url: `https://storage.googleapis.com/chrome-for-testing-public/${version}/${platform}/chrome-${platform}.zip`,
    executableRel,
  };
}

export function browserStatus() {
  const executable = findChromiumExecutable();
  return { available: Boolean(executable), executable, installDir: browserInstallDir(), canInstall: true, install: installStatus() };
}

function extractArchive(zipPath: string, targetDir: string): Promise<string> {
  return new Promise((resolvePromise, reject) => {
    const child = spawn('tar', ['-xf', zipPath, '-C', targetDir], {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '', stderr = '';
    child.stdout.on('data', chunk => { stdout = (stdout + chunk).slice(-20_000); });
    child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-20_000); });
    const timer = setTimeout(() => { child.kill(); reject(new Error('Chromium extraction timed out')); }, 180_000);
    child.once('error', err => { clearTimeout(timer); reject(err); });
    child.once('close', code => {
      clearTimeout(timer);
      if (code === 0) resolvePromise(stdout);
      else reject(new Error(stderr || `tar exited with code ${code}`));
    });
  });
}

export type BrowserInstallJob = {
  running: boolean;
  ok: boolean;
  output: string;
  error: string;
  startedAt: number;
  finishedAt: number;
};

let installJob: BrowserInstallJob = { running: false, ok: false, output: '', error: '', startedAt: 0, finishedAt: 0 };

export function installStatus(): BrowserInstallJob { return { ...installJob }; }

export async function installChromium(force = false): Promise<BrowserInstallJob> {
  if (installJob.running) return installStatus();
  installJob = { running: true, ok: false, output: '', error: '', startedAt: Date.now(), finishedAt: 0 };
  const tempZip = join(tmpdir(), `polygate-chromium-${Date.now()}.zip`);
  try {
    const spec = resolveChromiumSpec(
      resolve(dirname(import.meta.dir), 'node_modules', 'playwright-core', 'browsers.json'),
    );
    const dir = browserInstallDir();
    const targetDir = join(dir, `chromium-${spec.revision}`);
    const exePath = join(targetDir, spec.executableRel);
    if (!force && existsSync(exePath)) {
      installJob.ok = true;
      installJob.output = `Chromium ${spec.version} already installed at ${exePath}`;
      return installStatus();
    }
    mkdirSync(targetDir, { recursive: true });
    const resp = await fetch(spec.url, { signal: AbortSignal.timeout(600_000) });
    if (!resp.ok) throw new Error(`Chromium download answered HTTP ${resp.status}`);
    const bytes = new Uint8Array(await resp.arrayBuffer());
    writeFileSync(tempZip, bytes);
    await extractArchive(tempZip, targetDir);
    if (!existsSync(exePath) && !hasRunnablePlaywrightChromium(dir) && !findChromiumExecutable()) {
      throw new Error('Chromium was downloaded but no runnable browser was found.');
    }
    installJob.ok = true;
    installJob.output = `Installed Chromium ${spec.version} (${spec.platform}) to ${targetDir}`;
    logEvent('info', 'browser', `Chromium ready at ${findChromiumExecutable() || exePath}`);
  } catch (e: any) {
    installJob.ok = false;
    installJob.error = redactError(String(e?.message || e), 1500);
    logEvent('warn', 'browser', `Chromium install failed: ${installJob.error}`);
  } finally {
    try { rmSync(tempZip, { force: true }); } catch { /* ignore */ }
    installJob.running = false;
    installJob.finishedAt = Date.now();
  }
  return installStatus();
}

export function requireChromium(): string {
  const exe = findChromiumExecutable();
  if (!exe) throw new GatewayError('Chromium is not installed. Use Install Chromium first.', 409, 'browser_missing');
  return exe;
}

// playwright-core is resolved at run time (never bundled into gateway.js): the source checkout uses
// node_modules, the packaged app ships the same files under resources/playwright.
export async function loadChromium(): Promise<any> {
  const roots = [
    resolve(process.cwd(), 'node_modules', 'playwright-core'),
    resolve(dirname(import.meta.dir), 'node_modules', 'playwright-core'),
    ...(typeof (process as any).resourcesPath === 'string' ? [join((process as any).resourcesPath, 'playwright')] : []),
    resolve(import.meta.dir, 'playwright'),
  ];
  for (const root of roots) {
    const entry = join(root, 'index.mjs');
    if (!existsSync(entry)) continue;
    try {
      const mod = await import(entry);
      if (mod?.chromium?.launchPersistentContext) return mod.chromium;
    } catch { /* try the next root */ }
  }
  throw new GatewayError('The Playwright browser driver is not available in this build.', 500, 'browser_driver_missing');
}

export const __browserTest = { chromiumInDir, revisionOf, resolveChromiumSpec };
