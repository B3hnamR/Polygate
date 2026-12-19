import { describe, expect, test } from 'bun:test';
import { verifyZaiGeneratorPolicy } from '../scripts/zai-generator-policy-contract';
import {
  classifyGeneratorFailurePolicy,
  normalizeGeneratorOptionsPolicy,
  parseWorkerLinePolicy,
  redactJwtLinesPolicy,
  validateAutogenConfigPolicy,
} from '../backend/providers/zai/generator-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'parse_worker_line': {
        const p = parseWorkerLinePolicy(req.line);
        result = {
          email: p.email,
          proxy_used: p.proxyUsed,
          starter: p.starter,
          starter_fallback_false: p.starterFallbackFalse,
          global_build: p.globalBuild,
          giveaway500: p.giveaway500,
          giveaway500_unavailable: p.giveaway500Unavailable,
          start_plan: p.startPlan,
          inbox_rejected_status: p.inboxRejectedStatus,
          post_captcha: p.postCaptcha,
        };
        break;
      }
      case 'classify_failure':
        result = { category: classifyGeneratorFailurePolicy(req.logs, req.timed_out, req.stopped) };
        break;
      case 'redact_jwt_lines':
        result = { text: redactJwtLinesPolicy(req.text, req.all) };
        break;
      case 'normalize_options':
        result = normalizeGeneratorOptionsPolicy(req.patch, req.current);
        break;
      case 'validate_autogen_config':
        result = validateAutogenConfigPolicy(req.config);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('Z.ai native generator policy', () => {
  test('matches TS reference across worker lines, failures, redaction and options', () => {
    expect(verifyZaiGeneratorPolicy(referenceBridge())).toBe(33);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      classifyGeneratorFailurePolicy([], false, false, (_, out) =>
        out.write(JSON.stringify({ category: 42 })),
      ),
    ).toThrow('Invalid native Z.ai generator policy result.');
  });
});
