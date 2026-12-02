import { test, expect, beforeAll, afterAll } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { preserveTestState } from './setup';
// State folder and POLYGATE_NO_DISCOVERY come from tests/setup.ts.
const { startGateway } = await import('../backend/main');
const { settings } = await import('../backend/state');
let gateway: Awaited<ReturnType<typeof startGateway>>, base = '';
let ui = '', restore: ReturnType<typeof preserveTestState>;
beforeAll(async () => {
  restore = preserveTestState();
  ui = mkdtempSync(path.join(os.tmpdir(), 'polygate-csp-ui-'));
  writeFileSync(path.join(ui, 'index.html'), '<!doctype html><title>CSP fixture</title>');
  process.env.POLYGATE_ADMIN_TOKEN = 'csp-secret';
  process.env.POLYGATE_UI_DIST = ui;
  delete process.env.POLYGATE_DASHBOARD_PATH;
  settings.warp = { engine: 'disabled', autoStart: false, pool: 1, rotateMinutes: 0, helperPath: '', endpoint: '' };
  gateway = await startGateway(0); base = `http://127.0.0.1:${gateway.port}`;
});
afterAll(async () => {
  try { await gateway?.close(); }
  finally { try { restore?.(); } finally { if (ui) rmSync(ui, { recursive: true, force: true }); } }
});

test('the dashboard policy lets the page use its inline font (the stamp font is embedded as a data: URL)', async () => {
  const r = await fetch(base + '/'); await r.text();
  expect(r.status).toBe(200);
  const csp = r.headers.get('content-security-policy') || '';
  expect(csp).toContain("default-src 'self'"); expect(csp).toMatch(/font-src [^;]*'self'[^;]*data:/); expect(csp).toContain("frame-ancestors 'none'");
});
