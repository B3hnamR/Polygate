import { createHash } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { gunzipSync } from 'node:zlib';
import { ENGINE_PACKAGES, ENGINE_VERSION } from '../backend/agent-engine';
import { IGNORE_PACKAGED, resourceManifest, verifyResources } from './build-desktop';

const PYTHON_VERSION = 'cpython-3.12.16+20261208';
const PYTHON_ARCHIVE_NAME = 'cpython-3.12.16+20261208-x86_64-pc-windows-msvc-install_only_stripped.tar.gz';
const PYTHON_ASSET = 'cpython-3.12.16%2B20261208-x86_64-pc-windows-msvc-install_only_stripped.tar.gz';
const PYTHON_URL = `https://github.com/astral-sh/python-build-standalone/releases/download/20261208/${PYTHON_ASSET}`;
const PYTHON_SHA_URL = 'https://github.com/astral-sh/python-build-standalone/releases/download/20261208/SHA256SUMS';
const PYTHON_SHA256 = '82436afd216d3c0b6475bca0a89303805e1f06078403daee00704f702759c7d8';
const REQUIRED_PY_MODULES = ['playwright', 'ddddocr', 'cv2', 'PIL', 'numpy', 'requests', 'urllib3', 'certifi', 'socks'];

const hashFile = (file: string) => createHash('sha256').update(readFileSync(file)).digest('hex');

function extractTarEntries(tgzBytes: Buffer, wanted: Record<string, string>, outDir: string): Map<string, Buffer> {
  const tar = gunzipSync(tgzBytes);
  const found = new Map<string, Buffer>();
  let offset = 0;
  let pax: Record<string, string> = {};
  while (offset + 512 <= tar.length) {
    const h = tar.subarray(offset, offset + 512);
    offset += 512;
    if (h.every(b => b === 0)) break;
    const text = (a: number, b: number) => h.subarray(a, b).toString('utf8').replace(/\0.*$/s, '');
    let size = parseInt(text(124, 136).trim() || '0', 8);
    const type = String.fromCharCode(h[156] || 48);
    const prefix = text(257, 263).startsWith('ustar') ? text(345, 500) : '';
    let name = prefix ? `${prefix}/${text(0, 100)}` : text(0, 100);
    if (type === 'x' || type === 'g') {
      const padded = Math.ceil(size / 512) * 512;
      const body = tar.subarray(offset, offset + size);
      offset += padded;
      if (type === 'x') {
        for (const line of body.toString('utf8').split('\n')) {
          const m = /^\d+ ([^=]+)=(.*)$/.exec(line);
          if (m && (m[1] === 'path' || m[1] === 'size')) pax[m[1]] = m[2];
        }
      }
      continue;
    }
    if (pax.path) name = pax.path;
    if (pax.size) size = Number(pax.size);
    pax = {};
    const padded = Math.ceil(size / 512) * 512;
    const body = tar.subarray(offset, offset + size);
    offset += padded;
    const destName = (type === '0' || type === '\0') ? wanted[name] : undefined;
    if (destName && !found.has(destName)) {
      const data = Buffer.from(body);
      writeFileSync(path.join(outDir, destName), data);
      found.set(destName, data);
    }
  }
  return found;
}

async function downloadCheckedAgent(agentDir: string) {
  const pkg = ENGINE_PACKAGES.x64;
  const exePath = path.join(agentDir, 'opencode.exe');
  const manifestPath = path.join(agentDir, 'manifest.json');
  if (existsSync(exePath) && existsSync(manifestPath)) {
    try {
      const m = JSON.parse(readFileSync(manifestPath, 'utf8'));
      if (m.version === ENGINE_VERSION && m.package === pkg.name && m.integrity === pkg.integrity && m.exeSha256 === hashFile(exePath)) {
        console.log(`[full] Reusing cached OpenCode ${ENGINE_VERSION} agent engine`);
        return;
      }
    } catch { /* re-download */ }
  }
  rmSync(agentDir, { recursive: true, force: true });
  mkdirSync(agentDir, { recursive: true });
  const url = `https://registry.npmjs.org/${pkg.name}/-/${pkg.name.split('/').pop()}-${ENGINE_VERSION}.tgz`;
  console.log(`[full] Downloading ${pkg.name}@${ENGINE_VERSION}...`);
  const resp = await fetch(url);
  if (!resp.ok) throw new Error(`Failed to download ${url}: ${resp.status}`);
  const bytes = Buffer.from(await resp.arrayBuffer());
  const actualIntegrity = 'sha512-' + createHash('sha512').update(bytes).digest('base64');
  if (actualIntegrity !== pkg.integrity) throw new Error(`Agent SHA-512 mismatch: expected ${pkg.integrity}, got ${actualIntegrity}`);
  const staging = path.join(path.dirname(agentDir), `.stage-${Date.now()}`);
  mkdirSync(staging, { recursive: true });
  try {
    const found = extractTarEntries(bytes, { 'package/bin/opencode.exe': 'opencode.exe', 'package/package.json': 'package.json' }, staging);
    const exe = found.get('opencode.exe');
    const meta = found.get('package.json');
    if (!exe || !meta) throw new Error('Agent archive did not contain opencode.exe and package.json');
    if (exe.subarray(0, 2).toString('latin1') !== 'MZ') throw new Error('Extracted opencode.exe is not a PE executable');
    const info = JSON.parse(meta.toString('utf8'));
    if (info.name !== pkg.name || info.version !== ENGINE_VERSION) throw new Error(`Unexpected agent package metadata: ${info.name}@${info.version}`);
    const exeSha256 = createHash('sha256').update(exe).digest('hex');
    writeFileSync(path.join(staging, 'opencode.exe'), exe);
    writeFileSync(path.join(staging, 'package.json'), meta);
    writeFileSync(path.join(staging, 'manifest.json'), JSON.stringify({
      version: ENGINE_VERSION,
      package: pkg.name,
      integrity: pkg.integrity,
      exeSha256,
      installedAt: Date.now(),
    }, null, 2));
    rmSync(agentDir, { recursive: true, force: true });
    mkdirSync(path.dirname(agentDir), { recursive: true });
    const fsRename = await import('node:fs');
    fsRename.renameSync(staging, agentDir);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

function prunePythonTree(dir: string) {
  for (const name of ['Lib/test', 'Lib/tkinter', 'tcl']) {
    const target = path.join(dir, name);
    if (existsSync(target)) rmSync(target, { recursive: true, force: true });
  }
  const walk = (cur: string) => {
    for (const entry of readdirSync(cur, { withFileTypes: true })) {
      const full = path.join(cur, entry.name);
      if (entry.isDirectory()) {
        if (entry.name === '__pycache__' || entry.name === 'tests') {
          // Keep onnxruntime/numpy/cv2 tests only? No, __pycache__ can always go; avoid removing package submodules named tests unless inside site-packages? Only remove __pycache__ and .pyc safely!
          if (entry.name === '__pycache__') {
            rmSync(full, { recursive: true, force: true });
            continue;
          }
        }
        walk(full);
      } else if (entry.isFile() && entry.name.endsWith('.pyc')) {
        rmSync(full, { force: true });
      }
    }
  };
  walk(dir);
}

function checkPythonModules(pythonExe: string) {
  const probe = Bun.spawnSync(
    [
      pythonExe,
      '-B',
      '-c',
      `import importlib\nfor m in ${JSON.stringify(REQUIRED_PY_MODULES)}:\n  importlib.import_module(m)\nprint('py-ok')`,
    ],
    { env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' }, stdout: 'pipe', stderr: 'pipe' }
  );
  if (probe.exitCode !== 0 || !probe.stdout.toString().includes('py-ok')) {
    throw new Error(`Bundled Python module verification failed:\n${probe.stderr.toString()}`);
  }
}

function checkPlaywrightChromium(pythonExe: string, browsersDir: string) {
  const probe = Bun.spawnSync(
    [
      pythonExe,
      '-B',
      '-c',
      'from playwright.sync_api import sync_playwright\nwith sync_playwright() as p:\n  b=p.chromium.launch(headless=True, timeout=20000)\n  b.close()\nprint("chromium-ok")',
    ],
    {
      env: { ...process.env, PLAYWRIGHT_BROWSERS_PATH: browsersDir, PYTHONDONTWRITEBYTECODE: '1' },
      stdout: 'pipe',
      stderr: 'pipe',
    }
  );
  if (probe.exitCode !== 0 || !probe.stdout.toString().includes('chromium-ok')) {
    throw new Error(`Bundled Chromium launch verification failed:\n${probe.stderr.toString()}`);
  }
}

async function preparePython(root: string, stageDir: string): Promise<string> {
  const pyDir = path.join(stageDir, 'python');
  const pythonExe = path.join(pyDir, 'python.exe');
  const stampFile = path.join(pyDir, '.polygate-python-ready.json');
  const reqPath = path.join(root, 'resources/generator/requirements.txt');
  const reqSha = hashFile(reqPath);
  if (existsSync(pythonExe) && existsSync(stampFile)) {
    try {
      const stamp = JSON.parse(readFileSync(stampFile, 'utf8'));
      if (stamp.python === PYTHON_VERSION && stamp.requirementsSha256 === reqSha) {
        checkPythonModules(pythonExe);
        console.log(`[full] Reusing cached ${PYTHON_VERSION} + generator packages`);
        return pythonExe;
      }
    } catch { /* rebuild */ }
  }
  rmSync(pyDir, { recursive: true, force: true });
  const archive = path.join(stageDir, 'python.tar.gz');
  console.log(`[full] Downloading ${PYTHON_VERSION} standalone runtime...`);
  const [shaResp, tgzResp] = await Promise.all([fetch(PYTHON_SHA_URL), fetch(PYTHON_URL)]);
  if (!shaResp.ok) throw new Error(`Failed to fetch Python SHA256SUMS: ${shaResp.status}`);
  if (!tgzResp.ok) throw new Error(`Failed to fetch Python archive: ${tgzResp.status}`);
  const shaLine = (await shaResp.text()).split(/\r?\n/).find(l => l.trim().endsWith(` ${PYTHON_ARCHIVE_NAME}`) || l.trim().endsWith(`*${PYTHON_ARCHIVE_NAME}`));
  const expectedSha = (shaLine ? shaLine.trim().split(/\s+/)[0] : '').toLowerCase();
  if (!/^[a-f0-9]{64}$/.test(expectedSha) || expectedSha !== PYTHON_SHA256) throw new Error(`Unexpected Python sha256 entry: ${expectedSha}`);
  const tgzBytes = Buffer.from(await tgzResp.arrayBuffer());
  const actualSha = createHash('sha256').update(tgzBytes).digest('hex');
  if (actualSha !== expectedSha) throw new Error(`Python archive checksum mismatch: expected ${expectedSha}, got ${actualSha}`);
  writeFileSync(archive, tgzBytes);
  const extractTmp = path.join(stageDir, '.py-extract');
  rmSync(extractTmp, { recursive: true, force: true });
  mkdirSync(extractTmp, { recursive: true });
  const tarRes = Bun.spawnSync(['tar.exe', '-xzf', archive, '-C', extractTmp], { stdio: ['inherit', 'inherit', 'inherit'] });
  rmSync(archive, { force: true });
  if (tarRes.exitCode !== 0) throw new Error('tar.exe failed extracting python-build-standalone');
  const extractedRoot = path.join(extractTmp, 'python');
  if (!existsSync(path.join(extractedRoot, 'python.exe'))) throw new Error('Extracted python-build-standalone missing python/python.exe');
  const fs = await import('node:fs');
  fs.renameSync(extractedRoot, pyDir);
  rmSync(extractTmp, { recursive: true, force: true });

  console.log('[full] Installing generator requirements into portable Python...');
  const pip = Bun.spawnSync([pythonExe, '-m', 'pip', 'install', '--no-cache-dir', '-r', reqPath], { cwd: root, stdio: ['inherit', 'inherit', 'inherit'] });
  if (pip.exitCode !== 0) throw new Error('pip install failed for generator requirements');
  prunePythonTree(pyDir);
  checkPythonModules(pythonExe);
  writeFileSync(stampFile, JSON.stringify({ python: PYTHON_VERSION, requirementsSha256: reqSha, stagedAt: Date.now() }, null, 2));
  return pythonExe;
}

function preparePlaywright(pythonExe: string, stageDir: string): string {
  const browsersDir = path.join(stageDir, 'ms-playwright');
  const stampFile = path.join(browsersDir, '.polygate-playwright-ready.json');
  if (existsSync(stampFile)) {
    try {
      checkPlaywrightChromium(pythonExe, browsersDir);
      console.log('[full] Reusing cached Playwright Chromium runtime');
      return browsersDir;
    } catch { /* reinstall */ }
  }
  rmSync(browsersDir, { recursive: true, force: true });
  mkdirSync(browsersDir, { recursive: true });
  console.log('[full] Installing Playwright Chromium into bundled ms-playwright...');
  const inst = Bun.spawnSync([pythonExe, '-B', '-m', 'playwright', 'install', 'chromium'], {
    env: { ...process.env, PLAYWRIGHT_BROWSERS_PATH: browsersDir, PYTHONDONTWRITEBYTECODE: '1' },
    stdio: ['inherit', 'inherit', 'inherit'],
  });
  if (inst.exitCode !== 0) throw new Error('playwright install chromium failed');
  checkPlaywrightChromium(pythonExe, browsersDir);
  writeFileSync(stampFile, JSON.stringify({ ready: true, stagedAt: Date.now() }, null, 2));
  return browsersDir;
}

async function buildDesktopFull() {
  const root = path.resolve(import.meta.dir, '..');
  const clean = process.argv.includes('--clean');
  const stageOnly = process.argv.includes('--stage-only');
  if (process.platform !== 'win32') throw new Error('This command builds the Windows Full Bundled app.');
  if (process.env.POLYGATE_ALLOW_ANY_BUN === '1') throw new Error('Desktop artifacts require the pinned Bun runtime.');

  const stageDir = path.join(root, 'build/full-bundle');
  if (clean) rmSync(stageDir, { recursive: true, force: true });
  mkdirSync(stageDir, { recursive: true });

  await downloadCheckedAgent(path.join(stageDir, 'agent', ENGINE_VERSION));
  const pythonExe = await preparePython(root, stageDir);
  preparePlaywright(pythonExe, stageDir);

  if (stageOnly) {
    console.log(`[full] Staging completed under ${stageDir}`);
    return;
  }

  const { version, build } = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'));
  const stamp = new Date().toISOString().replace(/[-:]/g, '').replace('T', '-').replace(/\.\d+Z$/, 'Z');
  const output = path.join(root, 'release', `Polygate-${version}-Full-${stamp}`);
  if (existsSync(output)) throw new Error(`Build folder already exists: ${output}`);

  const helper = Bun.spawnSync(['python', 'scripts/fetch-wireproxy.py', 'windows-amd64'], { cwd: root, stdio: ['inherit', 'inherit', 'inherit'] });
  if (helper.exitCode !== 0) throw new Error('Verified wireproxy provisioning failed.');
  mkdirSync(output, { recursive: true });

  const runtime = path.join(root, 'build/runtime/1.4.4/windows-x64/bun.exe');
  const env = { ...process.env, ...(existsSync(runtime) && !process.env.POLYGATE_BUN_RUNTIME ? { POLYGATE_BUN_RUNTIME: runtime } : {}) };
  for (const file of ['dist', 'build/gateway.js', 'build/captcha-mint.js', 'build/bin']) {
    rmSync(path.join(root, file), { recursive: true, force: true });
  }
  const built = Bun.spawnSync([process.execPath, 'run', 'build'], { cwd: root, env, stdio: ['inherit', 'inherit', 'inherit'] });
  if (built.exitCode !== 0) process.exit(built.exitCode || 1);

  const manifest = resourceManifest(root, build.extraResources);
  if (!manifest.has('ui/index.html') || !manifest.has('bin/bun.exe') || !manifest.has('gateway.js') || !manifest.has('LICENSE') || !manifest.has('THIRD_PARTY_NOTICES.md')) {
    throw new Error('Required desktop resources are missing.');
  }

  const fullConfig = {
    ...build,
    win: {
      ...build.win,
      artifactName: 'Polygate-${version}-Windows-x64-Full.exe',
    },
    extraResources: [
      ...build.extraResources,
      { from: 'build/full-bundle/agent', to: 'agent', filter: ['**/*'] },
      { from: 'build/full-bundle/python', to: 'python', filter: ['**/*', '!**/__pycache__/**', '!**/*.pyc'] },
      { from: 'build/full-bundle/ms-playwright', to: 'ms-playwright', filter: ['**/*'] },
    ],
  };
  const cfgPath = path.join(root, 'build/electron-builder-full.json');
  writeFileSync(cfgPath, JSON.stringify(fullConfig, null, 2));

  console.log('[full] Packaging Full Bundled portable executable via electron-builder...');
  const result = Bun.spawnSync(
    ['node', 'node_modules/electron-builder/cli.js', '--win', '--dir', '--x64', '--config', cfgPath, `-c.directories.output=${output}`, '--publish', 'never'],
    { cwd: root, env, stdio: ['inherit', 'inherit', 'inherit'] }
  );
  if (result.exitCode !== 0) process.exit(result.exitCode || 1);

  const resDir = path.join(output, 'win-unpacked/resources');
  const fullManifest = resourceManifest(root, fullConfig.extraResources);
  verifyResources(resDir, fullManifest);
  for (const [source, packaged] of [['LICENSE', 'LICENSE.electron.txt'], ['LICENSES.chromium.html', 'LICENSES.chromium.html']]) {
    if (hashFile(path.join(root, 'node_modules/electron/dist', source)) !== hashFile(path.join(output, 'win-unpacked', packaged))) {
      throw new Error(`Packaged Electron license differs: ${packaged}`);
    }
  }
  const packagedPw = path.join(resDir, 'ms-playwright');
  if (!existsSync(packagedPw) || !readdirSync(packagedPw).some(n => /^chromium/i.test(n))) {
    throw new Error('Full bundle missing Playwright Chromium under resources/ms-playwright');
  }

  const exe = path.join(output, `Polygate-${version}-Windows-x64-Full.exe`);
  const wrapper = Bun.spawnSync(['python', 'scripts/portable.py', path.join(output, 'win-unpacked'), exe, version], { cwd: root, env, stdio: ['inherit', 'inherit', 'inherit'] });
  if (wrapper.exitCode !== 0) throw new Error('Portable launcher packaging failed');
  if (!lstatSync(exe).isFile() || lstatSync(exe).isSymbolicLink()) throw new Error('Full portable executable must be a regular file.');
  if (statSync(exe).size < 250 * 1024 * 1024) throw new Error('Full portable executable is unexpectedly small.');
  writeFileSync(exe + '.sha256', `${hashFile(exe)}  ${path.basename(exe)}\n`);
  console.log(`Full Bundled Portable: ${exe} (${(statSync(exe).size / (1024 * 1024)).toFixed(1)} MB)`);
}

if (import.meta.main) await buildDesktopFull();
