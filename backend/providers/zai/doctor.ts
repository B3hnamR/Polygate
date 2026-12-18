import { execFile } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, rmSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { promisify } from 'node:util';
import { logEvent } from '../../logbook';
import { persist, redactError, providerData } from '../../state';
import { findBunExecutable, findMintScript } from './captcha';
import { zaiState } from './pool';

const execFileAsync = promisify(execFile);

export type DoctorCheck = {
  id: string;
  label: string;
  ok: boolean;
  optional?: boolean;
  detail: string;
  fixHint?: string;
};

export type DoctorReport = {
  ok: boolean;
  platform: string;
  canRunLocal: boolean;
  pythonExe: string;
  genenvDir: string;
  generatorDir: string;
  requirementsPath: string;
  mailWorkerPath: string;
  mintScriptPath: string;
  displayMode: 'desktop' | 'xvfb' | 'headless';
  checks: DoctorCheck[];
  checkedAt: number;
};

export type RepairJob = {
  running: boolean;
  action: string;
  ok: boolean;
  output: string;
  error: string;
  startedAt: number;
  finishedAt: number;
};

let repairJob: RepairJob = {
  running: false,
  action: '',
  ok: false,
  output: '',
  error: '',
  startedAt: 0,
  finishedAt: 0,
};

export function genenvDir(): string {
  return join(providerData('zai'), 'genenv');
}

export function findBundledPythonExe(roots?: string[]): string {
  const candidates = roots || [
    resolve(resolve(import.meta.dir, '../..'), 'python'),
    resolve(process.cwd(), 'python'),
    ...(typeof (process as any).resourcesPath === 'string'
      ? [join((process as any).resourcesPath, 'python')]
      : []),
  ];
  const rel = process.platform === 'win32' ? 'python.exe' : join('bin', 'python3');
  for (const dir of candidates) {
    const exe = join(dir, rel);
    if (existsSync(exe)) return exe;
  }
  return '';
}

export function writablePlaywrightBrowsersDir(): string {
  return join(providerData('zai'), 'ms-playwright');
}

const PLAYWRIGHT_CHROME_EXES = new Set([
  'chrome.exe',
  'chrome',
  'headless_shell.exe',
  'headless_shell',
  'chrome-headless-shell.exe',
  'chrome-headless-shell',
  'chromium',
]);

function containsChromiumExe(dir: string, depth: number): boolean {
  if (depth > 3) return false;
  let entries: string[];
  try {
    entries = readdirSync(dir);
  } catch {
    return false;
  }
  for (const name of entries) {
    const full = join(dir, name);
    try {
      const st = statSync(full);
      if (st.isFile() && PLAYWRIGHT_CHROME_EXES.has(name.toLowerCase())) return true;
      if (st.isDirectory() && containsChromiumExe(full, depth + 1)) return true;
    } catch {
      /* ignore unreadable entry */
    }
  }
  return false;
}

export function hasRunnablePlaywrightChromium(dir: string): boolean {
  try {
    if (!existsSync(dir)) return false;
    return readdirSync(dir).some(name => /^chromium/i.test(name) && containsChromiumExe(join(dir, name), 0));
  } catch {
    return false;
  }
}

export function defaultPlaywrightBrowsersDir(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  home: string = homedir(),
): string {
  if (platform === 'win32') {
    const localAppData = (env.LOCALAPPDATA || '').trim() || join(home, 'AppData', 'Local');
    return join(localAppData, 'ms-playwright');
  }
  if (platform === 'darwin') {
    return join(home, 'Library', 'Caches', 'ms-playwright');
  }
  const cacheHome = (env.XDG_CACHE_HOME || '').trim() || join(home, '.cache');
  return join(cacheHome, 'ms-playwright');
}

export function hasAnyRunnablePlaywrightChromium(resolvedDir?: string): boolean {
  const candidates = [
    resolvedDir || playwrightBrowsersDir(),
    writablePlaywrightBrowsersDir(),
    findBundledPlaywrightBrowsersDir(),
    defaultPlaywrightBrowsersDir(),
  ].filter(Boolean);
  for (const dir of new Set(candidates)) {
    if (hasRunnablePlaywrightChromium(dir)) return true;
  }
  return false;
}

function hasPlaywrightChromium(dir: string): boolean {
  try {
    return existsSync(dir) && readdirSync(dir).some(name => /^chromium/i.test(name));
  } catch {
    return false;
  }
}

export function findBundledPlaywrightBrowsersDir(roots?: string[]): string {
  const candidates = roots || [
    resolve(resolve(import.meta.dir, '../..'), 'ms-playwright'),
    resolve(process.cwd(), 'ms-playwright'),
    ...(typeof (process as any).resourcesPath === 'string'
      ? [join((process as any).resourcesPath, 'ms-playwright')]
      : []),
  ];
  for (const dir of candidates) {
    if (hasPlaywrightChromium(dir)) return dir;
  }
  return '';
}

export function playwrightBrowsersDir(): string {
  const custom = (process.env.PLAYWRIGHT_BROWSERS_PATH || '').trim();
  if (custom) return custom;
  const writable = writablePlaywrightBrowsersDir();
  if (hasRunnablePlaywrightChromium(writable)) return writable;
  const bundled = findBundledPlaywrightBrowsersDir();
  if (bundled) return bundled;
  const osDefault = defaultPlaywrightBrowsersDir();
  if (process.platform === 'linux' && hasRunnablePlaywrightChromium(osDefault)) return osDefault;
  return process.platform === 'linux' ? writable : '';
}

export function playwrightEnv(base: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  const dir = playwrightBrowsersDir();
  return dir ? { ...base, PLAYWRIGHT_BROWSERS_PATH: dir } : base;
}

export function genenvPythonPath(base = genenvDir()): string {
  return process.platform === 'win32'
    ? join(base, 'Scripts', 'python.exe')
    : join(base, 'bin', 'python');
}

export function findGeneratorDir(): string {
  const custom = (zaiState().generator?.zcodeautoDir || '').trim();
  const candidates = [
    ...(custom ? [custom, join(custom, 'generator')] : []),
    resolve(resolve(import.meta.dir, '../..'), 'generator'),
    resolve(process.cwd(), 'generator'),
    resolve(dirname(resolve(import.meta.dir, '../..')), 'resources', 'generator'),
    resolve(process.cwd(), 'resources', 'generator'),
    ...(typeof (process as any).resourcesPath === 'string'
      ? [join((process as any).resourcesPath, 'generator')]
      : []),
  ];
  for (const dir of candidates) {
    if (existsSync(join(dir, 'main.py'))) return dir;
  }
  return '';
}

export function findMailWorkerDir(): string {
  const candidates = [
    resolve(resolve(import.meta.dir, '../..'), 'mail-worker'),
    resolve(process.cwd(), 'mail-worker'),
    resolve(dirname(resolve(import.meta.dir, '../..')), 'resources', 'mail-worker'),
    resolve(process.cwd(), 'resources', 'mail-worker'),
    ...(typeof (process as any).resourcesPath === 'string'
      ? [join((process as any).resourcesPath, 'mail-worker')]
      : []),
  ];
  for (const dir of candidates) {
    if (existsSync(join(dir, 'src', 'index.js'))) return dir;
  }
  return '';
}

async function execQuiet(
  cmd: string,
  args: string[],
  timeout = 8_000,
  env?: NodeJS.ProcessEnv,
): Promise<{ ok: boolean; stdout: string; stderr: string }> {
  try {
    const r = await execFileAsync(cmd, args, { timeout, maxBuffer: 512 * 1024, windowsHide: true, ...(env ? { env } : {}) });
    return { ok: true, stdout: (r.stdout || '').trim(), stderr: (r.stderr || '').trim() };
  } catch (e: any) {
    return {
      ok: false,
      stdout: String(e?.stdout || '').trim(),
      stderr: redactError(String(e?.stderr || e?.message || '')).trim(),
    };
  }
}

export async function resolvePythonExe(): Promise<string> {
  const configured = (zaiState().generator?.pythonExe || '').trim();
  if (configured && existsSync(configured)) return configured;

  const venvPy = genenvPythonPath();
  if (existsSync(venvPy)) {
    const probe = await execQuiet(venvPy, ['--version'], 4_000);
    if (probe.ok) return venvPy;
  }

  const bundledPy = findBundledPythonExe();
  if (bundledPy) return bundledPy;

  const candidates = process.platform === 'win32' ? ['python', 'py', 'python3'] : ['python3', 'python'];
  for (const cand of candidates) {
    const probe = await execQuiet(cand, ['--version'], 4_000);
    if (probe.ok) return cand;
  }
  return '';
}

export async function runDoctor(canRunLocal = true): Promise<DoctorReport> {
  const generatorDir = findGeneratorDir();
  const mailWorkerDir = findMailWorkerDir();
  const mintScript = findMintScript();
  const venvDir = genenvDir();
  const pythonExe = await resolvePythonExe();
  const checks: DoctorCheck[] = [];

  checks.push({
    id: 'generator_scripts',
    label: 'Z.ai Generator scripts',
    ok: Boolean(generatorDir),
    detail: generatorDir ? `Found at ${generatorDir}` : 'resources/generator/main.py not found',
  });

  checks.push({
    id: 'mail_worker',
    label: 'Cloudflare mail worker template',
    ok: Boolean(mailWorkerDir),
    detail: mailWorkerDir ? `Found at ${mailWorkerDir}` : 'resources/mail-worker/src/index.js not found',
  });

  const bunExe = findBunExecutable();
  const bunProbe = await execQuiet(bunExe, ['--version'], 4_000);
  const isBundledMint = Boolean(mintScript && mintScript.endsWith('.js'));
  const mintDepsOk = Boolean(mintScript && (isBundledMint || existsSync(join(dirname(mintScript), 'node_modules', 'happy-dom'))));
  checks.push({
    id: 'captcha_mint',
    label: 'Aliyun captcha-mint sidecar',
    ok: Boolean(mintScript && bunProbe.ok && mintDepsOk),
    optional: true,
    detail: !mintScript
      ? 'vendor/captcha-mint/mint.ts missing'
      : !bunProbe.ok
        ? `Bun runtime unavailable (${bunExe})`
        : !mintDepsOk
          ? 'vendor/captcha-mint/node_modules missing (run bun install in vendor/captcha-mint)'
          : `Ready (Bun ${bunProbe.stdout})`,
    fixHint: !mintDepsOk && mintScript ? 'cd vendor/captcha-mint && bun install' : undefined,
  });

  let pyVer = '';
  let depsOk = false;
  let chromiumOk = false;
  let missingPkgs: string[] = [];

  if (pythonExe) {
    const vp = await execQuiet(pythonExe, ['-c', 'import sys; print(f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}")'], 5_000);
    pyVer = vp.ok ? vp.stdout : '';
    const modCheck = await execQuiet(
      pythonExe,
      [
        '-c',
        'import importlib\nmods=["playwright","ddddocr","cv2","PIL","numpy","requests","urllib3","certifi","socks"]\nmiss=[]\nfor m in mods:\n try: importlib.import_module(m)\n except Exception: miss.append(m)\nprint(",".join(miss))',
      ],
      120_000
    );
    if (modCheck.ok) {
      missingPkgs = modCheck.stdout.split(/\r?\n/).at(-1)?.split(',').filter(Boolean) || [];
      depsOk = missingPkgs.length === 0;
    }
    if (!missingPkgs.includes('playwright')) {
      const bw = await execQuiet(
        pythonExe,
        [
          '-c',
          'from playwright.sync_api import sync_playwright\nwith sync_playwright() as p:\n b=p.chromium.launch(headless=True,timeout=15000)\n b.close()\n print("ready")',
        ],
        25_000,
        playwrightEnv()
      );
      chromiumOk = bw.ok && Boolean(bw.stdout);
    }
  }

  checks.push({
    id: 'python',
    label: 'Python runtime & venv',
    ok: Boolean(pythonExe && /^3\.(?:9|1[0-4])\./.test(pyVer)),
    detail: pythonExe ? `${pythonExe}${pyVer ? ` (Python ${pyVer})` : ''}` : 'Python 3 not found on PATH or genenv',
    fixHint: 'Install Python 3.9-3.14 or set the Python executable in Generator settings.',
  });

  checks.push({
    id: 'python_deps',
    label: 'Generator Python packages',
    ok: depsOk,
    detail: depsOk ? 'All nine AutoZCoder generator packages import successfully' : `Missing: ${missingPkgs.join(', ') || 'check failed'}`,
    fixHint: 'Click "Prepare Python environment" to install requirements into isolated genenv.',
  });

  checks.push({
    id: 'chromium',
    label: 'Playwright Chromium browser',
    ok: chromiumOk,
    detail: chromiumOk ? 'Playwright Chromium started and closed successfully' : 'Chromium is missing or cannot start',
    fixHint: 'Click "Install Chromium" to download Playwright Chromium for the generator.',
  });

  let displayMode: DoctorReport['displayMode'] = process.platform === 'win32' ? 'desktop' : 'headless';
  if (process.platform === 'linux') {
    const hasDisplay = Boolean(process.env.DISPLAY || process.env.WAYLAND_DISPLAY);
    const xvfbProbe = await execQuiet('which', ['xvfb-run'], 3_000);
    if (hasDisplay) {
      displayMode = 'desktop';
      checks.push({ id: 'display', label: 'X11/Wayland display', ok: true, optional: true, detail: `DISPLAY=${process.env.DISPLAY || process.env.WAYLAND_DISPLAY}` });
    } else if (xvfbProbe.ok) {
      displayMode = 'xvfb';
      checks.push({ id: 'display', label: 'Virtual framebuffer (Xvfb)', ok: true, optional: true, detail: `Headless Linux server ready (${xvfbProbe.stdout})` });
    } else {
      displayMode = 'headless';
      checks.push({
        id: 'display',
        label: 'Headless Linux display / Xvfb',
        ok: false,
        detail: 'No DISPLAY or xvfb-run; install Xvfb for automatic captcha or provide a desktop display for manual captcha.',
      });
    }
  }

  return {
    ok: checks.filter(c => !c.optional).every(c => c.ok),
    platform: process.platform,
    canRunLocal,
    pythonExe,
    genenvDir: venvDir,
    generatorDir,
    requirementsPath: generatorDir ? join(generatorDir, 'requirements.txt') : '',
    mailWorkerPath: mailWorkerDir ? join(mailWorkerDir, 'src', 'index.js') : '',
    mintScriptPath: mintScript,
    displayMode,
    checks,
    checkedAt: Date.now(),
  };
}

export function repairStatus(): RepairJob {
  return { ...repairJob };
}

export function chromiumInstallArgs(force = false): string[] {
  return force ? ['-m', 'playwright', 'install', '--force', 'chromium'] : ['-m', 'playwright', 'install', 'chromium'];
}

export async function runEnvironmentRepair(action: 'venv' | 'deps' | 'chromium' | 'all' = 'all'): Promise<RepairJob> {
  if (repairJob.running) return repairStatus();

  repairJob = {
    running: true,
    action,
    ok: false,
    output: '',
    error: '',
    startedAt: Date.now(),
    finishedAt: 0,
  };

  try {
    const logs: string[] = [];
    const configuredPython = zaiState().generator?.pythonExe;
    const configuredValid = Boolean(configuredPython && existsSync(configuredPython));
    const bundledPy = findBundledPythonExe();
    const systemCandidates = process.platform === 'win32' ? ['python', 'py', 'python3'] : ['python3', 'python'];
    let systemPy = '';
    for (const cand of systemCandidates) {
      if ((await execQuiet(cand, ['--version'], 4_000)).ok) { systemPy = cand; break; }
    }
    const basePython = (configuredValid ? configuredPython! : '') || bundledPy || systemPy || systemCandidates[0];
    const venvDir = genenvDir();
    const venvPy = genenvPythonPath(venvDir);
    const generatorDir = findGeneratorDir();
    const reqPath = generatorDir ? join(generatorDir, 'requirements.txt') : '';

    if (existsSync(venvPy) && !(await execQuiet(venvPy, ['--version'], 4_000)).ok) {
      rmSync(venvDir, { recursive: true, force: true });
      logs.push(`Removed broken genenv at ${venvDir}`);
    }

    let bundledReady = false;
    if (bundledPy && !configuredValid && !existsSync(venvPy)) {
      const modProbe = await execQuiet(
        bundledPy,
        ['-c', 'import importlib\nfor m in ["playwright","ddddocr","cv2","PIL","numpy","requests","urllib3","certifi","socks"]: importlib.import_module(m)\nprint("ok")'],
        20_000
      );
      bundledReady = modProbe.ok && modProbe.stdout.includes('ok');
    }
    const useBundledDirectly = Boolean(bundledPy && !configuredValid && !existsSync(venvPy) && (bundledReady || !systemPy));

    if ((action === 'venv' || action === 'deps' || action === 'all') && !useBundledDirectly && !existsSync(venvPy)) {
      mkdirSync(dirname(venvDir), { recursive: true });
      const res = await execFileAsync(basePython, ['-m', 'venv', venvDir], { timeout: 120_000, windowsHide: true });
      logs.push(`Created isolated genenv at ${venvDir}`);
      if (res.stdout) logs.push(res.stdout.trim());
    }

    const targetPy = action === 'chromium'
      ? (await resolvePythonExe()) || basePython
      : (useBundledDirectly ? bundledPy : venvPy);
    if (action !== 'chromium' && !useBundledDirectly && !existsSync(venvPy)) throw new Error('Could not find the isolated Python environment after creating it');
    if (action === 'deps' || action === 'all') {
      if (useBundledDirectly && bundledReady) {
        logs.push('Bundled Python already includes all generator dependencies');
      } else {
        if (!reqPath || !existsSync(reqPath)) throw new Error('generator/requirements.txt not found');
        const pipRes = await execFileAsync(
          targetPy,
          ['-m', 'pip', 'install', '-r', reqPath],
          { timeout: 300_000, maxBuffer: 2 * 1024 * 1024, windowsHide: true }
        );
        logs.push('Installed generator Python dependencies');
        if (pipRes.stdout) logs.push(pipRes.stdout.slice(-1500));
      }
    }

    if (action === 'chromium' || action === 'all') {
      const bwDir = (process.env.PLAYWRIGHT_BROWSERS_PATH || '').trim() || writablePlaywrightBrowsersDir();
      mkdirSync(bwDir, { recursive: true });
      const pwEnv = { ...process.env, PLAYWRIGHT_BROWSERS_PATH: bwDir };
      const pwRes = await execFileAsync(
        targetPy,
        chromiumInstallArgs(false),
        { timeout: 300_000, maxBuffer: 2 * 1024 * 1024, windowsHide: true, env: pwEnv }
      );
      logs.push(`Installed Playwright Chromium to ${bwDir}`);
      if (pwRes.stdout) logs.push(pwRes.stdout.slice(-1500));
      const probeScript = 'from playwright.sync_api import sync_playwright\nwith sync_playwright() as p:\n b=p.chromium.launch(headless=True,timeout=15000)\n b.close()';
      let launched = await execQuiet(targetPy, ['-c', probeScript], 25_000, pwEnv);
      if (!launched.ok) {
        logs.push('Chromium is installed but failed to launch — reinstalling with --force…');
        const forceRes = await execFileAsync(
          targetPy,
          chromiumInstallArgs(true),
          { timeout: 300_000, maxBuffer: 2 * 1024 * 1024, windowsHide: true, env: pwEnv }
        );
        if (forceRes.stdout) logs.push(forceRes.stdout.slice(-1500));
        launched = await execQuiet(targetPy, ['-c', probeScript], 25_000, pwEnv);
      }
      if (!launched.ok) throw new Error('Chromium was installed but could not start. Check system libraries or security software.');
    }

    const generator = zaiState().generator;
    if ((action === 'deps' || action === 'all') && configuredPython && generator?.pythonExe === configuredPython && configuredPython !== targetPy) {
      // Use the isolated interpreter for subsequent checks and workers. Keep
      // automatic discovery when there is no explicit interpreter override.
      generator.pythonExe = targetPy;
      persist();
    }
    repairJob.ok = true;
    repairJob.output = redactError(logs.join('\n'), 4000);
    logEvent('info', 'zai-doctor', `Environment repair "${action}" succeeded`);
  } catch (e: any) {
    repairJob.ok = false;
    repairJob.error = redactError(String(e?.stderr || e?.message || e), 1500);
    logEvent('warn', 'zai-doctor', `Environment repair "${action}" failed: ${repairJob.error}`);
  } finally {
    repairJob.running = false;
    repairJob.finishedAt = Date.now();
  }
  return repairStatus();
}
