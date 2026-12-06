import { expect, test } from 'bun:test';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { resourceManifest } from '../scripts/build-desktop';
import { macosResources, verifyMacosResources } from '../scripts/build-macos';
import { createPortableUpdater, portableTarget } from '../desktop/updater.cjs';

const root = path.resolve(import.meta.dir, '..');
const read = (file: string) => readFileSync(path.join(root, file), 'utf8').replace(/\r\n/g, '\n');

test('macOS resource declarations ship darwin helpers, Bun runtime, and retained notices without Windows executables', () => {
  for (const arch of ['arm64', 'amd64'] as const) {
    const resources = macosResources(arch);
    const targets = resources.map(r => r.to);
    expect(targets).toContain('bin/bun');
    expect(targets).toContain(`warp/usque-darwin-${arch}`);
    expect(targets).toContain(`surfshark/wireproxy-darwin-${arch}`);
    expect(targets).toContain('licenses');
    expect(targets).toContain('THIRD_PARTY_NOTICES.md');
    expect(targets).toContain('LICENSE');
    expect(targets.some(t => t.endsWith('.exe'))).toBe(false);
  }
});

test('macOS resource verifier accepts Electron bundle assets and rejects modified, missing, or unexpected files', () => {
  const temp = mkdtempSync(path.join(tmpdir(), 'polygate-macos-gate-'));
  const source = path.join(temp, 'source'), packaged = path.join(temp, 'packaged');
  mkdirSync(path.join(source, 'licenses'), { recursive: true });
  mkdirSync(path.join(packaged, 'licenses'), { recursive: true });
  mkdirSync(path.join(packaged, 'en.lproj'), { recursive: true });
  writeFileSync(path.join(source, 'licenses', 'bun-LICENSE'), 'runtime notice');
  writeFileSync(path.join(packaged, 'licenses', 'bun-LICENSE'), 'runtime notice');
  writeFileSync(path.join(packaged, 'app.asar'), 'electron-asar');
  writeFileSync(path.join(packaged, 'icon.icns'), 'icns-data');
  writeFileSync(path.join(packaged, 'en.lproj', 'InfoPlist.strings'), 'strings');
  try {
    const manifest = resourceManifest(source, [{ from: 'licenses', to: 'licenses' }]);
    expect(() => verifyMacosResources(packaged, manifest)).not.toThrow();
    writeFileSync(path.join(packaged, 'licenses', 'bun-LICENSE'), 'tampered');
    expect(() => verifyMacosResources(packaged, manifest)).toThrow('Packaged file differs');
    writeFileSync(path.join(packaged, 'licenses', 'bun-LICENSE'), 'runtime notice');
    writeFileSync(path.join(packaged, 'unexpected.bin'), 'extra');
    expect(() => verifyMacosResources(packaged, manifest)).toThrow('Unexpected packaged resource');
    rmSync(path.join(packaged, 'unexpected.bin'));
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

test('desktop/main.cjs, backend helpers, and CI/release workflows maintain macOS contracts', () => {
  const main = read('desktop/main.cjs');
  expect(main).toContain("process.platform==='darwin'");
  expect(main).toContain("app.on('activate',showWindow)");
  expect(main).toContain("const bunName=process.platform==='win32'?'bun.exe':'bun'");
  expect(main).toContain("kind:updateKind");
  expect(main).toContain("Menu.setApplicationMenu(Menu.buildFromTemplate");

  const pkg = JSON.parse(read('package.json'));
  expect(pkg.scripts['dist:mac']).toBe('bun scripts/build-macos.ts');
  expect(pkg.build.mac.artifactName).toBe('Polygate-${version}-macOS-${arch}.${ext}');
  expect(pkg.build.dmg.artifactName).toBe('Polygate-${version}-macOS-${arch}.${ext}');

  const ci = read('.github/workflows/ci.yml');
  expect(ci).toContain('runs-on: macos-15');
  expect(ci.indexOf('\n  macos:')).toBeGreaterThan(ci.indexOf('\n  linux:'));
  expect(ci.indexOf('\n  macos:')).toBeLessThan(ci.indexOf('\n  windows:'));

  const release = read('.github/workflows/release.yml');
  expect(release).toContain('bun run dist:mac ${{ matrix.arch }}');
  expect(release.indexOf('\n  macos:')).toBeGreaterThan(release.indexOf('\n  linux:'));
  expect(release.indexOf('\n  macos:')).toBeLessThan(release.indexOf('\n  windows:'));
});

test('backend WARP and Surfshark resolve darwin helper names when checked', () => {
  const warp = read('backend/warp.ts');
  expect(warp).toContain("process.platform === 'darwin'");
  expect(warp).toContain("'usque-darwin-arm64'");
  expect(warp).toContain("'usque-darwin-amd64'");

  const surfshark = read('backend/surfshark.ts');
  expect(surfshark).toContain("process.platform === 'darwin'");
  expect(surfshark).toContain("'wireproxy-darwin-arm64'");
  expect(surfshark).toContain("'wireproxy-darwin-amd64'");
});
