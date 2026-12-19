import { strict as assert } from 'node:assert';
import {
  classifyExplainErrorPolicy,
  classifyWebhookHostPolicy,
  humanDurationPolicy,
  noticeSourcePolicy,
  webhookErrorKindPolicy,
  webhookPlanPolicy,
} from '../backend/explain-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyExplainPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const s of [0, 0.4, 15, 60, 125, 3600, 3665, 7200]) {
    assert.equal(humanDurationPolicy(s, bridge), humanDurationPolicy(s));
    count++;
  }
  for (const status of [200, 401, 403, 409, 429, 500]) {
    for (const hasExhausted of [false, true]) {
      for (const exhaustedRefused of [false, true]) {
        for (const [upstreamType, upstreamText, message] of [
          ['', '', 'plain'],
          ['', '', 'FreeUsageLimitError'],
          ['', 'Unauthorized relay request', ''],
          ['free_mode_cli_required', '', ''],
          ['chat_moved', '', ''],
        ]) {
          const input = { status, upstreamType, upstreamText, message, hasExhausted, exhaustedRefused };
          assert.equal(classifyExplainErrorPolicy(input, bridge), classifyExplainErrorPolicy(input));
          count++;
        }
      }
    }
  }
  for (const title of ['WARP down', 'HTTPS cert', 'Proxy slow', 'Kilo model', 'Route rest', 'API key', 'General']) {
    assert.equal(noticeSourcePolicy(title, bridge), noticeSourcePolicy(title));
    count++;
  }
  for (const url of [
    'https://discord.com/api/webhooks/1/a',
    'https://discordapp.com/api/webhooks/1/a',
    'https://hooks.slack.com/services/a/b/c',
    'https://example.test/hook',
  ]) {
    assert.equal(classifyWebhookHostPolicy(url, bridge), classifyWebhookHostPolicy(url));
    count++;
  }
  for (const level of ['info', 'success', 'warning', 'error']) {
    for (const minLevel of ['info', 'warning', 'error']) {
      for (const force of [false, true]) {
        assert.deepEqual(
          webhookPlanPolicy('discord', level, minLevel, force, bridge),
          webhookPlanPolicy('discord', level, minLevel, force),
        );
        count++;
      }
    }
  }
  for (const raw of ['TimeoutError', 'ECONNREFUSED', 'ENOTFOUND', 'ECONNRESET', 'TLS error', 'other']) {
    assert.equal(webhookErrorKindPolicy(raw, bridge), webhookErrorKindPolicy(raw));
    count++;
  }
  return count;
}
