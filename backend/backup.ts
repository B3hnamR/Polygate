import { retireWorkspace } from './storage/retired';
import { scryptSync, randomBytes, createCipheriv, createDecipheriv } from 'node:crypto';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { GatewayError } from './queue';
import { backupPolicy, kdfCrypto, settings, snapshotVault, writeVault, stateDir, initialSettings, withBuiltIns } from './state';
import { openBackupNative, sealBackupNative } from './kdf-crypto';
import { checkPassphraseLenPolicy, validateBackupEnvelopePolicy, validateBackupSettingsShapePolicy } from './backup-policy';
import { version } from './version';
import type { Settings } from './types';
// A backup is the settings (providers and their keys, routes and relay tokens, client keys, chains, MCP servers, preferences) in one file,
// encrypted with a passphrase chosen at export time, so it can be restored on another computer. The saved settings file on disk is tied to
// that machine's vault.key and cannot be moved on its own.
// Not in the file: the dashboard password, HTTPS certificates, the WARP registration, the request log and the proxy pool's health data.
const FORMAT = 'polygate-backup';
const KDF = { N: 1 << 15, r: 8, p: 1 };
const key = (passphrase: string, salt: Buffer, params = KDF) => scryptSync(passphrase, salt, 32, { N: params.N, r: params.r, p: params.p, maxmem: 128 * 1024 * 1024 });
const checkPassphrase = (value: unknown) => { const p = String(value ?? ''); if (!checkPassphraseLenPolicy(p.length, backupPolicy)) throw new GatewayError('Choose a passphrase of at least 8 characters', 400); return p; };

export function createBackup(rawPassphrase: unknown) {
  const passphrase = checkPassphrase(rawPassphrase);
  const { admin: _password, ...rawContent } = settings;
  const content = { ...rawContent, routes: rawContent.routes.filter(r => !r.ephemeral) };
  const plaintext = JSON.stringify(content);
  const sealed = kdfCrypto
    ? sealBackupNative(kdfCrypto, passphrase, plaintext)
    : (() => {
      const salt = randomBytes(16), iv = randomBytes(12); const c = createCipheriv('aes-256-gcm', key(passphrase, salt), iv);
      const body = Buffer.concat([c.update(plaintext), c.final()]);
      return { kdf: { name: 'scrypt' as const, ...KDF, salt: salt.toString('base64') }, iv: iv.toString('base64'), tag: c.getAuthTag().toString('base64'), data: body.toString('base64') };
    })();
  const file = { format: FORMAT, version: 1, created: new Date().toISOString(), app: version, ...sealed };
  return { filename: `polygate-backup-${new Date().toISOString().slice(0, 10)}.pgbackup`, content: JSON.stringify(file), providers: content.providers.length, routes: content.routes.length, keys: content.keys.length };
}

// Opens a backup file. A wrong passphrase and a damaged file are told apart only as far as the cipher allows; both say the same thing.
export function openBackup(raw: unknown, rawPassphrase: unknown): Settings {
  const passphrase = checkPassphrase(rawPassphrase); let file: any;
  try { file = JSON.parse(String(raw)); } catch { throw new GatewayError('That is not a Polygate backup file', 400); }
  const params = { N: Number(file?.kdf?.N), r: Number(file?.kdf?.r), p: Number(file?.kdf?.p) };
  const envCheck = validateBackupEnvelopePolicy({ format: String(file?.format ?? ''), version: Number(file?.version), hasKdf: Boolean(file?.kdf), hasData: typeof file?.data === 'string', kdfN: params.N, kdfR: params.r, kdfP: params.p }, backupPolicy);
  if (!envCheck.ok) throw new GatewayError(envCheck.error === 'unsupported_kdf' ? 'That backup uses settings this version does not support' : 'That is not a Polygate backup file', 400);
  let text: string;
  if (kdfCrypto) {
    const opened = openBackupNative(kdfCrypto, passphrase, params, { salt: String(file.kdf.salt ?? ''), iv: String(file.iv ?? ''), tag: String(file.tag ?? ''), data: String(file.data ?? '') });
    if (!opened.ok) throw new GatewayError(opened.error === 'unsupported_kdf' ? 'That backup uses settings this version does not support' : 'Wrong passphrase, or the backup file is damaged', 400);
    text = opened.plaintext;
  } else {
    try {
      const d = createDecipheriv('aes-256-gcm', key(passphrase, Buffer.from(file.kdf.salt, 'base64'), params), Buffer.from(file.iv, 'base64')); d.setAuthTag(Buffer.from(file.tag, 'base64'));
      text = Buffer.concat([d.update(Buffer.from(file.data, 'base64')), d.final()]).toString();
    } catch { throw new GatewayError('Wrong passphrase, or the backup file is damaged', 400); }
  }
  let parsed: any; try { parsed = JSON.parse(text); } catch { throw new GatewayError('The backup could not be read', 400); }
  const isPlain = Boolean(parsed && typeof parsed === 'object' && !Array.isArray(parsed));
  const providersValid = isPlain && Array.isArray(parsed.providers) && parsed.providers.every((p: any) => p && typeof p.id === 'string');
  const routesValid = isPlain && Array.isArray(parsed.routes) && parsed.routes.every((r: any) => r && typeof r.id === 'string' && typeof r.kind === 'string');
  const keysValid = isPlain && Array.isArray(parsed.keys) && parsed.keys.every((k: any) => k && typeof k.id === 'string' && typeof k.value === 'string');
  const mcpPresent = isPlain && parsed.mcp !== undefined;
  let mcpValid = true;
  let mcpIds: string[] = [];
  let mcpNames: string[] = [];
  if (mcpPresent) {
    const m = parsed.mcp;
    mcpValid = Boolean(m && typeof m === 'object' && Array.isArray(m.servers) && m.servers.every((s: any) => s && typeof s.id === 'string' && typeof s.name === 'string' && ['stdio', 'http', 'sse'].includes(s.transport) && (s.transport === 'stdio' ? typeof s.command === 'string' : typeof s.url === 'string')));
    if (mcpValid) {
      for (const s of m.servers) {
        for (const field of ['args', 'keys', 'disabledTools']) if (s[field] !== undefined && (!Array.isArray(s[field]) || s[field].some((v: unknown) => typeof v !== 'string'))) mcpValid = false;
        for (const field of ['headers', 'env']) if (s[field] !== undefined && (!s[field] || typeof s[field] !== 'object' || Array.isArray(s[field]) || Object.values(s[field]).some(v => typeof v !== 'string'))) mcpValid = false;
      }
      mcpIds = m.servers.map((s: any) => s.id);
      mcpNames = m.servers.map((s: any) => s.name);
    }
  }
  const shape = validateBackupSettingsShapePolicy({
    isPlainObject: isPlain,
    hasProto: isPlain && Object.hasOwn(parsed, '__proto__'),
    providersValid,
    providerIds: providersValid ? parsed.providers.map((p: any) => p.id) : [],
    routesValid,
    routeIds: routesValid ? parsed.routes.map((r: any) => r.id) : [],
    keysValid,
    keyIds: keysValid ? parsed.keys.map((k: any) => k.id) : [],
    maxConcurrent: isPlain ? parsed.maxConcurrent : undefined,
    maxQueue: isPlain ? parsed.maxQueue : undefined,
    timeoutMs: isPlain ? parsed.timeoutMs : undefined,
    retries: isPlain ? parsed.retries : undefined,
    mcpPresent,
    mcpValid,
    mcpIds,
    mcpNames,
  }, backupPolicy);
  if (!shape.ok) {
    const messages = {
      unusable_settings: 'The backup does not hold usable settings',
      duplicate_ids: 'The backup contains duplicate ids',
      invalid_queue: 'The backup does not hold usable queue settings',
      invalid_mcp: 'The backup does not hold usable MCP settings',
      duplicate_mcp: 'The backup contains duplicate MCP servers',
    };
    throw new GatewayError(messages[shape.error!], 400);
  }
  const next = withBuiltIns({ ...initialSettings(), ...parsed, routes: parsed.routes.filter((r: any) => !r.ephemeral) });
  if (!next.routes.some(r => r.id === 'direct')) next.routes.unshift(initialSettings().routes[0]);
  return next;
}

// Replaces the running settings with the backup's. The dashboard password stays as it is, so a restore cannot lock anyone out.
// A session that cannot manage this machine (a remote dashboard) does not bring in local programs the backup lists (MCP programs, the WARP helper): it could otherwise start commands here.
export function restoreBackup(raw: unknown, passphrase: unknown, canRunLocal: boolean) {
  const next = retireWorkspace(openBackup(raw, passphrase));
  // The WARP helper is a program the gateway starts: only a session that manages this machine may change which one (see checkHelperPath).
  if (!canRunLocal && next.warp) next.warp = { ...next.warp, helperPath: settings.warp?.helperPath || '' };
  if (!canRunLocal && next.zai?.generator) {
    next.zai = { ...next.zai, generator: { ...next.zai.generator, pythonExe: settings.zai?.generator?.pythonExe || '', zcodeautoDir: settings.zai?.generator?.zcodeautoDir || '' } };
  }
  if (!canRunLocal && next.deepai) {
    const keepHelper = settings.deepai?.proofHelper || '';
    const keepMode = settings.deepai?.proofMode === 'helper' ? next.deepai.proofMode : (next.deepai.proofMode === 'helper' ? 'off' : next.deepai.proofMode);
    next.deepai = { ...next.deepai, proofHelper: keepHelper, proofMode: keepMode };
  }
  if (!canRunLocal && next.freebuff) {
    if (settings.freebuff?.deviceWorker) {
      next.freebuff = { ...next.freebuff, deviceWorker: { ...settings.freebuff.deviceWorker } };
    } else if (next.freebuff.deviceWorker) {
      delete next.freebuff.deviceWorker;
    }
    if (next.freebuff.workspace) {
      if (settings.freebuff?.workspace?.pendingPath) {
        next.freebuff.workspace = { ...next.freebuff.workspace, pendingPath: settings.freebuff.workspace.pendingPath };
      } else {
        delete next.freebuff.workspace.pendingPath;
      }
    }
  }
  if (!canRunLocal) {
    const local = (settings.mcp?.servers || []).filter(s => s.transport === 'stdio');
    if (next.mcp || local.length) next.mcp = { ...(next.mcp || settings.mcp!), servers: [...(next.mcp?.servers || []).filter(s => s.transport !== 'stdio' && !local.some(l => l.id === s.id || l.name === s.name)), ...local] };
  }
  // This machine's HTTPS listener stays as it is: its certificates are not in the backup, so the source's HTTPS settings would point at
  // files that do not exist here (or remove a listener this machine has). Moving HTTPS is a separate step on the HTTPS page.
  if (settings.https) next.https = settings.https; else delete next.https;
  const keep = settings.admin; if (keep) next.admin = keep; else delete next.admin;
  const before = path.join(stateDir, 'settings.vault.before-restore-' + Date.now());
  const vault = path.join(stateDir, 'settings.vault'); if (existsSync(vault)) snapshotVault(before);
  // The candidate is written to disk first. Only once it is saved does it replace the running settings, so a failed write changes nothing:
  // requests keep the settings they had, and no later save can make a half-applied restore permanent.
  writeVault(next);
  for (const k of Object.keys(settings)) delete (settings as any)[k];
  Object.assign(settings, next);
  return { providers: settings.providers.length, routes: settings.routes.length, keys: settings.keys.length, kept: path.basename(before) };
}
