import { describe, expect, test } from 'bun:test';
import { verifyExplainPolicy } from '../scripts/explain-policy-contract';
import {
  classifyExplainErrorPolicy,
  classifyWebhookHostPolicy,
  humanDurationPolicy,
  noticeSourcePolicy,
  webhookErrorKindPolicy,
  webhookPlanPolicy,
} from '../backend/explain-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'human_duration':
        result = { text: humanDurationPolicy(req.seconds) };
        break;
      case 'classify_error':
        result = { code: classifyExplainErrorPolicy(req) };
        break;
      case 'notice_source':
        result = { source: noticeSourcePolicy(req.title) };
        break;
      case 'classify_webhook_host':
        result = { kind: classifyWebhookHostPolicy(req.url) };
        break;
      case 'webhook_plan':
        result = webhookPlanPolicy(req.webhookKind, req.level, req.minLevel, req.force);
        break;
      case 'webhook_error_kind':
        result = { kind: webhookErrorKindPolicy(req.raw) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Explain and notification native policy', () => {
  test('matches TS reference across duration, error, source, and webhook matrices', () => {
    expect(verifyExplainPolicy(referenceBridge())).toBe(169);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      classifyExplainErrorPolicy(
        { status: 403, upstreamType: '', upstreamText: '', message: '', hasExhausted: false, exhaustedRefused: false },
        (_, out) => out.write(JSON.stringify({ code: 'bogus' })),
      ),
    ).toThrow('Invalid native explain policy result.');
    expect(() =>
      webhookPlanPolicy('slack', 'info', 'warning', false, (_, out) =>
        out.write(JSON.stringify({ deliver: 'yes', format: 'slack' })),
      ),
    ).toThrow('Invalid native explain policy result.');
  });
});
