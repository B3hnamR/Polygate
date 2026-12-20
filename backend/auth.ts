import {DesktopGate,FailureGate} from './dashboard/throttle';
export {gateKey,FailureGate} from './dashboard/throttle';
import {issueSession,checkSession} from './dashboard/session';
import { randomBytes, scryptSync, timingSafeEqual } from 'node:crypto';
import { existsSync, unlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type { IncomingMessage } from 'node:http';
import { authPolicy, kdfCrypto, settings, persist, stateDir, deriveKey, dashboardSession, dashboardGate, equal } from './state';
import { hashPasswordNative, verifyPasswordNative } from './kdf-crypto';
import {
  clientIpPolicy,
  dashboardPathPolicy,
  hostAllowedPolicy,
  isHttpsPolicy,
  passwordChangePolicy,
} from './auth-policy';
import { GatewayError } from './queue';
const day = 86400000;
const loopbackHost = /^(127\.0\.0\.1|localhost|\[?::1\]?)$/i;
// Deployment settings come from the environment so the same build runs as a desktop app and as a headless VPS service.
export function serverConfig() {
  const host = process.env.POLYGATE_HOST || '127.0.0.1';
  const list = (process.env.POLYGATE_ALLOWED_HOSTS || '').split(',').map(x => x.trim().toLowerCase()).filter(Boolean);
  // POLYGATE_TRUST_PROXY=1 trusts one reverse proxy in front; a larger number trusts that many hops (for example a CDN plus a proxy).
  const hops = /^\d+$/.test(process.env.POLYGATE_TRUST_PROXY || '') ? Math.min(10, Number(process.env.POLYGATE_TRUST_PROXY)) : 0;
  // POLYGATE_DASHBOARD_PATH=/polygate serves the dashboard (and, under the same prefix, the API) at https://server/polygate/ instead of the root.
  // A reverse proxy can then forward just that path and leave the rest of the site alone. Empty (the default) keeps everything at the root.
  const dashboardPath = dashboardPathPolicy(process.env.POLYGATE_DASHBOARD_PATH || '', authPolicy);
  return {
    host, dashboardPath, desktop: process.env.POLYGATE_DESKTOP === '1',
    trustProxy: hops > 0, proxyHops: hops,
    // Host-header pinning defends a loopback listener against DNS rebinding; a public listener is protected by login and API keys instead.
    allowAnyHost: list.includes('*') || !loopbackHost.test(host), allowedHosts: list,
    cookieSecure: process.env.POLYGATE_COOKIE_SECURE || 'auto',
  };
}
const bare = (h: string) => h.replace(/^\[|\]$/g, '').toLowerCase();
export const hostAllowed = (hostHeader: string) => {
  const cfg = serverConfig();
  const https = settings.https;
  return hostAllowedPolicy(
    {
      hostHeader,
      allowAnyHost: cfg.allowAnyHost,
      allowedHosts: cfg.allowedHosts,
      httpsActive: Boolean(https && https.mode !== 'off'),
      httpsDomain: https?.domain ?? null,
      httpsIp: https?.ip ?? null,
    },
    authPolicy,
  );
};
// Each proxy appends the address it received the request from, so only the right-hand entries were written by trusted hops; everything
// to the left of them came from the client and can be forged. The left-most entry used to be taken, which reset lockouts on every request.
export function clientIp(req: IncomingMessage) {
  const cfg = serverConfig();
  return clientIpPolicy(
    {
      trustProxy: cfg.trustProxy,
      proxyHops: cfg.proxyHops,
      forwardedFor: String(req.headers['x-forwarded-for'] || ''),
      remoteAddress: String((req as any).socket?.remoteAddress || 'unknown'),
    },
    authPolicy,
  );
}
export const isHttps = (req: IncomingMessage) =>
  isHttpsPolicy(
    {
      socketEncrypted: Boolean((req.socket as any)?.encrypted),
      cookieSecure: serverConfig().cookieSecure,
      trustProxy: serverConfig().trustProxy,
      forwardedProto: String(req.headers['x-forwarded-proto'] || ''),
    },
    authPolicy,
  );
export const loginGate=dashboardGate?new DesktopGate('login',dashboardGate):new FailureGate(5,600000);
export const keyGate=dashboardGate?new DesktopGate('key',dashboardGate):new FailureGate(30,300000);
// --- dashboard password ---
const passwordFile = path.join(stateDir, 'admin-password.txt');
const hashPassword = (password: string, salt = randomBytes(16).toString('hex')) =>
  kdfCrypto
    ? hashPasswordNative(kdfCrypto, password, salt)
    : { salt, hash: scryptSync(password, salt, 32).toString('hex') };
const passwordMatches = (password: string, stored: { salt: string; hash: string }) => {
  if (kdfCrypto) return verifyPasswordNative(kdfCrypto, password, stored.salt, stored.hash);
  const got = Buffer.from(hashPassword(password, stored.salt).hash, 'hex');
  const want = Buffer.from(stored.hash, 'hex');
  return got.length === want.length && timingSafeEqual(got, want);
};
export const passwordManagedByEnv = () => !!process.env.POLYGATE_ADMIN_PASSWORD;
// Resolves the dashboard password at startup: environment, then a stored hash, then a generated one written to the state directory.
export function ensureAdminPassword(adminToken?: string) {
  if (passwordManagedByEnv() || settings.admin?.password) return { generated: false };
  if (serverConfig().desktop || (adminToken && process.env.POLYGATE_ADMIN_TOKEN)) return { generated: false };
  const password = randomBytes(12).toString('base64url');
  settings.admin = { ...settings.admin, epoch: settings.admin?.epoch || 0, password: hashPassword(password) }; persist();
  writeFileSync(passwordFile, password + '\n', { mode: 0o600 });
  return { generated: true, file: passwordFile };
}
export function verifyPassword(password: string, adminToken: string) {
  if (!password) return false;
  const env = process.env.POLYGATE_ADMIN_PASSWORD;
  if (env) return equal(password, env);
  if (settings.admin?.password) return passwordMatches(password, settings.admin.password);
  return equal(password, adminToken); // no password configured: the admin token doubles as the dashboard password
}
export function changePassword(current: string, next: string, adminToken: string, ip: string) {
  const envManaged = passwordManagedByEnv();
  const wait = envManaged ? 0 : loginGate.retryAfter(ip);
  const currentMatches = !envManaged && !wait ? verifyPassword(current, adminToken) : false;
  const decision = passwordChangePolicy(
    { envManaged, retryAfter: wait, currentMatches, nextLen: next.length },
    authPolicy,
  );
  if (!decision.ok) {
    if (decision.error === 'env_managed') throw new GatewayError('The dashboard password is set by POLYGATE_ADMIN_PASSWORD; change it there.', 409);
    if (decision.error === 'rate_limited') throw new GatewayError(`Too many attempts. Try again in ${Math.ceil(wait / 60)} minute(s).`, 429, 'rate_limit_error', wait);
    if (decision.error === 'wrong_password') { loginGate.fail(ip); throw new GatewayError('Current password is incorrect', 403); }
    throw new GatewayError('Use a password of at least 12 characters', 400);
  }
  settings.admin = { password: hashPassword(next), epoch: (settings.admin?.epoch || 0) + 1 }; persist();
  loginGate.clear(ip);
  try { if (existsSync(passwordFile)) unlinkSync(passwordFile); } catch { /* best effort */ }
}
// The local manager's reset (the admin token proves it is on this machine): no current password needed, every signed-in session ends.
export function resetPassword(next: string) {
  if (passwordManagedByEnv()) throw new GatewayError('The dashboard password is set by POLYGATE_ADMIN_PASSWORD; change it there.', 409);
  if (next.length < 12) throw new GatewayError('Use a password of at least 12 characters', 400);
  settings.admin = { password: hashPassword(next), epoch: (settings.admin?.epoch || 0) + 1 }; persist();
}
export function signOutEverywhere() { settings.admin = { ...settings.admin, epoch: (settings.admin?.epoch || 0) + 1 }; persist(); }
// --- signed session cookie (stateless, survives restarts, revoked by bumping the epoch) ---
const sessionKey = () => deriveKey('polygate-session');
export function createSession(days=7){
  return issueSession(sessionKey(),Date.now()+days*day,settings.admin?.epoch||0,dashboardSession);
}
export function sessionValid(value:string){
  return !!value&&checkSession(sessionKey(),value,Date.now(),settings.admin?.epoch||0,dashboardSession);
}
const sessionName = 'polygate_session';
export const sessionCookie = (value: string, secure: boolean, maxAgeSeconds = 7 * 86400) => `${sessionName}=${value}; HttpOnly; SameSite=Strict; Path=${serverConfig().dashboardPath || '/'}; Max-Age=${maxAgeSeconds}${secure ? '; Secure' : ''}`;
export function readSession(req: IncomingMessage) { return String(req.headers.cookie || '').split(';').map(x => x.trim()).find(x => x.startsWith(sessionName + '='))?.slice(sessionName.length + 1) || ''; }
// Actions that hand every stored secret out, or replace all settings, ask for the dashboard password again in server mode: a stolen session cookie is not enough.
// The desktop app (loopback, no password) and the local manager (it holds the admin token) are not asked.
let knownAdminToken = '';
export const rememberAdminToken = (value: string) => { knownAdminToken = value; };
export function requirePassword(req: IncomingMessage, password: unknown) {
  if (serverConfig().desktop || (req as any).polygateManager === true) return;
  const ip = clientIp(req); const wait = loginGate.retryAfter(ip);
  if (wait) throw new GatewayError(`Too many attempts. Try again in ${Math.ceil(wait / 60)} minute(s).`, 429, 'rate_limit_error', wait);
  if (!verifyPassword(String(password || ''), knownAdminToken)) { loginGate.fail(ip); throw new GatewayError('Enter the dashboard password to confirm this.', 403, 'authentication_error'); }
  loginGate.clear(ip);
}
