import { afterEach, beforeEach, describe, expect, mock, spyOn, test } from 'bun:test';
import { verifyFreebuffProbe } from '../scripts/freebuff-probe-contract';
import {
  buildFreebuffProbeSnapshot,
  projectFreebuffProbe,
} from '../backend/providers/freebuff/probe-state';
import {
  __resetFreebuffRuntimePool,
  addFreebuffAccount,
  freebuffAccounts,
  freebuffState,
  removeFreebuffAccount,
} from '../backend/providers/freebuff/pool';
import { probeAllFreebuffAccounts, probeFreebuffAccount } from '../backend/providers/freebuff/balance';
import * as stateMod from '../backend/state';

const FORBIDDEN_KEYS = [
  'token',
  'cookie',
  'instanceId',
  'instance_id',
  'fingerprintId',
  'fingerprintHash',
  'email',
  'userId',
  'name',
  'countryBlockReason',
  'message',
  'error',
];

function startFixtureServer(handler: (url: URL, req: Request) => Response | Promise<Response>) {
  return Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: (req) => handler(new URL(req.url), req),
  });
}

let savedFreebuffState: {
  accounts: any[];
  catalogEnabled: boolean | undefined;
  baseUrl: string | undefined;
  webHost: string | undefined;
};

beforeEach(() => {
  const f = freebuffState();
  savedFreebuffState = {
    accounts: [...f.accounts],
    catalogEnabled: f.catalogEnabled,
    baseUrl: f.baseUrl,
    webHost: f.webHost,
  };
  f.accounts = [];
  f.catalogEnabled = false;
  __resetFreebuffRuntimePool();
});

afterEach(() => {
  mock.restore();
  const f = freebuffState();
  f.accounts = savedFreebuffState.accounts;
  f.catalogEnabled = savedFreebuffState.catalogEnabled;
  f.baseUrl = savedFreebuffState.baseUrl;
  f.webHost = savedFreebuffState.webHost;
  __resetFreebuffRuntimePool();
});

describe('Freebuff native probe projection', () => {
  test('matches TS reference across synthetic cookie and bearer cases', () => {
    const count = verifyFreebuffProbe((input, out) => {
      const req = JSON.parse(input.toString());
      expect(req.op).toBe('probe');
      for (const key of FORBIDDEN_KEYS) {
        expect(req.snapshot).not.toHaveProperty(key);
      }
      return out.write(JSON.stringify(projectFreebuffProbe(req.snapshot)));
    });
    expect(count).toBe(18);
  });

  test('rejects malformed native replies without mutating caller inputs', () => {
    const snapshot = buildFreebuffProbeSnapshot(
      'bearer',
      { wallet: { balance: 42 } },
      { status: 'active', expiresAt: '2030-01-01T00:00:00Z' },
      1000,
    );
    const badReplies = [
      { ok: true, status: 'error', errorKind: null, blockedReason: null, patch: { sessionStatus: 'active', status: 'error', checkedAt: 1000 } },
      { ok: true, status: 'ok', errorKind: null, blockedReason: null, patch: { sessionStatus: 'active', status: 'ok', checkedAt: 1000, token: 'leak' } },
      { ok: true, status: 'ok', errorKind: null, blockedReason: null, patch: { sessionStatus: 'active', status: 'ok', checkedAt: 999 } },
      { ok: false, status: 'error', errorKind: 'country_blocked', blockedReason: 'country_blocked', patch: { sessionStatus: 'banned', status: 'error', checkedAt: 1000 } },
      { ok: true, status: 'ok', errorKind: null, blockedReason: null, patch: { sessionStatus: 'active', status: 'ok', checkedAt: 1000, streak: { streak: 'bad', todayUsed: false, checkedAt: 1000 } } },
      { ok: true, status: 'ok', errorKind: null, blockedReason: null, patch: { sessionStatus: 'active', status: 'ok', checkedAt: 1000, cloudTurns: { enabled: true, arm: 42, checkedAt: 1000 } } },
    ];
    for (const reply of badReplies) {
      expect(() =>
        projectFreebuffProbe(snapshot, (_input, out) => out.write(JSON.stringify(reply))),
      ).toThrow('Invalid native Freebuff probe update.');
    }
    expect(snapshot.previous).toEqual({ wallet: { balance: 42 } });
  });

  test('cookie probe merges partial data, preserves economy, and redacts countryBlockReason', async () => {
    const server = startFixtureServer((url) => {
      if (url.pathname === '/api/web/freebuff-session') {
        return Response.json({
          status: 'active',
          accessTier: 'plus',
          countryCode: 'ZZ',
          countryBlockReason: 'Blocked for __Secure-next-auth.session-token=supersecretcookie',
          freebucks: { daily: { limit: 20, spent: 5 } },
          rateLimitsByModel: { m1: { remaining: 3 } },
        });
      }
      if (url.pathname === '/api/auth/session') {
        return Response.json({
          user: { id: 'u1', email: 'u1@example.test', name: 'Alice' },
        });
      }
      return new Response('not found', { status: 404 });
    });
    try {
      const f = freebuffState();
      f.webHost = `http://127.0.0.1:${server.port}`;
      const { account } = addFreebuffAccount({
        token: '__Secure-next-auth.session-token=supersecretcookie',
        name: 'web-1',
        kind: 'cookie',
        persistVault: false,
      });
      account.freebucks = { wallet: { balance: 9 } };
      const res = await probeFreebuffAccount(account, 'direct');
      expect(res.ok).toBe(false);
      expect(account.status).toBe('error');
      expect(account.email).toBe('u1@example.test');
      expect(account.userId).toBe('u1');
      expect(account.name).toBe('Alice');
      expect(account.dailyRemaining).toBe(15);
      expect(account.freebucks?.wallet?.balance).toBe(9);
      expect(account.rateLimitsByModel).toEqual({ m1: { remaining: 3 } });
      expect(account.lastError).toContain('[redacted]');
      expect(account.lastError).not.toContain('supersecretcookie');
    } finally {
      server.stop(true);
    }
  });

  test('bearer probe handles expired timestamp, blocked status, and malformed extras', async () => {
    const server = startFixtureServer((url) => {
      if (url.pathname === '/api/v1/freebuff/session') {
        return Response.json({
          status: ' disabled ',
          instance_id: 'inst-keep-local',
          expires_at: '2020-01-01T00:00:00Z',
          access_tier: 'free',
          country_code: 'IR',
          message: 'Bearer secret_pat_123456 blocked',
          freebucks: { balance: 0 },
        });
      }
      if (url.pathname === '/api/v1/me') {
        return Response.json({ id: 'usr-9', email: 'b@example.test' });
      }
      return new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } });
    });
    try {
      const f = freebuffState();
      f.baseUrl = `http://127.0.0.1:${server.port}`;
      const { account } = addFreebuffAccount({
        token: 'cb_pat_bearer_blocked_123456',
        name: 'pat-1',
        kind: 'bearer',
        persistVault: false,
      });
      const res = await probeFreebuffAccount(account, 'direct');
      expect(res.ok).toBe(false);
      expect(account.status).toBe('error');
      expect(account.sessionStatus).toBe(' disabled ');
      expect(account.instanceId).toBe('inst-keep-local');
      expect(account.expiresAt).toBe('2020-01-01T00:00:00Z');
      expect(account.freebucksBalance).toBe(0);
      expect(account.userId).toBe('usr-9');
      expect(account.email).toBe('b@example.test');
      expect(account.lastError).toContain('[redacted]');
      expect(account.lastError).not.toContain('secret_pat_123456');
    } finally {
      server.stop(true);
    }
  });

  test('account removal during in-flight refresh prevents mutation, catalog fetch, and persist', async () => {
    let targetId = '';
    const server = startFixtureServer(async (url) => {
      if (url.pathname === '/api/v1/freebuff/session') {
        if (targetId && freebuffAccounts().some((a) => a.id === targetId)) {
          removeFreebuffAccount(targetId);
        }
        return Response.json({
          status: 'active',
          instance_id: 'inst-after-remove',
          freebucks: { balance: 99 },
        });
      }
      return Response.json({});
    });
    try {
      const f = freebuffState();
      f.baseUrl = `http://127.0.0.1:${server.port}`;
      f.catalogEnabled = true;
      const { account } = addFreebuffAccount({
        token: 'cb_pat_remove_during_probe_123456',
        name: 'pat-remove',
        kind: 'bearer',
        persistVault: false,
      });
      targetId = account.id;
      const persistSpy = spyOn(stateMod, 'persist').mockImplementation(() => {});
      const res = await probeFreebuffAccount(account, 'direct');
      expect(res.ok).toBe(false);
      expect((res as any).removed).toBe(true);
      expect(account.instanceId).toBeUndefined();
      expect(account.freebucksBalance).toBeUndefined();
      expect(account.checkedAt).toBeUndefined();
      // Only removeFreebuffAccount called persist(), not probeFreebuffAccount.
      expect(persistSpy.mock.calls.length).toBeLessThanOrEqual(1);
    } finally {
      server.stop(true);
    }
  });

  test('persistence failure on success path propagates without flipping status or double writing', async () => {
    const server = startFixtureServer((url) => {
      if (url.pathname === '/api/web/freebuff-session') {
        return Response.json({
          status: 'active',
          accessTier: 'free',
          freebucks: { balance: 25 },
        });
      }
      return Response.json({});
    });
    try {
      const f = freebuffState();
      f.webHost = `http://127.0.0.1:${server.port}`;
      const { account } = addFreebuffAccount({
        token: '__Secure-next-auth.session-token=persistfailcookie',
        name: 'web-persist',
        kind: 'cookie',
        persistVault: false,
      });
      let calls = 0;
      spyOn(stateMod, 'persist').mockImplementation(() => {
        calls++;
        throw new Error('disk full');
      });
      await expect(probeFreebuffAccount(account, 'direct')).rejects.toThrow('disk full');
      expect(calls).toBe(1);
      expect(account.status).toBe('ok');
      expect(account.lastError).toBe('');
      expect(account.freebucksBalance).toBe(25);
    } finally {
      server.stop(true);
    }
  });

  test('probeAllFreebuffAccounts snapshots accounts and handles upstream error redaction', async () => {
    const server = startFixtureServer(() => new Response('boom cb_pat_err_secret_123456', { status: 500 }));
    try {
      const f = freebuffState();
      f.baseUrl = `http://127.0.0.1:${server.port}`;
      const a1 = addFreebuffAccount({
        token: 'cb_pat_err_secret_123456',
        name: 'pat-a',
        kind: 'bearer',
        persistVault: false,
      }).account;
      const a2 = addFreebuffAccount({
        token: 'cb_pat_err_second_654321',
        name: 'pat-b',
        kind: 'bearer',
        persistVault: false,
      }).account;
      const summary = await probeAllFreebuffAccounts('direct');
      expect(summary).toEqual({ total: 2, ok: 0, failed: 2 });
      expect(a1.status).toBe('error');
      expect(a2.status).toBe('error');
      expect(a1.lastError).toContain('[redacted]');
      expect(a1.lastError).not.toContain('cb_pat_err_secret_123456');
      expect(a1.lastErrAt).toBeGreaterThan(0);
    } finally {
      server.stop(true);
    }
  });
});
