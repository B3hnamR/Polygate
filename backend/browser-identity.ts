import { isIP } from 'node:net';

export const CHROME_MAJORS = [131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143];

export const VIEWPORTS: [number, number][] = [
  [1280, 720], [1366, 768], [1440, 900], [1536, 864],
  [1600, 900], [1707, 1067], [1920, 1080],
];

export const LOCALE_TZ: Record<string, [string, string[]]> = {
  US: ['en-US', ['America/New_York', 'America/Chicago', 'America/Los_Angeles', 'America/Denver']],
  CA: ['en-CA', ['America/Toronto', 'America/Vancouver', 'America/Edmonton']],
  GB: ['en-GB', ['Europe/London']],
  DE: ['de-DE', ['Europe/Berlin']],
  FR: ['fr-FR', ['Europe/Paris']],
  NL: ['nl-NL', ['Europe/Amsterdam']],
  ES: ['es-ES', ['Europe/Madrid']],
  IT: ['it-IT', ['Europe/Rome']],
  PL: ['pl-PL', ['Europe/Warsaw']],
  SE: ['sv-SE', ['Europe/Stockholm']],
  RU: ['ru-RU', ['Europe/Moscow']],
  UA: ['uk-UA', ['Europe/Kyiv']],
  TR: ['tr-TR', ['Europe/Istanbul']],
  BR: ['pt-BR', ['America/Sao_Paulo']],
  AR: ['es-AR', ['America/Argentina/Buenos_Aires']],
  CL: ['es-CL', ['America/Santiago']],
  MX: ['es-MX', ['America/Mexico_City']],
  IN: ['en-IN', ['Asia/Kolkata']],
  VN: ['vi-VN', ['Asia/Ho_Chi_Minh']],
  TH: ['th-TH', ['Asia/Bangkok']],
  ID: ['id-ID', ['Asia/Jakarta']],
  PH: ['en-PH', ['Asia/Manila']],
  MY: ['en-MY', ['Asia/Kuala_Lumpur']],
  SG: ['en-SG', ['Asia/Singapore']],
  JP: ['ja-JP', ['Asia/Tokyo']],
  KR: ['ko-KR', ['Asia/Seoul']],
  CN: ['zh-CN', ['Asia/Shanghai']],
  HK: ['zh-HK', ['Asia/Hong_Kong']],
  TW: ['zh-TW', ['Asia/Taipei']],
  AU: ['en-AU', ['Australia/Sydney', 'Australia/Melbourne']],
  NZ: ['en-NZ', ['Pacific/Auckland']],
  ZA: ['en-ZA', ['Africa/Johannesburg']],
  AE: ['en-AE', ['Asia/Dubai']],
  SA: ['en-SA', ['Asia/Riyadh']],
  IL: ['he-IL', ['Asia/Jerusalem']],
  EG: ['en-EG', ['Africa/Cairo']],
  NG: ['en-NG', ['Africa/Lagos']],
  KE: ['en-KE', ['Africa/Nairobi']],
  BD: ['en-BD', ['Asia/Dhaka']],
  PK: ['en-PK', ['Asia/Karachi']],
};

export const DEFAULT_LOCALE_TZ: [string, string[]] = ['en-US', ['America/New_York', 'America/Chicago', 'America/Los_Angeles']];

export const BROWSER_ARGS = [
  '--disable-blink-features=AutomationControlled',
  '--disable-features=IsolateOrigins,site-per-process,BlockInsecurePrivateNetworkRequests,ImprovedCookieControls,SameSiteByDefaultCookies,CookieDeprecationFacilitatedTesting,PrivacySandboxAdsAPIsOverride,Fledge,Topics,AttributionReportingCrossAppWeb,AudioServiceOutOfProcess,ChromeWhatsNewUI,HttpsUpgrades,PasswordImport,PrivacySandboxSettings3,Quic,SafeBrowsing,Translate',
  '--disable-site-isolation-trials',
  '--disable-background-networking',
  '--disable-background-timer-throttling',
  '--disable-backgrounding-occluded-windows',
  '--disable-breakpad',
  '--disable-client-side-phishing-detection',
  '--disable-component-extensions-with-background-pages',
  '--disable-component-update',
  '--disable-default-apps',
  '--disable-dev-shm-usage',
  '--disable-domain-reliability',
  '--disable-extensions',
  '--disable-gpu',
  '--disable-hang-monitor',
  '--disable-ipc-flooding-protection',
  '--disable-notifications',
  '--disable-popup-blocking',
  '--disable-prompt-on-repost',
  '--disable-renderer-backgrounding',
  '--disable-setuid-sandbox',
  '--disable-sync',
  '--force-color-profile=srgb',
  '--hide-scrollbars',
  '--metrics-recording-only',
  '--no-first-run',
  '--no-sandbox',
  '--password-store=basic',
  '--use-mock-keychain',
];

export function browserArgs(headless = false): string[] {
  return headless ? [...BROWSER_ARGS] : BROWSER_ARGS.filter(a => a !== '--hide-scrollbars' && a !== '--disable-gpu');
}

export type BrowserIdentity = {
  country: string;
  userAgent: string;
  viewport: { width: number; height: number };
  locale: string;
  timezoneId: string;
  hardwareConcurrency: number;
  deviceMemory: number;
  chromeMajor: number;
  canvasSeed: number;
  webglSeed: number;
  audioSeed: number;
};

export function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6D2B79F5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const pick = <T>(rng: () => number, items: T[]): T => items[Math.floor(rng() * items.length)];
const int = (rng: () => number, lo: number, hi: number) => lo + Math.floor(rng() * (hi - lo + 1));

export function randomUserAgent(rng: () => number): string {
  const major = pick(rng, CHROME_MAJORS);
  const build = int(rng, 6300, 6999);
  const patch = int(rng, 20, 210);
  return `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${major}.0.${build}.${patch} Safari/537.36`;
}

export function proxyHost(proxyUrl?: string | null): string {
  try { return new URL(String(proxyUrl || '')).hostname; } catch { return ''; }
}

export function isSocksProxy(proxyUrl?: string | null): boolean {
  const raw = String(proxyUrl || '').toLowerCase();
  return raw.startsWith('socks4://') || raw.startsWith('socks5://') || raw.startsWith('socks://') || raw.startsWith('socks4a://') || raw.startsWith('socks5h://');
}

export function publicIpLiteral(host: string): boolean {
  const value = String(host || '').trim().replace(/^\[|\]$/g, '');
  if (!isIP(value)) return false;
  if (isIP(value) === 4) {
    const [a, b] = value.split('.').map(Number);
    if (a === 0 || a === 10 || a === 127 || a >= 224) return false;
    if (a === 100 && b >= 64 && b <= 127) return false;
    if (a === 169 && b === 254) return false;
    if (a === 172 && b >= 16 && b <= 31) return false;
    if (a === 192 && (b === 168 || b === 0)) return false;
    if (a === 198 && (b === 18 || b === 19 || b === 51)) return false;
    if (a === 203 && b === 0) return false;
    return true;
  }
  const lower = value.toLowerCase();
  if (lower === '::' || lower === '::1') return false;
  if (/^f[cd]/.test(lower) || /^fe[89ab]/.test(lower)) return false;
  if (lower.startsWith('2001:db8')) return false;
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/.exec(lower);
  if (mapped) return publicIpLiteral(mapped[1]);
  return true;
}

export type GeoLookup = (url: string, init?: RequestInit) => Promise<Response>;

const geoCache = new Map<string, { country: string; timezone: string }>();

async function geoJson(fetchImpl: GeoLookup, url: string, proxy?: string, timeoutMs = 6000): Promise<any | null> {
  try {
    const init: RequestInit & { proxy?: string } = { signal: AbortSignal.timeout(timeoutMs), headers: { 'user-agent': 'Mozilla/5.0' } };
    if (proxy) init.proxy = proxy;
    const r = await fetchImpl(url, init);
    if (!r.ok) { await r.body?.cancel().catch(() => {}); return null; }
    return await r.json().catch(() => null);
  } catch { return null; }
}

export async function exitIpGeo(proxyUrl?: string | null, fetchImpl: GeoLookup = fetch, fallbackHost?: string): Promise<{ country: string; timezone: string }> {
  const key = `${proxyUrl || '__direct__'}|${fallbackHost || ''}`;
  const cached = geoCache.get(key);
  if (cached) return cached;
  let country = '', timezone = '';
  const socks = isSocksProxy(proxyUrl);
  if (!socks) {
    const data = await geoJson(fetchImpl, 'http://ip-api.com/json/?fields=countryCode,timezone', proxyUrl && proxyUrl !== '0' ? proxyUrl : undefined);
    country = String(data?.countryCode || '').toUpperCase();
    timezone = String(data?.timezone || '');
    if (!/^[A-Z]{2}$/.test(country)) country = '';
  }
  if (!country && ((proxyUrl && proxyUrl !== '0') || fallbackHost)) {
    const directHost = proxyHost(proxyUrl);
    const fbHost = fallbackHost ? (proxyHost(fallbackHost) || fallbackHost) : '';
    const host = publicIpLiteral(directHost) ? directHost : publicIpLiteral(fbHost) ? fbHost : '';
    if (host) {
      const data = await geoJson(fetchImpl, `http://ip-api.com/json/${encodeURIComponent(host)}?fields=countryCode,timezone`);
      country = String(data?.countryCode || '').toUpperCase();
      timezone = String(data?.timezone || '');
      if (!/^[A-Z]{2}$/.test(country)) country = '';
    }
  }
  const result = { country, timezone };
  if (country || timezone) {
    if (geoCache.size >= 500) {
      const oldest = geoCache.keys().next().value;
      if (oldest !== undefined) geoCache.delete(oldest);
    }
    geoCache.set(key, result);
  }
  return result;
}

export function clearGeoCache(): void { geoCache.clear(); }

export async function makeIdentity(opts: { proxyUrl?: string | null; fallbackHost?: string; seed?: number; fetchImpl?: GeoLookup } = {}): Promise<BrowserIdentity> {
  const rng = opts.seed !== undefined ? mulberry32(opts.seed) : mulberry32((Math.random() * 0xFFFFFFFF) >>> 0);
  const { country, timezone } = await exitIpGeo(opts.proxyUrl, opts.fetchImpl, opts.fallbackHost);
  const [locale, zones] = LOCALE_TZ[country] || DEFAULT_LOCALE_TZ;
  const tz = timezone || pick(rng, zones);
  const [width, height] = pick(rng, VIEWPORTS);
  const userAgent = randomUserAgent(rng);
  const chromeMajor = Number(userAgent.split('Chrome/')[1].split('.')[0]);
  return {
    country,
    userAgent,
    viewport: { width, height },
    locale,
    timezoneId: tz,
    hardwareConcurrency: pick(rng, [4, 6, 8, 8, 12, 16]),
    deviceMemory: pick(rng, [4, 8, 8, 16]),
    chromeMajor,
    canvasSeed: int(rng, 1, 2147483646),
    webglSeed: int(rng, 1, 2147483646),
    audioSeed: int(rng, 1, 2147483646),
  };
}

export function identityLogLine(id: BrowserIdentity): string {
  return `${id.chromeMajor} · ${id.viewport.width}x${id.viewport.height} · ${id.hardwareConcurrency}c/${id.deviceMemory}G · cc=${id.country || '?'} · tz=${id.timezoneId} · locale=${id.locale}`;
}

export function baseScript(id: BrowserIdentity): string {
  const navTarget = `typeof Navigator !== 'undefined' ? Navigator.prototype : navigator`;
  const langs = id.locale.toLowerCase().startsWith('en') ? [id.locale] : [id.locale, 'en'];
  return `
Object.defineProperty(${navTarget}, 'webdriver', { get: () => undefined, configurable: true });
Object.defineProperty(${navTarget}, 'vendor', { get: () => 'Google Inc.', configurable: true });
Object.defineProperty(${navTarget}, 'platform', { get: () => 'Win32', configurable: true });
Object.defineProperty(${navTarget}, 'languages', { get: () => ${JSON.stringify(langs)}, configurable: true });

window.chrome = {
    app: { isInstalled: false },
    runtime: {}
};

Object.defineProperty(${navTarget}, 'plugins', {
    configurable: true,
    get: () => {
        const items = [
            { name: 'PDF Viewer', filename: 'internal-pdf-viewer', description: 'Portable Document Format', length: 1 },
            { name: 'Chrome PDF Viewer', filename: 'internal-pdf-viewer', description: 'Portable Document Format', length: 1 },
            { name: 'Chromium PDF Viewer', filename: 'internal-pdf-viewer', description: 'Portable Document Format', length: 1 },
            { name: 'Microsoft Edge PDF Viewer', filename: 'internal-pdf-viewer', description: 'Portable Document Format', length: 1 },
            { name: 'WebKit built-in PDF', filename: 'internal-pdf-viewer', description: 'Portable Document Format', length: 1 }
        ];
        if (typeof PluginArray !== 'undefined') {
            const list = Object.create(PluginArray.prototype);
            for (var i = 0; i < items.length; i++) {
                list[i] = items[i];
                list[items[i].name] = items[i];
            }
            Object.defineProperty(list, 'length', { value: items.length });
            list.item = function (idx) { return items[idx] || null; };
            list.namedItem = function (n) { return list[n] || null; };
            return list;
        }
        return items;
    }
});

Object.defineProperty(${navTarget}, 'hardwareConcurrency', { get: () => ${id.hardwareConcurrency}, configurable: true });
Object.defineProperty(${navTarget}, 'deviceMemory', { get: () => ${id.deviceMemory}, configurable: true });
`;
}

export function noiseScript(id: BrowserIdentity): string {
  return `
(function (CS, WS, AS) {
  function mulberry32(seed) {
    return function () {
      seed |= 0; seed = seed + 0x6D2B79F5 | 0;
      var t = Math.imul(seed ^ seed >>> 15, 1 | seed);
      t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t;
      return ((t ^ t >>> 14) >>> 0) / 4294967296;
    };
  }
  function makeJitter(seed) {
    var rand = mulberry32(seed);
    return function (v) {
      var d = Math.floor(rand() * 3) - 1;
      return Math.max(0, Math.min(255, v + d));
    };
  }

  var origGetImageData = CanvasRenderingContext2D.prototype.getImageData;
  CanvasRenderingContext2D.prototype.getImageData = function () {
    var img = origGetImageData.apply(this, arguments);
    try {
      var jitterByte = makeJitter(CS);
      var d = img.data;
      for (var i = 0; i < d.length; i += 997) {
        d[i] = jitterByte(d[i]);
      }
    } catch (e) {}
    return img;
  };
  function jitterCanvasCopy(src) {
    if (!src || !src.width || !src.height) return null;
    var ctx = src.getContext('2d');
    if (!ctx) return null;
    var copy = document.createElement('canvas');
    copy.width = src.width;
    copy.height = src.height;
    var copyCtx = copy.getContext('2d');
    if (!copyCtx) return null;
    var img = origGetImageData.apply(ctx, [0, 0, src.width, src.height]);
    var jitterByte = makeJitter(CS);
    var d = img.data;
    for (var i = 0; i < d.length; i += 997) d[i] = jitterByte(d[i]);
    copyCtx.putImageData(img, 0, 0);
    return copy;
  }
  var origToDataURL = HTMLCanvasElement.prototype.toDataURL;
  HTMLCanvasElement.prototype.toDataURL = function () {
    try {
      var copy = jitterCanvasCopy(this);
      if (copy) return origToDataURL.apply(copy, arguments);
    } catch (e) {}
    return origToDataURL.apply(this, arguments);
  };
  var origToBlob = HTMLCanvasElement.prototype.toBlob;
  HTMLCanvasElement.prototype.toBlob = function (cb) {
    try {
      var copy = jitterCanvasCopy(this);
      if (copy) return origToBlob.apply(copy, arguments);
    } catch (e) {}
    return origToBlob.apply(this, arguments);
  };

  function patchGL(proto) {
    var origReadPixels = proto.readPixels;
    proto.readPixels = function () {
      origReadPixels.apply(this, arguments);
      try {
        var px = arguments[6];
        if (px && typeof px.length === 'number' && px.length > 0) {
          var jitterByte = makeJitter(CS);
          for (var i = 0; i < px.length; i += 251) px[i] = jitterByte(px[i]);
        }
      } catch (e) {}
    };
  }
  try { patchGL(WebGLRenderingContext.prototype); } catch (e) {}
  try { patchGL(WebGL2RenderingContext.prototype); } catch (e) {}

  try {
    var AC = window.OfflineAudioContext || window.webkitOfflineAudioContext;
    if (AC) {
      var jitteredAudio = typeof WeakSet !== 'undefined' ? new WeakSet() : null;
      var origGetChannelData = AudioBuffer.prototype.getChannelData;
      AudioBuffer.prototype.getChannelData = function () {
        var arr = origGetChannelData.apply(this, arguments);
        try {
          if (jitteredAudio) {
            if (jitteredAudio.has(arr)) return arr;
            jitteredAudio.add(arr);
          }
          var aRand = mulberry32(AS);
          for (var i = 0; i < arr.length; i += 411) {
            arr[i] = arr[i] + (aRand() - 0.5) * 1e-7;
          }
        } catch (e) {}
        return arr;
      };
    }
  } catch (e) {}
})(${id.canvasSeed}, ${id.webglSeed}, ${id.audioSeed});
`;
}
