import { createHash } from 'node:crypto';
import { appendFileSync, chmodSync, closeSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, readSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { resourceManifest } from './build-desktop';

const USQUE_VERSION = 'v4.2.1';
const USQUE_COMMIT = '6aa03fc97d12848dce34eedbd187fb1077b5d1ea';
const ELECTRON_RESOURCE = /^(?:app\.asar|icon\.icns|electron\.icns|Assets\.car|LICENSE\.electron\.txt|LICENSES\.chromium\.html|[^/]+\.lproj\/.+)$/;
const CPU_TYPE = { amd64: 0x01000007, arm64: 0x0100000c } as const;

const hash = (file: string) => createHash('sha256').update(readFileSync(file)).digest('hex');

function walkFiles(dir: string, prefix = ''): string[] {
  if (lstatSync(dir).isSymbolicLink()) throw new Error(`Untrusted resource entry: ${dir}`);
  return readdirSync(dir, { withFileTypes: true }).flatMap(e => {
    const file = path.join(dir, e.name), entry = lstatSync(file);
    if (entry.isSymbolicLink() || (!entry.isFile() && !entry.isDirectory())) throw new Error(`Untrusted resource entry: ${file}`);
    return entry.isDirectory() ? walkFiles(file, prefix + e.name + '/') : [prefix + e.name];
  }).sort();
}

export function macosResources(goArch: 'arm64' | 'amd64') {
  return [
    { from: 'dist', to: 'ui' },
    { from: 'build/gateway.js', to: 'gateway.js' },
    { from: 'build/bin/bun', to: 'bin/bun' },
    { from: `build/warp/usque-darwin-${goArch}`, to: `warp/usque-darwin-${goArch}` },
    { from: `build/warp/usque-darwin-${goArch}.sha256`, to: `warp/usque-darwin-${goArch}.sha256` },
    { from: 'resources/warp/LICENSE', to: 'warp/LICENSE' },
    { from: 'resources/warp/README.md', to: 'warp/README.md' },
    { from: 'resources/warp/usque.patch', to: 'warp/usque.patch' },
    { from: 'resources/warp/sha256.txt', to: 'warp/sha256.txt' },
    { from: `resources/surfshark/wireproxy-darwin-${goArch}`, to: `surfshark/wireproxy-darwin-${goArch}` },
    { from: 'resources/surfshark/LICENSE', to: 'surfshark/LICENSE' },
    { from: 'resources/surfshark/README.md', to: 'surfshark/README.md' },
    { from: 'resources/surfshark/sha256.txt', to: 'surfshark/sha256.txt' },
    { from: 'THIRD_PARTY_NOTICES.md', to: 'THIRD_PARTY_NOTICES.md' },
    { from: 'LICENSE', to: 'LICENSE' },
    { from: 'assets/icon.png', to: 'icon.png' },
    { from: 'relays', to: 'relays', filter: ['**/*', '!**/.vercel', '!**/.vercel/**'] },
    { from: 'resources/generator', to: 'generator', filter: ['**/*', '!**/__pycache__/**'] },
    { from: 'resources/mail-worker', to: 'mail-worker', filter: ['**/*'] },
    { from: 'build/captcha-mint.js', to: 'captcha-mint/mint.js' },
    { from: 'vendor/licenses', to: 'licenses', filter: ['**/*'] },
    { from: 'vendor/bridge/LICENSE', to: 'licenses/bridge-LICENSE' },
    { from: 'vendor/protocols/LICENSE', to: 'licenses/protocols-LICENSE' },
  ];
}

export function macosManifest(root: string, resources: ReturnType<typeof macosResources>) {
  const manifest = resourceManifest(root, resources);
  for (const { to, filter } of resources) {
    if (!filter?.includes('!**/__pycache__/**')) continue;
    const prefix = to.replace(/\\/g, '/').replace(/\/+$/, '') + '/';
    for (const key of manifest.keys()) {
      if (key.startsWith(prefix) && /(^|\/)__pycache__(\/|$)/.test(key.slice(prefix.length))) manifest.delete(key);
    }
  }
  return manifest;
}

export function verifyMacosResources(resources: string, manifest: Map<string, string>) {
  const actual = walkFiles(resources);
  for (const [file, expected] of manifest) {
    if (!actual.includes(file) || hash(path.join(resources, file)) !== expected) throw new Error(`Packaged file differs: ${file}`);
  }
  for (const file of actual) {
    if (!ELECTRON_RESOURCE.test(file) && !manifest.has(file)) throw new Error(`Unexpected packaged resource: ${file}`);
  }
}

export function assertMachO(file: string, expectedArch: 'arm64' | 'amd64') {
  const st = lstatSync(file);
  if (st.isSymbolicLink() || !st.isFile()) throw new Error(`Expected regular Mach-O binary: ${file}`);
  const buf = Buffer.alloc(4096);
  const fd = openSync(file, 'r');
  let n = 0;
  try { n = readSync(fd, buf, 0, buf.length, 0); } finally { closeSync(fd); }
  const expectedCpu = CPU_TYPE[expectedArch];
  if (n >= 8) {
    if (buf.readUInt32LE(0) === 0xfeedfacf && buf.readUInt32LE(4) === expectedCpu) return;
    if (buf.readUInt32BE(0) === 0xfeedfacf && buf.readUInt32BE(4) === expectedCpu) return;
    if (buf.readUInt32BE(0) === 0xcafebabe) {
      const nfat = buf.readUInt32BE(4);
      if (nfat >= 1 && nfat <= 16 && n >= 8 + nfat * 20) {
        for (let i = 0; i < nfat; i++) if (buf.readUInt32BE(8 + i * 20) === expectedCpu) return;
      }
    }
  }
  throw new Error(`Expected Mach-O (${expectedArch}) executable at ${file}`);
}

function runSync(cmd: string[], cwd: string, env: NodeJS.ProcessEnv = process.env, capture = false) {
  const res = Bun.spawnSync(cmd, { cwd, env, stdio: ['inherit', capture ? 'pipe' : 'inherit', 'inherit'] });
  if (res.exitCode !== 0) throw new Error(`Command failed (${res.exitCode}): ${cmd.join(' ')}`);
  return capture ? (res.stdout ?? Buffer.alloc(0)).toString('utf8').trim() : '';
}

export function isCachedWarpValid(dest: string, sidecar: string, metaPath: string, patchPath: string, goArch: 'arm64' | 'amd64', expectedCommit = USQUE_COMMIT) {
  if (!existsSync(dest) || !existsSync(sidecar) || !existsSync(metaPath) || !existsSync(patchPath)) return false;
  try {
    const m = /^([a-f0-9]{64})  (\S+)$/.exec(readFileSync(sidecar, 'utf8').trim());
    if (!m || m[2] !== path.basename(dest)) return false;
    const digest = hash(dest);
    if (m[1] !== digest) return false;
    const meta = JSON.parse(readFileSync(metaPath, 'utf8'));
    if (meta.commit !== expectedCommit || meta.goArch !== goArch || meta.patchSha256 !== hash(patchPath) || meta.binarySha256 !== digest) return false;
    assertMachO(dest, goArch);
    return true;
  } catch {
    return false;
  }
}

function ensureWarpHelper(root: string, goArch: 'arm64' | 'amd64') {
  const outDir = path.join(root, 'build', 'warp');
  const dest = path.join(outDir, `usque-darwin-${goArch}`);
  // Build-time integrity record for the helper compiled from pinned USQUE_COMMIT + usque.patch (not a pre-pinned binary hash like wireproxy).
  const sidecar = `${dest}.sha256`;
  const metaPath = `${dest}.meta.json`;
  const patchPath = path.join(root, 'resources/warp/usque.patch');
  mkdirSync(outDir, { recursive: true });
  const supplied = process.env.POLYGATE_WARP_HELPER;
  if (supplied) {
    assertMachO(supplied, goArch);
    copyFileSync(supplied, dest);
    chmodSync(dest, 0o755);
    writeFileSync(sidecar, `${hash(dest)}  ${path.basename(dest)}\n`);
    rmSync(metaPath, { force: true });
    return dest;
  }
  if (isCachedWarpValid(dest, sidecar, metaPath, patchPath, goArch)) {
    chmodSync(dest, 0o755);
    return dest;
  }
  const work = mkdtempSync(path.join(tmpdir(), 'polygate-usque-'));
  try {
    const src = path.join(work, 'usque');
    if (process.env.USQUE_SOURCE) {
      runSync(['git', '-c', 'core.autocrlf=false', 'clone', '--no-hardlinks', '-q', process.env.USQUE_SOURCE, src], root);
      runSync(['git', '-C', src, 'checkout', '--detach', '-q', USQUE_COMMIT], root);
    } else {
      runSync(['git', '-c', 'core.autocrlf=false', 'clone', '--depth', '1', '--branch', USQUE_VERSION, '-q', 'https://github.com/Diniboy1123/usque', src], root);
    }
    const actual = runSync(['git', '-C', src, 'rev-parse', 'HEAD'], root, process.env, true);
    if (actual !== USQUE_COMMIT) throw new Error(`usque ${USQUE_VERSION} resolved to ${actual}, expected ${USQUE_COMMIT}`);
    runSync(['git', '-C', src, 'apply', patchPath], root);
    const goEnv = {
      ...process.env,
      CGO_ENABLED: '0',
      GOOS: 'darwin',
      GOARCH: goArch,
      GOTOOLCHAIN: 'local',
      GOFLAGS: '',
      GOWORK: 'off',
    };
    runSync(['go', 'build', '-mod=readonly', '-trimpath', '-buildvcs=false', '-ldflags=-s -w -buildid=', '-o', dest, '.'], src, goEnv);
    chmodSync(dest, 0o755);
    assertMachO(dest, goArch);
    const binarySha256 = hash(dest);
    writeFileSync(sidecar, `${binarySha256}  ${path.basename(dest)}\n`);
    writeFileSync(metaPath, JSON.stringify({ commit: USQUE_COMMIT, patchSha256: hash(patchPath), goArch, binarySha256 }) + '\n');
    return dest;
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

function buildMacos() {
  if (process.platform !== 'darwin') throw new Error('This command builds the macOS app.');
  if (process.env.POLYGATE_ALLOW_ANY_BUN === '1') throw new Error('Desktop artifacts require the pinned Bun runtime.');
  const arg = process.argv[2] || (process.arch === 'arm64' ? 'arm64' : 'x64');
  if (arg !== 'arm64' && arg !== 'x64') throw new Error('Usage: bun scripts/build-macos.ts [arm64|x64]');
  const goArch = arg === 'arm64' ? 'arm64' : 'amd64';
  const bunTarget = arg === 'arm64' ? 'darwin-aarch64' : 'darwin-x64';
  const root = path.resolve(import.meta.dir, '..');
  const { version, build } = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'));
  const stamp = new Date().toISOString().replace(/[-:]/g, '').replace('T', '-').replace(/\.\d+Z$/, 'Z');
  const output = path.join(root, 'release', `Polygate-${version}-macOS-${arg}-${stamp}`);
  if (existsSync(output)) throw new Error(`Build folder already exists: ${output}`);
  for (const dir of ['release', 'build', 'dist']) {
    if (existsSync(path.join(root, dir)) && lstatSync(path.join(root, dir)).isSymbolicLink()) throw new Error(`Untrusted build directory: ${dir}`);
  }
  runSync(['python3', 'scripts/fetch-wireproxy.py', `darwin-${goArch}`], root);
  ensureWarpHelper(root, goArch);
  const cachedRuntime = path.join(root, 'build/runtime/1.4.4', bunTarget, 'bun');
  const runtime = process.env.POLYGATE_BUN_RUNTIME || cachedRuntime;
  if (!existsSync(runtime)) runSync(['python3', 'scripts/fetch-bun.py', '1.4.4', bunTarget], root);
  if (!existsSync(runtime)) throw new Error(`Missing verified Bun runtime: ${runtime}`);
  assertMachO(runtime, goArch);
  mkdirSync(output, { recursive: true });
  for (const file of ['dist', 'build/gateway.js', 'build/captcha-mint.js', 'build/bin']) {
    rmSync(path.join(root, file), { recursive: true, force: true });
  }
  const env = { ...process.env, POLYGATE_BUN_RUNTIME: runtime };
  if (!existsSync(path.join(root, 'vendor/captcha-mint/node_modules/happy-dom'))) {
    runSync([process.execPath, 'install', '--cwd', 'vendor/captcha-mint', '--frozen-lockfile'], root, env);
  }
  runSync([process.execPath, 'run', 'check'], root, env);
  runSync([process.execPath, 'run', 'build:ui'], root, env);
  runSync([process.execPath, 'run', 'build:gateway'], root, env);
  runSync([process.execPath, 'run', 'build:captcha'], root, env);
  runSync(['python3', 'scripts/bundle-bun.py'], root, env);

  const extraResources = macosResources(goArch);
  const manifest = macosManifest(root, extraResources);
  for (const required of ['ui/index.html', 'bin/bun', 'gateway.js', `warp/usque-darwin-${goArch}`, `warp/usque-darwin-${goArch}.sha256`, `surfshark/wireproxy-darwin-${goArch}`, 'LICENSE', 'THIRD_PARTY_NOTICES.md']) {
    if (!manifest.has(required)) throw new Error(`Required macOS desktop resource is missing: ${required}`);
  }
  const builderConfig = path.join(root, 'build', 'macos-builder.json');
  writeFileSync(builderConfig, JSON.stringify({
    ...build,
    directories: { output },
    extraResources,
  }, null, 2));

  runSync(['node', 'node_modules/electron-builder/cli.js', '--mac', 'dmg', `--${arg}`, '--config', builderConfig, '--publish', 'never'], root, env);

  const unpackedDir = ['mac-arm64', 'mac-x64', 'mac'].map(d => path.join(output, d, 'Polygate.app', 'Contents', 'Resources')).find(d => existsSync(d));
  if (!unpackedDir) throw new Error(`Unpacked macOS app bundle not found in ${output}`);
  verifyMacosResources(unpackedDir, manifest);
  for (const bin of ['bin/bun', `warp/usque-darwin-${goArch}`, `surfshark/wireproxy-darwin-${goArch}`]) {
    if ((statSync(path.join(unpackedDir, bin)).mode & 0o111) === 0) throw new Error(`Packaged binary is not executable: ${bin}`);
  }

  const dmg = path.join(output, `Polygate-${version}-macOS-${arg}.dmg`);
  if (!existsSync(dmg) || !lstatSync(dmg).isFile() || lstatSync(dmg).isSymbolicLink()) throw new Error(`DMG artifact missing or invalid: ${dmg}`);
  if (statSync(dmg).size < 80 * 1024 * 1024) throw new Error('DMG artifact is unexpectedly small.');
  writeFileSync(`${dmg}.sha256`, `${hash(dmg)}  ${path.basename(dmg)}\n`);
  if (process.env.GITHUB_OUTPUT) {
    const artifact = path.relative(root, dmg).split(path.sep).join('/');
    appendFileSync(process.env.GITHUB_OUTPUT, `dmg=${artifact}\nchecksum=${artifact}.sha256\n`);
  }
  console.log(`Verified ${manifest.size} declared resources including UI, runtime and licenses.\nDMG: ${dmg}`);
}

if (import.meta.main) buildMacos();
