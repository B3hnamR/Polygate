import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { promisify } from 'node:util';
import { parseSocksUrl, socksBridge } from '../../socks-bridge';
import { ZAI_BASE, ZAI_ID, settings } from '../../state';
import { networkFetch, routeForProvider } from '../../transport';
import { zaiSender } from '../native-transport';
import { APP_VERSION, zaiBaseUrl, zaiClientVersion } from './pool';

const execFileAsync = promisify(execFile);

export const MAX_TICKET_TTL_MS = 90_000;
export const SAFETY_MARGIN_MS = 5_000;
export const DEFAULT_SCENE = '11xygtvd';
export const DEFAULT_REGION = 'sgp';
export const DEFAULT_PREFIX = 'no8xfe';

const MINT_OUTPUT_RE = /^\s*([^\s]+)\s+([A-Za-z0-9_-]+)\s*$/;
const PROXY_ENV_KEYS = ['ZAI_PROXY', 'ZAI_CAPTCHA_PROXY', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'NO_PROXY'];

export type CaptchaConfig = { scene: string; region: string; prefix: string; enabled: boolean };
export type CaptchaTicket = { param: string; region: string; mintedAt: number; scene?: string };
export type MintOptions = {
  scene?: string;
  region?: string;
  prefix?: string;
  timeoutMs?: number;
  proxyUrl?: string;
  routeId?: string;
};

export function findMintScript(): string {
  const candidates = [
    ...(typeof (process as any).resourcesPath === 'string'
      ? [
          join((process as any).resourcesPath, 'captcha-mint', 'mint.js'),
          join((process as any).resourcesPath, 'captcha-mint', 'mint.ts'),
        ]
      : []),
    resolve(resolve(import.meta.dir, '../..'), 'captcha-mint', 'mint.js'),
    resolve(resolve(import.meta.dir, '../..'), 'captcha-mint', 'mint.ts'),
    resolve(process.cwd(), 'captcha-mint', 'mint.js'),
    resolve(process.cwd(), 'captcha-mint', 'mint.ts'),
    resolve(resolve(import.meta.dir, '../..'), 'captcha-mint.js'),
    resolve(dirname(resolve(import.meta.dir, '../..')), 'vendor', 'captcha-mint', 'mint.ts'),
    resolve(process.cwd(), 'vendor', 'captcha-mint', 'mint.ts'),
    resolve(dirname(resolve(import.meta.dir, '../..')), 'build', 'captcha-mint.js'),
    resolve(process.cwd(), 'build', 'captcha-mint.js'),
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  return '';
}

export function findBunExecutable(): string {
  const exe = process.execPath || '';
  if (exe && /(?:^|[\\/])bun(?:\.exe)?$/i.test(exe)) return exe;
  const envBun = (process.env.BUN_EXE || process.env.BUN_BIN || '').trim();
  if (envBun) return envBun;
  return 'bun';
}

export async function resolveCaptchaProxy(proxyUrl?: string): Promise<string> {
  const raw = String(proxyUrl || '').trim();
  if (!raw || /^(0|none|null|direct|off|false|no)$/i.test(raw)) return '';
  if (raw.startsWith('socks')) {
    const parsed = parseSocksUrl(raw);
    if (!parsed) throw new Error('Invalid SOCKS proxy URL for captcha mint');
    return await socksBridge(parsed);
  }
  return raw;
}

export async function fetchCaptchaConfig(
  routeId?: string,
  customFetch?: (url: string, init: any) => Promise<Response>
): Promise<CaptchaConfig> {
  const base = (zaiBaseUrl() || ZAI_BASE).replace(/\/$/, '');
  const ver = zaiClientVersion() || APP_VERSION;
  const platform = `${process.platform === 'win32' ? 'win32' : process.platform}-x64`;
  const url = `${base}/client/configs?app_version=${encodeURIComponent(ver)}&platform=${encodeURIComponent(platform)}`;
  try {
    let rid = routeId;
    if (!rid) {
      const p = settings.providers.find(x => x.id === ZAI_ID);
      rid = p ? routeForProvider(p, '').id : 'direct';
    }
    const reqInit = { headers: { 'accept-encoding': 'identity' }, signal: AbortSignal.timeout(15_000), polygateQuiet: true };
    const r = customFetch
      ? await customFetch(url, reqInit)
      : await networkFetch(url, reqInit, rid, zaiSender(url, 'clientConfigs', reqInit.headers));
    if (!r.ok) {
      await r.body?.cancel().catch(() => {});
      return { enabled: true, scene: DEFAULT_SCENE, region: DEFAULT_REGION, prefix: DEFAULT_PREFIX };
    }
    const json: any = await r.json().catch(() => ({}));
    const cfg = json?.data?.configs?.captcha;
    if (cfg && cfg.sceneId && cfg.prefix) {
      return {
        enabled: cfg.enabled !== false,
        scene: String(cfg.sceneId),
        region: String(cfg.region || DEFAULT_REGION),
        prefix: String(cfg.prefix),
      };
    }
  } catch {
    // Fall back to known live scene/prefix defaults if config endpoint fails temporarily.
  }
  return { enabled: true, scene: DEFAULT_SCENE, region: DEFAULT_REGION, prefix: DEFAULT_PREFIX };
}

export function tokenizeCommand(raw: string): string[] {
  const tokens: string[] = [];
  let cur = '';
  let quote: '"' | "'" | '' = '';
  let hasToken = false;
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (quote) {
      if (ch === quote) { quote = ''; hasToken = true; }
      else cur += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      hasToken = true;
    } else if (/\s/.test(ch)) {
      if (hasToken) { tokens.push(cur); cur = ''; hasToken = false; }
    } else {
      cur += ch;
      hasToken = true;
    }
  }
  if (hasToken) tokens.push(cur);
  return tokens;
}

export async function sidecarMint(opts: MintOptions = {}): Promise<CaptchaTicket | null> {
  const forcedParam = (process.env.ZAI_CAPTCHA_PARAM || '').trim();
  if (forcedParam) {
    return {
      param: forcedParam,
      region: (process.env.ZAI_CAPTCHA_REGION || DEFAULT_REGION).trim() || DEFAULT_REGION,
      mintedAt: Date.now(),
      scene: opts.scene || DEFAULT_SCENE,
    };
  }

  let cmd = '';
  let args: string[] = [];
  const envCmd = (process.env.ZAI_CAPTCHA_CMD || '').trim();
  if (envCmd) {
    const parts = tokenizeCommand(envCmd);
    cmd = parts[0] || '';
    args = parts.slice(1);
  } else {
    const script = findMintScript();
    if (!script) return null;
    cmd = findBunExecutable();
    args = ['run', script];
  }
  if (!cmd) return null;

  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v === undefined) continue;
    if (PROXY_ENV_KEYS.includes(k.toUpperCase())) continue;
    env[k] = v;
  }

  const bridgedProxy = opts.proxyUrl ? await resolveCaptchaProxy(opts.proxyUrl).catch(() => '') : '';
  if (bridgedProxy) {
    env.ZAI_CAPTCHA_PROXY = bridgedProxy;
  }
  const scene = (opts.scene || process.env.ZAI_CAPTCHA_SCENE || DEFAULT_SCENE).trim();
  const region = (opts.region || process.env.ZAI_CAPTCHA_REGION || DEFAULT_REGION).trim();
  const prefix = (opts.prefix || process.env.ZAI_CAPTCHA_PREFIX || DEFAULT_PREFIX).trim();
  env.ZAI_CAPTCHA_SCENE = scene;
  env.ZAI_CAPTCHA_REGION = region;
  env.ZAI_CAPTCHA_PREFIX = prefix;
  env.ZAI_APP_VERSION = zaiClientVersion() || APP_VERSION;

  try {
    const { stdout } = await execFileAsync(cmd, args, {
      env,
      timeout: Math.max(5_000, opts.timeoutMs || 45_000),
      maxBuffer: 256 * 1024,
      windowsHide: true,
    });
    const m = MINT_OUTPUT_RE.exec(stdout || '');
    if (!m || m[1].length <= 20) return null;
    return {
      param: m[1],
      region: m[2],
      mintedAt: Date.now(),
      scene,
    };
  } catch {
    return null;
  }
}

export class CaptchaTicketPool {
  private size: number;
  private ttlMs: number;
  private readonly mintFn: (opts?: MintOptions) => Promise<CaptchaTicket | null>;
  private readonly nowFn: () => number;
  private tickets: CaptchaTicket[] = [];
  private timer: ReturnType<typeof setTimeout> | undefined;
  private filling = false;
  private running = false;
  public minted = 0;
  public failed = 0;

  constructor(opts?: {
    size?: number;
    ttlSeconds?: number;
    mint?: (opts?: MintOptions) => Promise<CaptchaTicket | null>;
    now?: () => number;
  }) {
    this.size = Math.max(0, Math.trunc(opts?.size ?? 0));
    const ttlSec = Number.isFinite(opts?.ttlSeconds) ? Number(opts!.ttlSeconds) : 75;
    this.ttlMs = Math.min(Math.max(0, ttlSec * 1000), MAX_TICKET_TTL_MS);
    this.mintFn = opts?.mint || sidecarMint;
    this.nowFn = opts?.now || Date.now;
  }

  get enabled(): boolean {
    return this.size > 0 && this.ttlMs > SAFETY_MARGIN_MS;
  }

  configure(opts: { size?: number; ttlSeconds?: number }): void {
    if (opts.size !== undefined) this.size = Math.max(0, Math.trunc(opts.size));
    if (opts.ttlSeconds !== undefined) {
      this.ttlMs = Math.min(Math.max(0, opts.ttlSeconds * 1000), MAX_TICKET_TTL_MS);
    }
    if (!this.enabled) this.stop();
    else this.scheduleSoon(0);
  }

  start(): void {
    if (!this.enabled || this.running) return;
    this.running = true;
    this.scheduleSoon(0);
  }

  stop(): void {
    this.running = false;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    this.tickets = [];
  }

  private prune(): void {
    const now = this.nowFn();
    this.tickets = this.tickets.filter(t => now - t.mintedAt <= this.ttlMs - SAFETY_MARGIN_MS);
  }

  take(): CaptchaTicket | null {
    if (!this.enabled) return null;
    this.prune();
    const ticket = this.tickets.pop() || null;
    if (this.running) this.scheduleSoon(0);
    return ticket;
  }

  put(ticket: CaptchaTicket): void {
    this.prune();
    if (this.tickets.length < this.size) this.tickets.push(ticket);
  }

  stats() {
    this.prune();
    return {
      enabled: this.enabled,
      size: this.size,
      ttlSeconds: Math.round(this.ttlMs / 1000),
      ready: this.tickets.length,
      minted: this.minted,
      failed: this.failed,
    };
  }

  async takeOrMint(opts?: MintOptions): Promise<CaptchaTicket | null> {
    if (!opts?.proxyUrl) {
      const prefetched = this.take();
      if (prefetched && (!opts?.scene || !prefetched.scene || prefetched.scene === opts.scene)) {
        return prefetched;
      }
    }
    return await this.mintFn(opts);
  }

  private scheduleSoon(delayMs: number): void {
    if (!this.running || !this.enabled || this.filling) return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.topUp();
    }, delayMs);
    this.timer.unref?.();
  }

  private async topUp(): Promise<void> {
    if (!this.running || !this.enabled || this.filling) return;
    this.filling = true;
    let nextDelay: number | undefined;
    try {
      while (this.running && this.enabled) {
        this.prune();
        if (this.tickets.length >= this.size) {
          nextDelay = Math.max(5_000, Math.floor(this.ttlMs / 2));
          return;
        }
        const ticket = await this.mintFn().catch(() => null);
        if (!this.running || !this.enabled) return;
        if (!ticket) {
          this.failed++;
          nextDelay = 5_000;
          return;
        }
        this.minted++;
        if (this.tickets.length < this.size) {
          this.tickets.push(ticket);
        }
      }
    } finally {
      this.filling = false;
      if (nextDelay !== undefined) this.scheduleSoon(nextDelay);
    }
  }
}

export const captchaPool = new CaptchaTicketPool({ size: 0 });
