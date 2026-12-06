import { execFile } from 'node:child_process';
import { existsSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { promisify } from 'node:util';
import { logEvent } from './logbook';
import { redactError, stateDir } from './state';
import { findBunExecutable, findMintScript } from './zai-captcha';
import { zaiState } from './zai-pool';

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
  return join(stateDir, 'genenv');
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
    resolve(dirname(import.meta.dir), 'resources', 'generator'),
    resolve(process.cwd(), 'resources', 'generator'),
    join(import.meta.dir, 'generator'),
    join(process.cwd(), 'generator'),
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
    resolve(dirname(import.meta.dir), 'resources', 'mail-worker'),
    resolve(process.cwd(), 'resources', 'mail-worker'),
    join(import.meta.dir, 'mail-worker'),
    join(process.cwd(), 'mail-worker'),
    ...(typeof (process as any).resourcesPath === 'string'
      ? [join((process as any).resourcesPath, 'mail-worker')]
      : []),
  ];
  for (const dir of candidates) {
    if (existsSync(join(dir, 'src', 'index.js'))) return dir;
  }
  return '';
}

async function execQuiet(cmd: string, args: string[], timeout = 8_000): Promise<{ ok: boolean; stdout: string; stderr: string }> {
  try {
    const r = await execFileAsync(cmd, args, { timeout, maxBuffer: 512 * 1024, windowsHide: true });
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
  if (existsSync(venvPy)) return venvPy;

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
  const mintDepsOk = Boolean(
    mintScript && (mintScript.endsWith('.js') || existsSync(join(dirname(mintScript), 'node_modules', 'happy-dom')))
  );
  checks.push({
    id: 'captcha_mint',
    label: 'Aliyun captcha-mint sidecar',
    ok: Boolean(mintScript && bunProbe.ok && mintDepsOk),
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
        'import importlib.util; mods=["playwright","ddddocr","cv2","PIL","numpy","requests","urllib3","certifi","socks"]; miss=[m for m in mods if importlib.util.find_spec(m) is None]; print(",".join(miss))',
      ],
      6_000
    );
    if (modCheck.ok) {
      missingPkgs = modCheck.stdout ? modCheck.stdout.split(',').filter(Boolean) : [];
      depsOk = missingPkgs.length === 0;
    }
    if (!missingPkgs.includes('playwright')) {
      const bw = await execQuiet(
        pythonExe,
        [
          '-c',
          'import os; from playwright.sync_api import sync_playwright; p=sync_playwright().start(); exe=p.chromium.executable_path; p.stop(); print(exe if os.path.exists(exe) else "")',
        ],
        12_000
      );
      chromiumOk = bw.ok && Boolean(bw.stdout);
    }
  }

  checks.push({
    id: 'python',
    label: 'Python runtime & venv',
    ok: Boolean(pythonExe && pyVer),
    detail: pythonExe ? `${pythonExe}${pyVer ? ` (Python ${pyVer})` : ''}` : 'Python 3 not found on PATH or genenv',
    fixHint: 'Install Python 3.10+ or set custom Python executable path in Generator settings.',
  });

  checks.push({
    id: 'python_deps',
    label: 'Generator Python packages',
    ok: depsOk,
    detail: depsOk ? 'playwright, ddddocr, opencv-python, Pillow, numpy, requests, urllib3, certifi, PySocks installed' : `Missing: ${missingPkgs.join(', ') || 'check failed'}`,
    fixHint: 'Click "Prepare Python environment" to install requirements into isolated genenv.',
  });

  checks.push({
    id: 'chromium',
    label: 'Playwright Chromium browser',
    ok: chromiumOk,
    detail: chromiumOk ? 'Playwright Chromium binary present' : 'Chromium binary not installed',
    fixHint: 'Click "Install Chromium" to download Playwright Chromium for the generator.',
  });

  let displayMode: DoctorReport['displayMode'] = process.platform === 'win32' || process.platform === 'darwin' ? 'desktop' : 'headless';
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
        ok: true,
        optional: true,
        detail: 'No DISPLAY or xvfb-run; Chromium runs headless (install xvfb for virtual desktop mode).',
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
    const basePython = (await resolvePythonExe()) || (process.platform === 'win32' ? 'python' : 'python3');
    const venvDir = genenvDir();
    const venvPy = genenvPythonPath(venvDir);
    const generatorDir = findGeneratorDir();
    const reqPath = generatorDir ? join(generatorDir, 'requirements.txt') : '';

    if ((action === 'venv' || action === 'deps' || action === 'all') && !existsSync(venvPy)) {
      mkdirSync(dirname(venvDir), { recursive: true });
      const res = await execFileAsync(basePython, ['-m', 'venv', venvDir], { timeout: 120_000, windowsHide: true });
      logs.push(`Created isolated genenv at ${venvDir}`);
      if (res.stdout) logs.push(res.stdout.trim());
    }

    const targetPy = existsSync(venvPy) ? venvPy : basePython;
    if (action === 'deps' || action === 'all') {
      if (!reqPath || !existsSync(reqPath)) throw new Error('generator/requirements.txt not found');
      const pipRes = await execFileAsync(
        targetPy,
        ['-m', 'pip', 'install', '--upgrade', 'pip', '-r', reqPath],
        { timeout: 300_000, maxBuffer: 2 * 1024 * 1024, windowsHide: true }
      );
      logs.push('Installed generator Python dependencies');
      if (pipRes.stdout) logs.push(pipRes.stdout.slice(-1500));
    }

    if (action === 'chromium' || action === 'all') {
      const pwRes = await execFileAsync(
        targetPy,
        ['-m', 'playwright', 'install', 'chromium'],
        { timeout: 300_000, maxBuffer: 2 * 1024 * 1024, windowsHide: true }
      );
      logs.push('Installed Playwright Chromium');
      if (pwRes.stdout) logs.push(pwRes.stdout.slice(-1500));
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
