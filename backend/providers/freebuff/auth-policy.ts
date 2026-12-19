import crypto from 'node:crypto';
import { transform, type ProviderBridge } from '../native-transform';

const LOOPBACK_DOMAIN = 'freebuff-cli-login-bind:v1';
const CLI_LOGIN_BIND_PARAM = 'cli_bind';
const CHALLENGE_TOKEN_RE = /^[A-Za-z0-9_-]{43}$/;
const PORT_RE = /^[1-9][0-9]{3,4}$/;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callAuth(command: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Freebuff auth policy result.');
  return { result: transform({ op: 'auth', command }, bridge, invalid), invalid };
}

export function loopbackPortPolicy(value: unknown, bridge?: ProviderBridge): number | null {
  const native = callAuth({ op: 'loopback_port', value: value ?? null }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.port !== null && !Number.isInteger(native.result.port))
    ) {
      throw native.invalid();
    }
    return native.result.port;
  }
  if (typeof value !== 'string' && typeof value !== 'number') return null;
  const text = String(value);
  if (!PORT_RE.test(text)) return null;
  const port = Number(text);
  return port >= 1024 && port <= 65_535 ? port : null;
}

export function isChallengePolicy(value: unknown, bridge?: ProviderBridge): boolean {
  const native = callAuth({ op: 'is_challenge', value: value ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  return typeof value === 'string' && CHALLENGE_TOKEN_RE.test(value);
}

export function bindProofPolicy(
  fingerprintHash: string,
  challenge: string,
  bridge?: ProviderBridge,
): string {
  const native = callAuth(
    { op: 'bind_proof', fingerprint_hash: fingerprintHash, challenge },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.proof !== 'string') {
      throw native.invalid();
    }
    return native.result.proof;
  }
  return crypto
    .createHmac('sha256', fingerprintHash)
    .update(`${LOOPBACK_DOMAIN}\n${challenge}`)
    .digest('base64url');
}

export function verifyBindProofPolicy(
  fingerprintHash: string,
  challenge: unknown,
  proof: unknown,
  bridge?: ProviderBridge,
): boolean {
  const native = callAuth(
    {
      op: 'verify_bind_proof',
      fingerprint_hash: fingerprintHash,
      challenge: challenge ?? null,
      proof: proof ?? null,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  if (!fingerprintHash || !isChallengePolicy(challenge)) return false;
  if (typeof proof !== 'string' || !CHALLENGE_TOKEN_RE.test(proof)) return false;
  const expected = Buffer.from(bindProofPolicy(fingerprintHash, challenge as string), 'utf8');
  const actual = Buffer.from(proof, 'utf8');
  return expected.length === actual.length && crypto.timingSafeEqual(expected, actual);
}

export function confirmRedirectPolicy(
  hostedLoginUrl: string,
  fingerprintHash: string,
  challenge: string,
  bridge?: ProviderBridge,
): { ok: true; url: string } | { ok: false; error: string } {
  const native = callAuth(
    {
      op: 'confirm_redirect',
      hosted_login_url: hostedLoginUrl,
      fingerprint_hash: fingerprintHash,
      challenge,
    },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.url !== 'string') throw native.invalid();
    return { ok: true, url: r.url };
  }
  let url: URL;
  try {
    url = new URL(hostedLoginUrl);
  } catch {
    return { ok: false, error: 'Invalid hosted login URL' };
  }
  url.pathname = '/onboard';
  url.hash = '';
  url.searchParams.set(CLI_LOGIN_BIND_PARAM, bindProofPolicy(fingerprintHash, challenge));
  return { ok: true, url: url.toString() };
}

export function isOwnLoopbackHostPolicy(
  host: string | null,
  port: number,
  bridge?: ProviderBridge,
): boolean {
  const native = callAuth({ op: 'is_own_loopback_host', host, port }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ok !== 'boolean') {
      throw native.invalid();
    }
    return native.result.ok;
  }
  return host === `127.0.0.1:${port}` || host === `localhost:${port}`;
}

export function withCliFlowAttributionPolicy(
  loginUrl: string,
  cliFlowId: string,
  bridge?: ProviderBridge,
): string {
  const native = callAuth(
    { op: 'with_cli_flow_attribution', login_url: loginUrl, cli_flow_id: cliFlowId },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.url !== 'string') {
      throw native.invalid();
    }
    return native.result.url;
  }
  try {
    const u = new URL(loginUrl);
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return loginUrl;
    u.searchParams.set('cli_flow', cliFlowId);
    return u.toString();
  } catch {
    return loginUrl;
  }
}
