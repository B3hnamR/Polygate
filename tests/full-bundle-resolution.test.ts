import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { preserveTestState } from './setup';

const restore = preserveTestState();

const { activeEngineSource, ENGINE_PACKAGES, ENGINE_VERSION, enginePaths, findBundledEngine } = await import('../backend/agent-engine');
const { findBundledPlaywrightBrowsersDir, findBundledPythonExe } = await import('../backend/zai-doctor');

test('bundled Agent engine discovery validates pinned version, package integrity, and sha256 digest', () => {
  const root = mkdtempSync(path.join(tmpdir(), 'pg-bundle-engine-'));
  const prevAgentDir = process.env.POLYGATE_AGENT_DIR;
  try {
    const emptyDir = path.join(root, 'empty');
    const validDir = path.join(root, 'valid');
    const badIntegrityDir = path.join(root, 'bad-integrity');
    mkdirSync(emptyDir, { recursive: true });
    mkdirSync(validDir, { recursive: true });
    mkdirSync(badIntegrityDir, { recursive: true });

    const fakeExe = path.join(validDir, 'opencode.exe');
    const exeBytes = Buffer.from('MZfake-opencode');
    const exeSha = createHash('sha256').update(exeBytes).digest('hex');
    writeFileSync(fakeExe, exeBytes);
    writeFileSync(path.join(validDir, 'manifest.json'), JSON.stringify({
      version: ENGINE_VERSION,
      package: ENGINE_PACKAGES.x64.name,
      integrity: ENGINE_PACKAGES.x64.integrity,
      exeSha256: exeSha,
      installedAt: Date.now(),
    }));

    writeFileSync(path.join(badIntegrityDir, 'opencode.exe'), exeBytes);
    writeFileSync(path.join(badIntegrityDir, 'manifest.json'), JSON.stringify({
      version: ENGINE_VERSION,
      package: ENGINE_PACKAGES.x64.name,
      integrity: 'sha512-tampered',
      exeSha256: exeSha,
      installedAt: Date.now(),
    }));

    expect(findBundledEngine('x64', [badIntegrityDir])).toBeUndefined();
    const found = findBundledEngine('x64', [emptyDir, badIntegrityDir, validDir]);
    expect(found).toBeDefined();
    expect(found?.exe).toBe(fakeExe);

    // User-installed engine takes precedence over bundled fallback.
    const customAgent = path.join(root, 'user-agent');
    process.env.POLYGATE_AGENT_DIR = customAgent;
    const paths = enginePaths(customAgent);
    expect(activeEngineSource(paths, 'x64', [validDir])).toMatchObject({ exe: fakeExe, bundled: true });

    mkdirSync(paths.bin, { recursive: true });
    writeFileSync(paths.exe, 'MZuser-opencode');
    writeFileSync(paths.manifest, JSON.stringify({
      version: ENGINE_VERSION,
      package: ENGINE_PACKAGES.x64.name,
      integrity: ENGINE_PACKAGES.x64.integrity,
      exeSha256: createHash('sha256').update('MZuser-opencode').digest('hex'),
      installedAt: Date.now(),
    }));
    expect(activeEngineSource(paths, 'x64', [validDir])).toMatchObject({ exe: paths.exe, bundled: false });
  } finally {
    if (prevAgentDir === undefined) delete process.env.POLYGATE_AGENT_DIR;
    else process.env.POLYGATE_AGENT_DIR = prevAgentDir;
    rmSync(root, { recursive: true, force: true });
    restore();
  }
});

test('bundled Python and Playwright Chromium helpers find only populated directories', () => {
  const root = mkdtempSync(path.join(tmpdir(), 'pg-bundle-py-'));
  try {
    const emptyDir = path.join(root, 'empty');
    const pyDir = path.join(root, 'py');
    const pwEmpty = path.join(root, 'pw-empty');
    const pwValid = path.join(root, 'pw-valid');
    mkdirSync(emptyDir, { recursive: true });
    mkdirSync(process.platform === 'win32' ? pyDir : path.join(pyDir, 'bin'), { recursive: true });
    mkdirSync(pwEmpty, { recursive: true });
    mkdirSync(path.join(pwValid, 'chromium-1200'), { recursive: true });
    writeFileSync(path.join(pwEmpty, 'not-chromium'), 'ignore');

    const pyTarget = process.platform === 'win32' ? path.join(pyDir, 'python.exe') : path.join(pyDir, 'bin', 'python3');
    writeFileSync(pyTarget, 'python');

    expect(findBundledPythonExe([emptyDir, pyDir])).toBe(pyTarget);
    expect(findBundledPythonExe([emptyDir])).toBe('');
    expect(findBundledPlaywrightBrowsersDir([emptyDir, pwEmpty, pwValid])).toBe(pwValid);
    expect(findBundledPlaywrightBrowsersDir([emptyDir, pwEmpty])).toBe('');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
