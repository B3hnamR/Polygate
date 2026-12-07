import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { assertMachO, isCachedWarpValid, macosManifest, macosResources, verifyMacosResources } from '../scripts/build-macos';
import { createPortableUpdater, portableTarget } from '../desktop/updater.cjs';
import { darwinStateDir } from '../backend/state';
import { helperName } from '../backend/warp';
import { binName } from '../backend/surfshark';

const root = path.resolve(import.meta.dir, '..');
const read = (file: string) => readFileSync(path.join(root, file), 'utf8').replace(/\r\n/g, '\n');

function thinMachO(cpuType: number) {
  const buf = Buffer.alloc(64);
  buf.writeUInt32LE(0xfeedfacf, 0);
  buf.writeUInt32LE(cpuType, 4);
  return buf;
}

function fatMachO(cpuTypes: number[]) {
  const buf = Buffer.alloc(8 + cpuTypes.length * 20);
  buf.writeUInt32BE(0xcafebabe, 0);
  buf.writeUInt32BE(cpuTypes.length, 4);
  cpuTypes.forEach((cpu, i) => buf.writeUInt32BE(cpu, 8 + i * 20));
  return buf;
}

test('macOS resource declarations ship darwin helpers, checksums, Bun runtime, and retained notices without Windows executables', () => {
  for (const arch of ['arm64', 'amd64'] as const) {
    const resources = macosResources(arch);
    const targets = resources.map(r => r.to);
    expect(targets).toContain('bin/bun');
    expect(targets).toContain(`warp/usque-darwin-${arch}`);
    expect(targets).toContain(`warp/usque-darwin-${arch}.sha256`);
    expect(targets).toContain(`surfshark/wireproxy-darwin-${arch}`);
    expect(targets).toContain('licenses');
    expect(targets).toContain('THIRD_PARTY_NOTICES.md');
    expect(targets).toContain('LICENSE');
    expect(targets.some(t => t.endsWith('.exe'))).toBe(false);
  }
});

test('Mach-O validator enforces target CPU architecture for thin and universal binaries', () => {
  const temp = mkdtempSync(path.join(tmpdir(), 'polygate-macho-'));
  try {
    const arm64File = path.join(temp, 'arm64');
    const amd64File = path.join(temp, 'amd64');
    const fatFile = path.join(temp, 'universal');
    const peFile = path.join(temp, 'win.exe');
    writeFileSync(arm64File, thinMachO(0x0100000c));
    writeFileSync(amd64File, thinMachO(0x01000007));
    writeFileSync(fatFile, fatMachO([0x01000007, 0x0100000c]));
    writeFileSync(peFile, Buffer.from('MZ000000'));

    expect(() => assertMachO(arm64File, 'arm64')).not.toThrow();
    expect(() => assertMachO(arm64File, 'amd64')).toThrow('Expected Mach-O (amd64)');
    expect(() => assertMachO(amd64File, 'amd64')).not.toThrow();
    expect(() => assertMachO(amd64File, 'arm64')).toThrow('Expected Mach-O (arm64)');
    expect(() => assertMachO(fatFile, 'arm64')).not.toThrow();
    expect(() => assertMachO(fatFile, 'amd64')).not.toThrow();
    expect(() => assertMachO(peFile, 'arm64')).toThrow('Expected Mach-O (arm64)');
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
});

test('macOS manifest excludes generator __pycache__ while verifier still rejects packaged __pycache__', () => {
  const temp = mkdtempSync(path.join(tmpdir(), 'polygate-macos-gate-'));
  const source = path.join(temp, 'source'), packaged = path.join(temp, 'packaged');
  mkdirSync(path.join(source, 'resources', 'generator', '__pycache__'), { recursive: true });
  mkdirSync(path.join(source, 'licenses'), { recursive: true });
  mkdirSync(path.join(packaged, 'generator'), { recursive: true });
  mkdirSync(path.join(packaged, 'licenses'), { recursive: true });
  mkdirSync(path.join(packaged, 'en.lproj'), { recursive: true });
  writeFileSync(path.join(source, 'resources', 'generator', 'main.py'), 'print(1)');
  writeFileSync(path.join(source, 'resources', 'generator', '__pycache__', 'main.cpython-313.pyc'), 'pyc');
  writeFileSync(path.join(source, 'licenses', 'bun-LICENSE'), 'runtime notice');
  writeFileSync(path.join(packaged, 'generator', 'main.py'), 'print(1)');
  writeFileSync(path.join(packaged, 'licenses', 'bun-LICENSE'), 'runtime notice');
  writeFileSync(path.join(packaged, 'app.asar'), 'electron-asar');
  writeFileSync(path.join(packaged, 'icon.icns'), 'icns-data');
  writeFileSync(path.join(packaged, 'en.lproj', 'InfoPlist.strings'), 'strings');
  try {
    const decl = [
      { from: 'resources/generator', to: 'generator', filter: ['**/*', '!**/__pycache__/**'] },
      { from: 'licenses', to: 'licenses' },
    ];
    const manifest = macosManifest(source, decl);
    expect([...manifest.keys()]).toEqual(['generator/main.py', 'licenses/bun-LICENSE']);
    expect(() => verifyMacosResources(packaged, manifest)).not.toThrow();
    mkdirSync(path.join(packaged, 'generator', '__pycache__'));
    writeFileSync(path.join(packaged, 'generator', '__pycache__', 'main.cpython-313.pyc'), 'pyc');
    expect(() => verifyMacosResources(packaged, manifest)).toThrow('Unexpected packaged resource');
    rmSync(path.join(packaged, 'generator', '__pycache__'), { recursive: true, force: true });
    writeFileSync(path.join(packaged, 'licenses', 'bun-LICENSE'), 'tampered');
    expect(() => verifyMacosResources(packaged, manifest)).toThrow('Packaged file differs');
    writeFileSync(path.join(packaged, 'licenses', 'bun-LICENSE'), 'runtime notice');
    rmSync(path.join(packaged, 'licenses', 'bun-LICENSE'));
    expect(() => verifyMacosResources(packaged, manifest)).toThrow('Packaged file differs');
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
});

test('macOS updater reports kind=macos with manual .dmg guidance and never triggers Windows PowerShell', async () => {
  expect(portableTarget('/Applications/Polygate.app/Contents/MacOS/Polygate', true, 'darwin')).toBe('');
  let launched = false;
  const updater = createPortableUpdater({
    version: '0.7.0',
    kind: 'macos',
    target: '',
    tempDir: tmpdir(),
    resultPath: path.join(tmpdir(), 'nonexistent-result.json'),
    launchHelper: async () => { launched = true; },
  });
  expect(updater.getState()).toMatchObject({ kind: 'macos', canInstall: false, currentVersion: '0.7.0' });
  const installed = await updater.install();
  expect(installed).toMatchObject({ kind: 'macos', status: 'error', canInstall: false });
  expect(installed.error).toContain('.dmg');
  expect(launched).toBe(false);
});

test('WARP and Surfshark resolve exact darwin helper names for arm64 and x64', () => {
  expect(helperName('darwin', 'arm64')).toBe('usque-darwin-arm64');
  expect(helperName('darwin', 'x64')).toBe('usque-darwin-amd64');
  expect(helperName('darwin', 'ia32')).toBe('');
  expect(helperName('linux', 'arm64')).toBe('usque-linux-arm64');
  expect(helperName('win32', 'x64')).toBe('usque-windows-amd64.exe');

  expect(binName('darwin', 'arm64')).toBe('wireproxy-darwin-arm64');
  expect(binName('darwin', 'x64')).toBe('wireproxy-darwin-amd64');
  expect(binName('darwin', 'ia32')).toBe('');
  expect(binName('linux', 'arm64')).toBe('wireproxy-linux-arm64');
  expect(binName('win32', 'x64')).toBe('wireproxy-windows-amd64.exe');
});

test('package.json and CI/release workflows maintain macOS matrix and ordering contracts', () => {
  const pkg = JSON.parse(read('package.json'));
  expect(pkg.scripts['dist:mac']).toBe('bun scripts/build-macos.ts');
  expect(pkg.build.mac.artifactName).toBe('Polygate-${version}-macOS-${arch}.${ext}');
  expect(pkg.build.dmg.artifactName).toBe('Polygate-${version}-macOS-${arch}.${ext}');

  const ci = read('.github/workflows/ci.yml');
  expect(ci).toContain('os: [macos-15, macos-15-intel]');
  expect(ci).toContain('npm run verify:ui');
  expect(ci.indexOf('\n  macos:')).toBeGreaterThan(ci.indexOf('\n  linux:'));
  expect(ci.indexOf('\n  macos:')).toBeLessThan(ci.indexOf('\n  windows:'));

  const release = read('.github/workflows/release.yml');
  expect(release).toContain('bun run dist:mac ${{ matrix.arch }}');
  expect(release.indexOf('\n  macos:')).toBeGreaterThan(release.indexOf('\n  linux:'));
  expect(release.indexOf('\n  macos:')).toBeLessThan(release.indexOf('\n  windows:'));
});

test('WARP cache validation rejects commit bumps, patch edits regardless of mtime, arch mismatches, and missing metadata', () => {
  const temp = mkdtempSync(path.join(tmpdir(), 'polygate-warp-cache-'));
  const sha = (buf: Buffer | string) => createHash('sha256').update(buf).digest('hex');
  try {
    const dest = path.join(temp, 'usque-darwin-arm64');
    const sidecar = `${dest}.sha256`;
    const metaPath = `${dest}.meta.json`;
    const patchPath = path.join(temp, 'usque.patch');
    const bin = thinMachO(0x0100000c);
    const patch = 'diff --git a/foo b/foo\n';
    const commit = '6aa03fc97d12848dce34eedbd187fb1077b5d1ea';
    writeFileSync(dest, bin);
    writeFileSync(patchPath, patch);
    writeFileSync(sidecar, `${sha(bin)}  usque-darwin-arm64\n`);
    writeFileSync(metaPath, JSON.stringify({ commit, patchSha256: sha(patch), goArch: 'arm64', binarySha256: sha(bin) }));

    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'arm64', commit)).toBe(true);
    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'arm64', 'deadbeef')).toBe(false);
    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'amd64', commit)).toBe(false);

    writeFileSync(patchPath, 'diff --git a/foo b/bar\n');
    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'arm64', commit)).toBe(false);
    writeFileSync(patchPath, patch);
    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'arm64', commit)).toBe(true);

    writeFileSync(dest, thinMachO(0x01000007));
    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'arm64', commit)).toBe(false);
    writeFileSync(dest, bin);

    rmSync(metaPath);
    expect(isCachedWarpValid(dest, sidecar, metaPath, patchPath, 'arm64', commit)).toBe(false);
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
});

test('darwinStateDir preserves legacy XDG state with a warning and prefers Application Support when initialized', () => {
  const temp = mkdtempSync(path.join(tmpdir(), 'polygate-darwin-state-'));
  try {
    const legacyHome = path.join(temp, 'legacy-only');
    const legacyDir = path.join(legacyHome, '.local', 'state', 'polygate');
    const appSupportDir = path.join(legacyHome, 'Library', 'Application Support', 'Polygate', 'state');
    mkdirSync(legacyDir, { recursive: true });
    writeFileSync(path.join(legacyDir, 'vault.key'), 'legacy-key');
    const warnings: string[] = [];
    expect(darwinStateDir(legacyHome, undefined, msg => warnings.push(msg))).toBe(legacyDir);
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toContain(legacyDir);

    const customXdg = path.join(temp, 'custom-xdg');
    const customLegacy = path.join(customXdg, 'polygate');
    mkdirSync(customLegacy, { recursive: true });
    writeFileSync(path.join(customLegacy, 'vault.key'), 'xdg-key');
    const xdgWarnings: string[] = [];
    expect(darwinStateDir(path.join(temp, 'empty-home'), customXdg, msg => xdgWarnings.push(msg))).toBe(customLegacy);
    expect(xdgWarnings).toHaveLength(1);

    mkdirSync(appSupportDir, { recursive: true });
    writeFileSync(path.join(appSupportDir, 'vault.key'), 'new-key');
    const bothWarnings: string[] = [];
    expect(darwinStateDir(legacyHome, undefined, msg => bothWarnings.push(msg))).toBe(appSupportDir);
    expect(bothWarnings).toHaveLength(0);

    const freshHome = path.join(temp, 'fresh');
    const freshWarnings: string[] = [];
    expect(darwinStateDir(freshHome, undefined, msg => freshWarnings.push(msg))).toBe(path.join(freshHome, 'Library', 'Application Support', 'Polygate', 'state'));
    expect(freshWarnings).toHaveLength(0);
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
});
