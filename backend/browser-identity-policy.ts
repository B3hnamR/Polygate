import { isIP } from 'node:net';
import { transform, type ProviderBridge } from './providers/native-transform';

const DEFAULT_BROWSER_ARGS = [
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

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callBrowser(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native browser policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function publicIpLiteralPolicy(host: string, bridge?: ProviderBridge): boolean {
  const native = callBrowser({ op: 'public_ip_literal', host }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.public !== 'boolean') {
      throw native.invalid();
    }
    return native.result.public;
  }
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
  if (mapped) return publicIpLiteralPolicy(mapped[1]);
  return true;
}

export function isSocksProxyPolicy(proxyUrl?: string | null, bridge?: ProviderBridge): boolean {
  const native = callBrowser({ op: 'is_socks_proxy', proxy_url: proxyUrl ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.socks !== 'boolean') {
      throw native.invalid();
    }
    return native.result.socks;
  }
  const raw = String(proxyUrl || '').toLowerCase();
  return (
    raw.startsWith('socks4://') ||
    raw.startsWith('socks5://') ||
    raw.startsWith('socks://') ||
    raw.startsWith('socks4a://') ||
    raw.startsWith('socks5h://')
  );
}

export function proxyHostPolicy(proxyUrl?: string | null, bridge?: ProviderBridge): string {
  const native = callBrowser({ op: 'proxy_host', proxy_url: proxyUrl ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.host !== 'string') {
      throw native.invalid();
    }
    return native.result.host;
  }
  try {
    return new URL(String(proxyUrl || '')).hostname;
  } catch {
    return '';
  }
}

export function browserArgsPolicy(headless = false, bridge?: ProviderBridge): string[] {
  const native = callBrowser({ op: 'browser_args', headless }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(native.result.args) ||
      native.result.args.some((a: unknown) => typeof a !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.args as string[];
  }
  return headless
    ? [...DEFAULT_BROWSER_ARGS]
    : DEFAULT_BROWSER_ARGS.filter(a => a !== '--hide-scrollbars' && a !== '--disable-gpu');
}
