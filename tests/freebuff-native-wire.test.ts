import { describe, expect, test } from 'bun:test';
import { verifyFreebuffWire } from '../scripts/freebuff-wire-contract';
import {
  buildOfficialRootPrompt,
  buildToolTranslationPlan,
  prepareFreebuffWirePayload,
  toolPlanToJson,
  translateOfficialCallToClient,
} from '../backend/providers/freebuff/wire';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'build_plan':
        result = toolPlanToJson(buildToolTranslationPlan(req.client_tools));
        break;
      case 'build_prompt':
        result = {
          prompt: buildOfficialRootPrompt({
            modelLabel: req.model_label ?? undefined,
            date: req.date_label,
          }),
        };
        break;
      case 'prepare_payload': {
        const res = prepareFreebuffWirePayload(req.body, {
          modelLabel: req.model_label ?? undefined,
          date: req.date_label,
        });
        result = { payload: res.payload, tool_plan: toolPlanToJson(res.toolPlan) };
        break;
      }
      case 'translate_call': {
        const plan = {
          enabled: req.plan.enabled,
          officialToClient: new Map(Object.entries(req.plan.official_to_client)),
          clientToOfficial: new Map(Object.entries(req.plan.client_to_official)),
        } as any;
        result = {
          calls: translateOfficialCallToClient(req.official_name, req.id, req.args, plan),
        };
        break;
      }
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('Freebuff native wire policy', () => {
  test('matches TS reference across prompt, plan, payload preparation and tool call translation', () => {
    expect(verifyFreebuffWire(referenceBridge())).toBe(14);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      buildOfficialRootPrompt({ date: '2026-12-17' }, (_, out) =>
        out.write(JSON.stringify({ prompt: 123 })),
      ),
    ).toThrow('Invalid native Freebuff wire policy result.');
  });
});
