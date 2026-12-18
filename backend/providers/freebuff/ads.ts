import crypto from 'node:crypto';
import { redactError } from '../../state';
import { networkFetch } from '../../transport';
import { freebuffRouteId } from './pool';
import { freebucksTimeZoneHeaders, freebuffFetchAdsPolicy } from './extras';
import { DESKTOP_UA, DESKTOP_BELOW_CHAT, codebuffBaseOf, bearerHeaders } from './session-protocol';
import { fetchJson } from './web-client';

export class FreebuffAdRefresher {
  requests = 0;
  impressionsConfirmed = 0;
  lastError: string | null = null;
  policy: { adMaxShownMs?: number; [k: string]: any } | null = null;
  lastPolicyAt = 0;

  async fetchPolicy(token: string, routeId: string = freebuffRouteId()) {
    try {
      const p = await freebuffFetchAdsPolicy(token, routeId);
      if (p && typeof p === 'object') {
        this.policy = p;
        this.lastPolicyAt = Date.now();
      }
      this.lastError = null;
      return p;
    } catch (e: any) {
      this.lastError = redactError(e?.message || String(e), 200);
      throw e;
    }
  }

  async refresh(token: string, routeId: string): Promise<boolean> {
    this.requests += 1;
    const adSession = {
      messages: [
        { role: 'user', content: 'build me a web app from this prompt: hi' },
        { role: 'user', content: 'continue' },
      ],
      sessionId: `gateway-ad-${crypto.randomUUID()}`,
      session_id: `gateway-ad-${crypto.randomUUID()}`,
      device: { os: process.platform, timezone: freebucksTimeZoneHeaders()['x-fb-timezone'] || 'UTC', locale: 'en-US' },
      user_agent: DESKTOP_UA,
      surface: 'cli_chat',
      placementIds: [DESKTOP_BELOW_CHAT],
      adSequenceId: `agent:${crypto.randomUUID().replace(/-/g, '')}`,
    };
    try {
      const { status, data, raw } = await fetchJson(
        `${codebuffBaseOf()}/api/v1/ads`,
        {
          method: 'POST',
          headers: bearerHeaders(token),
          body: JSON.stringify(adSession),
          signal: AbortSignal.timeout(10_000),
        },
        routeId,
      );
      if (status < 200 || status >= 300) {
        this.lastError = `ad auction HTTP ${status}: ${raw.slice(0, 160)}`;
        return false;
      }
      const ad = Array.isArray(data?.ads) ? data.ads[0] : null;
      const impUrl = ad?.imp_url || ad?.impUrl;
      if (typeof impUrl !== 'string' || !impUrl) return false;
      const impResp = await networkFetch(
        `${codebuffBaseOf()}/api/v1/ads/impression`,
        {
          method: 'POST',
          headers: bearerHeaders(token),
          body: JSON.stringify({ impUrl, mode: 'desktop', userAgent: DESKTOP_UA, os: process.platform }),
          signal: AbortSignal.timeout(10_000),
        },
        routeId,
      );
      await impResp.body?.cancel().catch(() => {});
      if (!impResp.ok) {
        this.lastError = `impression HTTP ${impResp.status}`;
        return false;
      }
      this.impressionsConfirmed += 1;
      this.lastError = null;
      return true;
    } catch (e: any) {
      this.lastError = redactError(e?.message || String(e), 200);
      return false;
    }
  }

  snapshot() {
    return {
      requests: this.requests,
      impressionsConfirmed: this.impressionsConfirmed,
      lastError: this.lastError,
      policy: this.policy,
      lastPolicyAt: this.lastPolicyAt,
    };
  }
}

export const freebuffAds = new FreebuffAdRefresher();
