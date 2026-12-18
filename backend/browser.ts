import { spawn } from 'node:child_process';
import { existsSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { logEvent } from './logbook';
import { GatewayError } from './queue';
import { redactError } from './state';
import { findBunExecutable } from './providers/zai/captcha';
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

export function browserStatus() {
  const executable = findChromiumExecutable();
  const cli = findPlaywrightCli();
  return { available: Boolean(executable), executable, installDir: browserInstallDir(), canInstall: Boolean(cli), install: installStatus() };
}

function findPlaywrightCli(): string {
  const roots = [
    resolve(process.cwd(), 'node_modules', 'playwright-core', 'cli.js'),
    resolve(dirname(import.meta.dir), 'node_modules', 'playwright-core', 'cli.js'),
    ...(typeof (process as any).resourcesPath === 'string'
      ? [join((process as any).resourcesPath, 'playwright', 'cli.js')]
      : []),
    resolve(import.meta.dir, 'playwright', 'cli.js'),
  ];
  for (const candidate of roots) if (existsSync(candidate)) return candidate;
  return '';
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
  try {
    const cli = findPlaywrightCli();
    if (!cli) throw new Error('The Playwright installer is not available in this build.');
    const dir = browserInstallDir();
    const args = [cli, 'install', ...(force ? ['--force'] : []), 'chromium'];
    const output = await new Promise<string>((resolvePromise, reject) => {
      const child = spawn(findBunExecutable(), args, {
        env: { ...process.env, PLAYWRIGHT_BROWSERS_PATH: dir },
        windowsHide: true,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      let stdout = '', stderr = '';
      child.stdout.on('data', chunk => { stdout = (stdout + chunk).slice(-200_000); });
      child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-20_000); });
      const timer = setTimeout(() => { child.kill(); reject(new Error('Chromium download timed out')); }, 600_000);
      child.once('error', err => { clearTimeout(timer); reject(err); });
      child.once('close', code => {
        clearTimeout(timer);
        if (code === 0) resolvePromise(stdout);
        else reject(new Error(stderr || `Playwright installer exited with code ${code}`));
      });
    });
    if (!hasRunnablePlaywrightChromium(dir) && !findChromiumExecutable()) {
      throw new Error('Chromium was downloaded but no runnable browser was found.');
    }
    installJob.ok = true;
    installJob.output = redactError(output.trim(), 4000);
    logEvent('info', 'browser', `Chromium ready at ${findChromiumExecutable() || dir}`);
  } catch (e: any) {
    installJob.ok = false;
    installJob.error = redactError(String(e?.message || e), 1500);
    logEvent('warn', 'browser', `Chromium install failed: ${installJob.error}`);
  } finally {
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

export const __browserTest = { chromiumInDir, revisionOf, findPlaywrightCli };
