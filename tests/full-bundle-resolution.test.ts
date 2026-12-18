import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { preserveTestState } from './setup';

const restore = preserveTestState();

const { activeEngineSource, ENGINE_PACKAGES, ENGINE_VERSION, enginePaths, findBundledEngine } = await import('../backend/agent-engine');
const { CaptchaTicketPool, findMintScript, tokenizeCommand } = await import('../backend/providers/zai/captcha');
const { stateDir } = await import('../backend/state');
const { findBundledPlaywrightBrowsersDir, findBundledPythonExe, hasRunnablePlaywrightChromium, writablePlaywrightBrowsersDir } = await import('../backend/providers/zai/doctor');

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
    expect(writablePlaywrightBrowsersDir()).toBe(path.join(stateDir,'providers','zai','data','ms-playwright'));
    expect(hasRunnablePlaywrightChromium(pwValid)).toBe(false);
    const chromeExe = path.join(pwValid, 'chromium-1200', 'chrome-win64', process.platform === 'win32' ? 'chrome.exe' : 'chrome');
    mkdirSync(path.dirname(chromeExe), { recursive: true });
    writeFileSync(chromeExe, 'exe');
    expect(hasRunnablePlaywrightChromium(pwValid)).toBe(true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('captcha helpers resolve cwd mint scripts, tokenize quoted commands, and schedule pool refills cleanly', async () => {
  expect(tokenizeCommand('"C:\\Program Files\\Bun\\bun.exe" run "C:\\My Scripts\\mint.js" --flag')).toEqual([
    'C:\\Program Files\\Bun\\bun.exe',
    'run',
    'C:\\My Scripts\\mint.js',
    '--flag',
  ]);

  const root = mkdtempSync(path.join(tmpdir(), 'pg-mint-cwd-'));
  const prevCwd = process.cwd();
  try {
    mkdirSync(path.join(root, 'captcha-mint'), { recursive: true });
    const mintPath = path.join(root, 'captcha-mint', 'mint.js');
    writeFileSync(mintPath, '// test mint');
    process.chdir(root);
    const resolved = findMintScript();
    expect(resolved.toLowerCase()).toBe(mintPath.toLowerCase());
  } finally {
    process.chdir(prevCwd);
    rmSync(root, { recursive: true, force: true });
  }

  const calls: string[] = [];
  let seq = 0;
  const pool = new CaptchaTicketPool({
    size: 2,
    ttlSeconds: 75,
    mint: async opts => {
      calls.push(opts?.proxyUrl || 'direct');
      seq++;
      if (seq === 2) throw new Error('transient mint error');
      return {
        param: `token-${seq}`,
        region: 'sgp',
        mintedAt: Date.now(),
      };
    },
  });
  pool.start();
  try {
    // Allow initial background topUp: first succeeds, second fails and should keep targetSize=2 refills scheduled.
    await new Promise(r => setTimeout(r, 90));
    expect(calls.filter(c => c === 'direct').length).toBeGreaterThanOrEqual(2);
    expect(Boolean((pool as any).timer)).toBe(true);

    const directCallsBeforeProxy = calls.length;
    const proxied = await pool.takeOrMint({ proxyUrl: 'http://127.0.0.1:8080' });
    expect(proxied?.param).toStartWith('token-');
    expect(calls.slice(directCallsBeforeProxy)).toContain('http://127.0.0.1:8080');

    // Unproxied prefetched ticket should still be served without minting another proxied call.
    const directTicket = await pool.takeOrMint();
    expect(directTicket?.param).toStartWith('token-');
  } finally {
    pool.stop();
  }
});
