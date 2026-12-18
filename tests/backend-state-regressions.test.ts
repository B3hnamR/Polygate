import { afterEach, expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { preserveTestState } from './setup';
import { settings, models, saveModel, removeModels, redactError, writeFileAtomic } from '../backend/state';
import { hostAllowed, loginGate, rememberAdminToken, requirePassword } from '../backend/auth';
import { createBackup, openBackup, restoreBackup } from '../backend/backup';
import { cleanServer, reconnect, stopMcp } from '../backend/mcp';

const restore = preserveTestState();
const restoreGate = loginGate.__captureTestState();
afterEach(() => { stopMcp(); restore(); restoreGate(); });

test('bulk model deletion prevents an outstanding check from resurrecting a removed provider', () => {
  const m = { id: 'removed/model', providerId: 'removed' } as any;
  saveModel(m); removeModels('removed'); saveModel(m);
  expect(models.has(m.id)).toBe(false);
  const fresh = { ...m }; saveModel(fresh); expect(models.get(m.id)).toBe(fresh);
});

test('failed atomic rename cleans the temporary file and preserves the destination', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'pg-atomic-'));
  try {
    const target = path.join(dir, 'destination'); mkdirSync(target);
    expect(() => writeFileAtomic(target, 'candidate')).toThrow();
    expect(readdirSync(dir)).toEqual(['destination']);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test('redaction tolerates absent optional secrets and removes the webhook URL', () => {
  settings.providers = [{ id: 'legacy' } as any];
  settings.notify = { webhookUrl: 'https://hooks.example/secret-webhook' } as any;
  expect(redactError('failed at https://hooks.example/secret-webhook')).toBe('failed at [redacted]');
});

test('IPv6 bind and allowed hosts retain host pinning', () => {
  process.env.POLYGATE_HOST = '::1'; process.env.POLYGATE_ALLOWED_HOSTS = '2001:db8::1';
  delete settings.https;
  expect(hostAllowed('[::1]:4317')).toBe(true);
  expect(hostAllowed('[2001:db8::1]:4317')).toBe(true);
  expect(hostAllowed('attacker.example:4317')).toBe(false);
});

test('successful sensitive-action verification clears prior password failures', () => {
  delete process.env.POLYGATE_DESKTOP; delete settings.admin;
  rememberAdminToken('confirmation-secret'); loginGate.reset();
  const req = { headers: {}, socket: { remoteAddress: '192.0.2.100' } } as any;
  for (let i = 0; i < 4; i++) loginGate.fail('192.0.2.100');
  requirePassword(req, 'confirmation-secret'); loginGate.fail('192.0.2.100');
  expect(loginGate.retryAfter('192.0.2.100')).toBe(0);
});

test('restore rejects malformed MCP and duplicate identities before changing state', () => {
  const pass = 'regression passphrase';
  for (const mcp of [{ enabled: true }, { servers: [null] }, { servers: [{ id: 's', name: 's', transport: 'unknown' }] }]) {
    settings.mcp = mcp as any; const backup = createBackup(pass);
    expect(() => openBackup(backup.content, pass)).toThrow('usable MCP');
  }
  delete settings.mcp;
  settings.routes.push({ ...settings.routes[0] });
  expect(() => openBackup(createBackup(pass).content, pass)).toThrow('duplicate ids');
});

test('remote restore of a pre-MCP backup preserves current local programs', () => {
  delete settings.mcp; const backup = createBackup('regression passphrase');
  const local = { id: 'local', name: 'local', enabled: false, transport: 'stdio', command: 'must-not-run' } as const;
  settings.mcp = { enabled: false, builtin: true, servers: [local] };
  restoreBackup(backup.content, 'regression passphrase', false);
  expect(settings.mcp?.servers).toEqual([local]);
});

test('edited percent-encoded MCP masks restore query secrets only on the same origin', () => {
  const saved = { id: 'remote', name: 'remote', enabled: false, transport: 'http', url: 'https://mcp.example/path?api_key=fixture-secret', routeId: 'direct' } as const;
  const masked = encodeURIComponent('\u2022'.repeat(8));
  const result = cleanServer({ url: `https://mcp.example/edited?api_key=${masked}` }, saved, false);
  expect(new URL(result.url!).searchParams.get('api_key')).toBe('fixture-secret');
  expect(() => cleanServer({ url: `https://other.example/edited?api_key=${masked}` }, saved, false)).toThrow('again');
});

test('reconnect refuses a disabled hub even with an enabled server', async () => {
  settings.mcp = { enabled: false, builtin: true, servers: [{ id: 's', name: 's', enabled: true, transport: 'http', url: 'http://127.0.0.1:1' }] };
  await expect(reconnect('s')).rejects.toThrow('hub on');
});

test('read-only imports do not create state or migrate a legacy database on disk', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'pg-inspect-'));
  const stateModule = path.resolve(import.meta.dir, '../backend/state.ts');
  const inspect = async (state: string) => {
    const proc = Bun.spawn([process.execPath, '-e', `await import(${JSON.stringify(stateModule)});`], { env: { ...process.env, POLYGATE_STATE: state, POLYGATE_READ_ONLY_STATE: '1' }, stdout: 'pipe', stderr: 'pipe' });
    const error = await new Response(proc.stderr).text();
    expect(await proc.exited, error).toBe(0);
  };
  try {
    await inspect(path.join(dir, 'missing')); expect(readdirSync(dir)).toEqual([]);
    writeFileSync(path.join(dir, 'vault.key'), Buffer.alloc(32, 1));
    const file = path.join(dir, 'activity.sqlite'); const legacy = new Database(file);
    legacy.exec('CREATE TABLE requests (id TEXT PRIMARY KEY,time INTEGER,model TEXT,provider TEXT,protocol TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT); INSERT INTO requests(time,status) VALUES (1,200)'); legacy.close();
    const before = readFileSync(file); await inspect(dir); expect(readFileSync(file)).toEqual(before);
    const check = new Database(file, { readonly: true });
    try { expect((check.query('PRAGMA table_info(requests)').all() as any[]).some(c => c.name === 'fault')).toBe(false); } finally { check.close(); }
    expect(readdirSync(dir).sort()).toEqual(['activity.sqlite', 'vault.key']);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test('password bootstrap never falls back to disk when an online listener refuses missing or wrong credentials', async () => {
  const seen: string[] = [];
  const server = Bun.serve({ port: 0, hostname: '127.0.0.1', fetch(req) { seen.push(req.headers.get('authorization') || ''); return Response.json({ error: { message: 'Wrong credentials' } }, { status: 401 }); } });
  const manager = path.resolve(import.meta.dir, '../backend/manage.ts');
  try {
    for (const token of ['', 'wrong-admin-token']) {
      const dir = mkdtempSync(path.join(os.tmpdir(), 'pg-password-online-'));
      try {
        const env: Record<string, string | undefined> = { ...process.env, POLYGATE_STATE: dir, POLYGATE_PORT: String(server.port) };
        delete env.POLYGATE_ADMIN_PASSWORD; delete env.POLYGATE_ADMIN_TOKEN;
        if (token) writeFileSync(path.join(dir, 'admin-token'), token);
        const child = Bun.spawn([process.execPath, manager, 'password', '--stdin'], { env, stdin: new Blob(['bootstrap-password-123']), stdout: 'pipe', stderr: 'pipe' });
        const error = await new Response(child.stderr).text();
        expect(await child.exited).toBe(1); expect(error).toContain('running gateway refused the reset (401)');
        expect(readdirSync(dir)).toEqual(token ? ['admin-token'] : []);
      } finally { rmSync(dir, { recursive: true, force: true }); }
    }
    expect(seen).toEqual(['Bearer', 'Bearer wrong-admin-token']);
  } finally { server.stop(true); }
});
