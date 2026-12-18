import { describe, expect, test } from 'bun:test';
import {
  activeManagedExit,
  clock,
  exitGroupLabel,
  filterMiniLogs,
  firstSentence,
  formatLatencyCompact,
  formatTheosCompact,
  formatTokensCompact,
  issueTargetPage,
  routeOptionLabel,
  warpLabel,
  zaiQuotaSummary,
} from '../src/mini-logic';

describe('compact view helpers', () => {
  test('WARP states get short plain labels, and a running connect always reads as connecting', () => {
    expect(warpLabel('connected', false)).toBe('Connected');
    expect(warpLabel('disconnected', false)).toBe('Off');
    expect(warpLabel('error', false)).toBe('Off');
    expect(warpLabel('not_installed', false)).toBe('Helper missing');
    expect(warpLabel('connecting', false)).toBe('Connecting…');
    expect(warpLabel('connected', true)).toBe('Connecting…');
  });
  test('an error is cut to its first sentence, and to a length that fits', () => {
    const text = "Could not start a WARP tunnel. Your network reset the connection to Cloudflare's WARP servers, so it is probably blocking them. Tried x.";
    expect(firstSentence(text)).toBe('Could not start a WARP tunnel.');
    expect(firstSentence('No full stop here')).toBe('No full stop here');
    expect(firstSentence('x'.repeat(300), 50).length).toBe(50); expect(firstSentence('x'.repeat(300), 50).endsWith('…')).toBe(true);
    expect(firstSentence('')).toBe('');
  });
  test('the route list names a route only with a health note when something is not fine', () => {
    expect(routeOptionLabel('Direct connection', { label: 'Healthy' })).toBe('Direct connection');
    expect(routeOptionLabel('Direct connection')).toBe('Direct connection');
    expect(routeOptionLabel('Spare proxy', { label: 'Not tested' })).toBe('Spare proxy');
    expect(routeOptionLabel('Cloudflare WARP', { label: 'Used up today' })).toBe('Cloudflare WARP · Used up today');
  });
  test('the clock is 24-hour with seconds', () => {
    expect(clock(Date.UTC(2026, 9, 28, 16, 52, 35))).toMatch(/^\d{2}:\d{2}:\d{2}$/);
    expect(clock(Date.now())).not.toMatch(/AM|PM/i);
  });

  test('exitGroupLabel distinguishes connecting, working, missing helper, live count, and off', () => {
    expect(exitGroupLabel({ installed: false, running: false, live: 0 }, false)).toBe('Helper missing');
    expect(exitGroupLabel({ installed: true, running: false, live: 0 }, false)).toBe('Off');
    expect(exitGroupLabel({ installed: true, running: false, live: 0 }, true)).toBe('Connecting…');
    expect(exitGroupLabel({ installed: true, running: true, live: 0 }, false)).toBe('Connecting…');
    expect(exitGroupLabel({ installed: true, running: true, live: 3 }, false)).toBe('3 live');
    expect(exitGroupLabel({ installed: true, running: true, live: 2, busy: 'reconnecting' }, false)).toBe('Working…');
  });

  test('activeManagedExit prefers the selected route, then falls back to configured exits', () => {
    expect(activeManagedExit('psiphon', [{ id: 'warp', enabled: true }, { id: 'psiphon', enabled: true }])).toBe('psiphon');
    expect(activeManagedExit('surfshark', [{ id: 'warp', enabled: true }, { id: 'surfshark', enabled: true }])).toBe('surfshark');
    expect(activeManagedExit('warp', [{ id: 'warp', enabled: true }], { warp: { engine: 'embedded' } })).toBe('warp');
    expect(activeManagedExit('warp', [{ id: 'warp', enabled: true }, { id: 'psiphon', enabled: true }], { warp: { engine: 'disabled' }, psiphon: { enabled: true } })).toBe('psiphon');
    expect(activeManagedExit('direct', [{ id: 'direct', enabled: true }, { id: 'warp', enabled: true }])).toBe('warp');
    expect(activeManagedExit('direct', [{ id: 'direct', enabled: true }], { surfshark: { enabled: true } })).toBe('surfshark');
    expect(activeManagedExit('direct', [{ id: 'direct', enabled: true }], { warp: { engine: 'disabled' } })).toBeNull();
  });

  test('zaiQuotaSummary extracts GLM-5.4 and GLM-5.3-Flash remaining/total quotas safely', () => {
    expect(zaiQuotaSummary(null)).toEqual({ ready: 0, total: 0, glm54Rem: 0, glm54Tot: 0, flashRem: 0, flashTot: 0, hasQuota: false });
    expect(zaiQuotaSummary({
      ready: 3,
      total: 5,
      models: {
        'GLM-5.4': { knownRemaining: 9000000, knownTotal: 15000000 },
        'GLM-5.3-Flash': { knownRemaining: 20000000, knownTotal: 25000000 },
      },
    })).toEqual({
      ready: 3,
      total: 5,
      glm54Rem: 9000000,
      glm54Tot: 15000000,
      flashRem: 20000000,
      flashTot: 25000000,
      hasQuota: true,
    });
  });

  test('compact formatters format tokens, Theos, and latency crisply', () => {
    expect(formatTokensCompact(0)).toBe('0');
    expect(formatTokensCompact(850)).toBe('850');
    expect(formatTokensCompact(1500)).toBe('1.5k');
    expect(formatTokensCompact(125000)).toBe('125k');
    expect(formatTokensCompact(3200000)).toBe('3.2M');
    expect(formatTokensCompact(1400000000)).toBe('1.4B');

    expect(formatTheosCompact(0)).toBe('0');
    expect(formatTheosCompact(42.567)).toBe('42.57');
    expect(formatTheosCompact(1200)).toBe('1.2k');
    expect(formatTheosCompact(2500000)).toBe('2.5M');

    expect(formatLatencyCompact(0)).toBe('-');
    expect(formatLatencyCompact(482.4)).toBe('482ms');
    expect(formatLatencyCompact(1450)).toBe('1.5s');
    expect(formatLatencyCompact(12400)).toBe('12s');
  });

  test('issueTargetPage maps known page names case-insensitively and defaults to Overview', () => {
    expect(issueTargetPage('z.ai')).toBe('Z.ai');
    expect(issueTargetPage('deepai')).toBe('DeepAI');
    expect(issueTargetPage('routing')).toBe('Routing');
    expect(issueTargetPage('warp')).toBe('WARP');
    expect(issueTargetPage('unknown-page')).toBe('Overview');
    expect(issueTargetPage()).toBe('Overview');
  });

  test('filterMiniLogs filters errors when requested and respects the row cap', () => {
    const sample = [
      { id: '1', status: 200 },
      { id: '2', status: 429 },
      { id: '3', status: 502 },
      { id: '4', status: 200 },
    ];
    expect(filterMiniLogs(sample, false, 2).map(x => x.id)).toEqual(['1', '2']);
    expect(filterMiniLogs(sample, true, 10).map(x => x.id)).toEqual(['2', '3']);
  });
});
