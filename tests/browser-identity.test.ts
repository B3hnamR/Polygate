import { test, expect } from 'bun:test';
import {
  BROWSER_ARGS, CHROME_MAJORS, LOCALE_TZ, VIEWPORTS, baseScript, browserArgs, clearGeoCache, exitIpGeo,
  identityLogLine, isSocksProxy, makeIdentity, mulberry32, noiseScript, proxyHost, publicIpLiteral, randomUserAgent,
  type GeoLookup,
} from '../backend/browser-identity';

const geoResponse = (country: string, timezone: string): GeoLookup => async () => Response.json({ countryCode: country, timezone });
const deniedGeo: GeoLookup = async () => { throw new Error('network denied'); };

test('seeded identities are reproducible and distinct across seeds', async () => {
  const a = await makeIdentity({ seed: 42, fetchImpl: geoResponse('DE', 'Europe/Berlin') });
  const b = await makeIdentity({ seed: 42, fetchImpl: geoResponse('DE', 'Europe/Berlin') });
  const c = await makeIdentity({ seed: 43, fetchImpl: geoResponse('DE', 'Europe/Berlin') });
  expect(a).toEqual(b);
  expect(a.canvasSeed).not.toBe(c.canvasSeed);
  expect(a.webglSeed).not.toBe(c.webglSeed);
  expect(a.audioSeed).not.toBe(c.audioSeed);
  expect(CHROME_MAJORS).toContain(a.chromeMajor);
  expect(VIEWPORTS).toContainEqual([a.viewport.width, a.viewport.height]);
  expect([4, 6, 8, 12, 16]).toContain(a.hardwareConcurrency);
  expect([4, 8, 16]).toContain(a.deviceMemory);
  expect(a.userAgent).toContain(`Chrome/${a.chromeMajor}.0.`);
  expect(a.userAgent).toMatch(/^Mozilla\/5\.0 \(Windows NT 10\.0; Win64; x64\) AppleWebKit\/537\.36 \(KHTML, like Gecko\) Chrome\/\d+\.0\.\d{4}\.\d{2,3} Safari\/537\.36$/);
});

test('locale and timezone follow the exit IP country and zone', async () => {
  clearGeoCache();
  const de = await makeIdentity({ seed: 7, proxyUrl: 'http://198.51.100.7:8080', fetchImpl: geoResponse('DE', 'Europe/Berlin') });
  expect(de.locale).toBe('de-DE');
  expect(de.timezoneId).toBe('Europe/Berlin');
  expect(de.country).toBe('DE');
  clearGeoCache();
  const fi = await makeIdentity({ seed: 7, proxyUrl: 'http://203.0.113.9:8080', fetchImpl: geoResponse('FI', 'Europe/Helsinki') });
  expect(fi.timezoneId).toBe('Europe/Helsinki');
  expect(fi.locale).toBe('en-US');
  clearGeoCache();
  const unknown = await makeIdentity({ seed: 7, fetchImpl: geoResponse('', '') });
  expect(unknown.country).toBe('');
  expect(unknown.locale).toBe('en-US');
  expect(['America/New_York', 'America/Chicago', 'America/Los_Angeles']).toContain(unknown.timezoneId);
  expect(LOCALE_TZ.US[1]).toContain(unknown.timezoneId);
});

test('the live geo lookup travels through an HTTP exit but never a SOCKS port', async () => {
  clearGeoCache();
  const seen: { url: string; proxy?: string }[] = [];
  const spy: GeoLookup = async (url, init) => {
    seen.push({ url, proxy: (init as any)?.proxy });
    return Response.json({ countryCode: 'GB', timezone: 'Europe/London' });
  };
  const http = await exitIpGeo('http://198.51.100.7:8080', spy);
  expect(http).toEqual({ country: 'GB', timezone: 'Europe/London' });
  expect(seen[0].proxy).toBe('http://198.51.100.7:8080');
  expect(seen[0].url).toContain('ip-api.com/json/?fields=countryCode,timezone');
  clearGeoCache();
  seen.length = 0;
  const socks = await exitIpGeo('socks5://proxy.example.test:1080', spy);
  expect(socks).toEqual({ country: '', timezone: '' });
  expect(seen).toHaveLength(0);
});

test('a SOCKS exit with a public IP host falls back to a direct host lookup', async () => {
  clearGeoCache();
  const seen: string[] = [];
  const spy: GeoLookup = async (url, init) => {
    seen.push(url);
    expect((init as any)?.proxy).toBeUndefined();
    return Response.json({ countryCode: 'NL', timezone: 'Europe/Amsterdam' });
  };
  const geo = await exitIpGeo('socks5://8.8.8.8:1080', spy);
  expect(geo).toEqual({ country: 'NL', timezone: 'Europe/Amsterdam' });
  expect(seen).toHaveLength(1);
  expect(seen[0]).toContain('/json/8.8.8.8');
  clearGeoCache();
  seen.length = 0;
  const hostname = await exitIpGeo('socks5://proxy.example.test:1080', spy);
  expect(hostname).toEqual({ country: '', timezone: '' });
  expect(seen).toHaveLength(0);
});

test('geo answers are cached per exit and a failed lookup degrades to defaults', async () => {
  clearGeoCache();
  let calls = 0;
  const spy: GeoLookup = async () => { calls++; return Response.json({ countryCode: 'JP', timezone: 'Asia/Tokyo' }); };
  await exitIpGeo('http://198.51.100.7:8080', spy);
  await exitIpGeo('http://198.51.100.7:8080', spy);
  expect(calls).toBe(1);
  clearGeoCache();
  const failed = await exitIpGeo(null, deniedGeo);
  expect(failed).toEqual({ country: '', timezone: '' });
  const id = await makeIdentity({ seed: 3, fetchImpl: deniedGeo });
  expect(id.locale).toBe('en-US');
});

test('scripts embed the identity and stay valid JavaScript', async () => {
  clearGeoCache();
  const id = await makeIdentity({ seed: 99, proxyUrl: 'http://8.8.4.4:8080', fetchImpl: geoResponse('FR', 'Europe/Paris') });
  const base = baseScript(id);
  const noise = noiseScript(id);
  expect(base).toContain(JSON.stringify(id.locale));
  expect(base).toContain(`get: () => ${id.hardwareConcurrency}`);
  expect(base).toContain(`get: () => ${id.deviceMemory}`);
  expect(base).toContain("'webdriver'");
  expect(noise).toContain(`)(${id.canvasSeed}, ${id.webglSeed}, ${id.audioSeed});`);
  expect(() => new Function(base)).not.toThrow();
  expect(() => new Function(noise)).not.toThrow();
  expect(identityLogLine(id)).toContain(`cc=FR · tz=Europe/Paris · locale=fr-FR`);
});

test('helpers classify proxies, hosts and public IP literals', () => {
  expect(proxyHost('socks5://user:pass@198.51.100.8:1080')).toBe('198.51.100.8');
  expect(proxyHost('not a url')).toBe('');
  expect(isSocksProxy('socks5h://h:1')).toBe(true);
  expect(isSocksProxy('socks4a://h:1')).toBe(true);
  expect(isSocksProxy('http://h:1')).toBe(false);
  expect(isSocksProxy(null)).toBe(false);
  expect(publicIpLiteral('8.8.8.8')).toBe(true);
  expect(publicIpLiteral('198.51.100.8')).toBe(false);
  expect(publicIpLiteral('203.0.113.9')).toBe(false);
  expect(publicIpLiteral('192.168.1.1')).toBe(false);
  expect(publicIpLiteral('10.0.0.1')).toBe(false);
  expect(publicIpLiteral('127.0.0.1')).toBe(false);
  expect(publicIpLiteral('100.64.0.1')).toBe(false);
  expect(publicIpLiteral('172.16.0.1')).toBe(false);
  expect(publicIpLiteral('169.254.1.1')).toBe(false);
  expect(publicIpLiteral('224.0.0.1')).toBe(false);
  expect(publicIpLiteral('::1')).toBe(false);
  expect(publicIpLiteral('fd00::1')).toBe(false);
  expect(publicIpLiteral('fe80::1')).toBe(false);
  expect(publicIpLiteral('2001:db8::1')).toBe(false);
  expect(publicIpLiteral('2606:4700::1111')).toBe(true);
  expect(publicIpLiteral('::ffff:8.8.8.8')).toBe(true);
  expect(publicIpLiteral('::ffff:127.0.0.1')).toBe(false);
  expect(publicIpLiteral('proxy.example.test')).toBe(false);
  const rng = mulberry32(123);
  const values = [rng(), rng(), rng()];
  expect(values.every(v => v >= 0 && v < 1)).toBe(true);
  expect(mulberry32(123)()).toBe(values[0]);
  const ua = randomUserAgent(mulberry32(5));
  expect(CHROME_MAJORS).toContain(Number(ua.split('Chrome/')[1].split('.')[0]));
  expect(BROWSER_ARGS).toContain('--disable-blink-features=AutomationControlled');
  expect(browserArgs(false)).not.toContain('--hide-scrollbars');
  expect(browserArgs(false)).not.toContain('--disable-gpu');
  expect(browserArgs(true)).toContain('--hide-scrollbars');
  expect(browserArgs(true)).toContain('--disable-gpu');
});

test('failed geo lookups are not permanently cached and fallbackHost resolves bridged SOCKS exits', async () => {
  clearGeoCache();
  let calls = 0;
  const flaky: GeoLookup = async () => {
    calls++;
    if (calls === 1) throw new Error('temporary failure');
    return Response.json({ countryCode: 'CA', timezone: 'America/Toronto' });
  };
  expect(await exitIpGeo('http://198.51.100.7:8080', flaky)).toEqual({ country: '', timezone: '' });
  expect(await exitIpGeo('http://198.51.100.7:8080', flaky)).toEqual({ country: 'CA', timezone: 'America/Toronto' });
  expect(calls).toBe(2);
  clearGeoCache();
  const socks = await exitIpGeo('http://127.0.0.1:41000', async url => {
    if (url.includes('/json/8.8.8.8')) return Response.json({ countryCode: 'US', timezone: 'America/New_York' });
    throw new Error('bridge blocked geo');
  }, 'socks5://8.8.8.8:1080');
  expect(socks).toEqual({ country: 'US', timezone: 'America/New_York' });
});
