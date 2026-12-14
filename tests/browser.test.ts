import { test, expect } from 'bun:test';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { __browserTest, browserStatus, findChromiumExecutable } from '../backend/browser';

const { chromiumInDir, revisionOf } = __browserTest;

const exeCandidates = (build: string): string[] => process.platform === 'win32'
  ? [path.join(build, 'chrome-win64', 'chrome.exe'), path.join(build, 'chrome-win', 'chrome.exe')]
  : process.platform === 'darwin'
    ? [path.join(build, 'chrome-mac', 'Chromium.app', 'Contents', 'MacOS', 'Chromium'), path.join(build, 'chrome-mac-arm64', 'Chromium.app', 'Contents', 'MacOS', 'Chromium')]
    : [path.join(build, 'chrome-linux', 'chrome'), path.join(build, 'chrome-linux64', 'chrome')];

function makeBuild(dir: string, revision: number, layout = 0) {
  const rel = exeCandidates(`chromium-${revision}`)[layout];
  mkdirSync(path.dirname(path.join(dir, rel)), { recursive: true });
  writeFileSync(path.join(dir, rel), '');
  return path.join(dir, rel);
}

test('Chromium discovery prefers the newest full build and ignores headless shells', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'polygate-browser-'));
  try {
    expect(chromiumInDir(dir)).toBe('');
    const old = makeBuild(dir, 1148, 1);
    mkdirSync(path.join(dir, 'chromium_headless_shell-1255'), { recursive: true });
    expect(chromiumInDir(dir)).toBe(old);
    const newer = makeBuild(dir, 1255, 0);
    expect(chromiumInDir(dir)).toBe(newer);
    expect(revisionOf('chromium-1234')).toBe(1234);
    expect(revisionOf('chromium_headless_shell-1234')).toBe(-1);
    expect(revisionOf('ffmpeg-1013')).toBe(-1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('browser status reports availability without touching the network', () => {
  const status = browserStatus();
  expect(typeof status.available).toBe('boolean');
  expect(status.available).toBe(Boolean(status.executable));
  expect(typeof status.canInstall).toBe('boolean');
  expect(status.installDir.length).toBeGreaterThan(0);
  expect(status.install.running).toBe(false);
  if (status.available) expect(findChromiumExecutable()).toBe(status.executable);
});
