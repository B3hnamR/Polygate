import { afterEach, describe, expect, test } from 'bun:test';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  abandonCaptchaCard,
  clearAllCaptchaCards,
  clearWorkerCaptchaCards,
  getCaptchaCardImage,
  listCaptchaCards,
  publishCaptchaCard,
  refreshCaptchaCard,
  registerCaptchaWorker,
  resolveCaptchaCard,
  submitCaptchaCardSolve,
  waitForCaptchaAction,
} from '../backend/providers/zai/captcha-cards';
import { validateAutoGenConfig } from '../backend/providers/zai/autogen';
import { defaultPlaywrightBrowsersDir, hasAnyRunnablePlaywrightChromium } from '../backend/providers/zai/doctor';

const TINY_PNG_B64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
const PNG_DATA_URL = `data:image/png;base64,${TINY_PNG_B64}`;
const JPG_DATA_URL = `data:image/jpeg;base64,${TINY_PNG_B64}`;

describe('Z.ai in-app captcha cards', () => {
  afterEach(() => {
    clearAllCaptchaCards();
  });

  test('publish, inspect geometry/images, filter by kind, and supersede previous card per worker', async () => {
    registerCaptchaWorker('w-man-1', { kind: 'manual', ipSource: 'pool', proxyUsed: 'socks5://1.2.3.4:1080' });
    registerCaptchaWorker('w-auto-1', { kind: 'autogen', ipSource: 'psiphon', proxyUsed: 'socks5://127.0.0.1:47100' });

    const first = publishCaptchaCard({
      workerId: 'w-man-1',
      bgDataUrl: PNG_DATA_URL,
      pieceDataUrl: JPG_DATA_URL,
      bgCssWidth: 320,
      bgCssHeight: 160,
      puzzleCssWidth: 60,
      puzzleCssHeight: 60,
      puzzleLeftCss: 10,
      puzzleTopCss: 40,
      email: 'a@example.com',
      attempt: 1,
    });
    const waitFirst = waitForCaptchaAction(first.id, 5_000);

    // Republishing for the same worker replaces the earlier card and supersedes its waiter.
    const second = publishCaptchaCard({
      workerId: 'w-man-1',
      bgDataUrl: PNG_DATA_URL,
      pieceDataUrl: JPG_DATA_URL,
      bgCssWidth: 320,
      bgCssHeight: 160,
      puzzleCssWidth: 60,
      puzzleCssHeight: 60,
      puzzleLeftCss: 10,
      puzzleTopCss: 40,
      email: 'a@example.com',
      attempt: 2,
    });
    expect(await waitFirst).toEqual({ action: 'superseded' });
    expect(() => getCaptchaCardImage(first.id, 'bg')).toThrow();

    const third = publishCaptchaCard({
      workerId: 'w-auto-1',
      bgDataUrl: PNG_DATA_URL,
      pieceDataUrl: PNG_DATA_URL,
      bgCssWidth: 300,
      bgCssHeight: 150,
      puzzleCssWidth: 50,
      puzzleCssHeight: 50,
      puzzleLeftCss: 0,
      puzzleTopCss: 25,
      email: 'b@example.com',
    });

    const all = listCaptchaCards();
    expect(all.count).toBe(2);
    expect(all.counts).toEqual({ manual: 1, autogen: 1 });
    expect(all.cards.map(c => c.id)).toEqual([second.id, third.id]);
    expect(all.cards[0].geometry.maxDistance).toBe(250);
    expect(all.cards[0].kind).toBe('manual');
    expect(all.cards[1].kind).toBe('autogen');

    const onlyAuto = listCaptchaCards('autogen');
    expect(onlyAuto.count).toBe(1);
    expect(onlyAuto.counts).toEqual({ manual: 1, autogen: 1 });
    expect(onlyAuto.cards[0].id).toBe(third.id);

    const bg = getCaptchaCardImage(second.id, 'bg');
    expect(bg.contentType).toBe('image/png');
    expect(bg.bytes.length).toBeGreaterThan(10);
    const piece = getCaptchaCardImage(second.id, 'piece');
    expect(piece.contentType).toBe('image/jpeg');
  });

  test('waitForCaptchaAction wakes immediately on solve, refresh, abandon, and worker cleanup', async () => {
    registerCaptchaWorker('w-solve', { kind: 'autogen', ipSource: 'direct', proxyUsed: 'direct' });
    const c1 = publishCaptchaCard({
      workerId: 'w-solve',
      bgDataUrl: PNG_DATA_URL,
      pieceDataUrl: PNG_DATA_URL,
      bgCssWidth: 300,
      bgCssHeight: 160,
      puzzleCssWidth: 60,
      puzzleCssHeight: 60,
      puzzleLeftCss: 10,
      puzzleTopCss: 20,
    });

    const pSolve = waitForCaptchaAction(c1.id, 10_000);
    const res = submitCaptchaCardSolve(c1.id, 999);
    expect(res.distance).toBe(230); // clamped to bgCssWidth - puzzleCssWidth - puzzleLeftCss
    expect(await pSolve).toEqual({ action: 'solve', distance: 230 });
    expect(listCaptchaCards().cards[0].status).toBe('solving');

    resolveCaptchaCard(c1.id, 'success');
    expect(listCaptchaCards().count).toBe(0);

    const c2 = publishCaptchaCard({
      workerId: 'w-solve',
      bgDataUrl: PNG_DATA_URL,
      pieceDataUrl: PNG_DATA_URL,
      bgCssWidth: 300,
      bgCssHeight: 160,
      puzzleCssWidth: 60,
      puzzleCssHeight: 60,
    });
    const pRefresh = waitForCaptchaAction(c2.id, 10_000);
    refreshCaptchaCard(c2.id);
    expect(await pRefresh).toEqual({ action: 'refresh' });

    const pAbandon = waitForCaptchaAction(c2.id, 10_000);
    abandonCaptchaCard(c2.id);
    expect(await pAbandon).toEqual({ action: 'abandon' });
    expect(listCaptchaCards().count).toBe(0);

    const c3 = publishCaptchaCard({
      workerId: 'w-solve',
      bgDataUrl: PNG_DATA_URL,
      pieceDataUrl: PNG_DATA_URL,
      bgCssWidth: 300,
      bgCssHeight: 160,
      puzzleCssWidth: 60,
      puzzleCssHeight: 60,
    });
    const ac = new AbortController();
    const abortedWait = waitForCaptchaAction(c3.id, 25_000, ac.signal);
    ac.abort();
    expect(await abortedWait).toEqual({ pending: true });

    // An aborted poll must not swallow a solve submitted afterward; the next poll receives it.
    submitCaptchaCardSolve(c3.id, 99);
    expect(await waitForCaptchaAction(c3.id, 10_000)).toEqual({ action: 'solve', distance: 99 });

    const pClear = waitForCaptchaAction(c3.id, 10_000);
    clearWorkerCaptchaCards('w-solve');
    expect(await pClear).toEqual({ action: 'abandon' });
    expect(listCaptchaCards().count).toBe(0);
  });

  test('validateAutoGenConfig accepts in-app cards strategy', () => {
    const cfg = validateAutoGenConfig({ captcha: 'cards' });
    expect(cfg.captcha).toBe('cards');
  });

  test('hasAnyRunnablePlaywrightChromium detects Chromium in explicit or OS default cache', () => {
    const tmp = mkdtempSync(join(tmpdir(), 'polygate-pw-check-'));
    try {
      const exe = process.platform === 'win32' ? 'chrome.exe' : 'chrome';
      const chromeDir = join(tmp, 'chromium-1200', 'chrome-win64');
      mkdirSync(chromeDir, { recursive: true });
      writeFileSync(join(chromeDir, exe), '');
      expect(hasAnyRunnablePlaywrightChromium(tmp)).toBe(true);
      expect(defaultPlaywrightBrowsersDir('win32', { LOCALAPPDATA: 'C:\\Users\\Test\\AppData\\Local' })).toBe(
        join('C:\\Users\\Test\\AppData\\Local', 'ms-playwright'),
      );
      expect(defaultPlaywrightBrowsersDir('linux', { XDG_CACHE_HOME: '/tmp/cache' }, '/home/test')).toBe(
        join('/tmp/cache', 'ms-playwright'),
      );
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
  });

  test('generator main.py and captcha_solver.py compile cleanly with python -m py_compile', () => {
    const py = process.platform === 'win32' ? 'python' : 'python3';
    const root = resolve(import.meta.dir, '..');
    const r = spawnSync(py, ['-m', 'py_compile', 'resources/generator/main.py', 'resources/generator/captcha_solver.py'], {
      cwd: root,
      encoding: 'utf8',
    });
    if (r.error && (r.error as any).code === 'ENOENT') return;
    expect(r.status).toBe(0);
  });
});
