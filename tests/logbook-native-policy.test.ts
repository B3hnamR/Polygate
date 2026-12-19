import { describe, expect, test } from 'bun:test';
import { verifyLogbookPolicy } from '../scripts/logbook-policy-contract';
import {
  adminActionPolicy,
  parseConsoleLinePolicy,
  parseLogQueryPolicy,
} from '../backend/logbook-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'admin_action': {
        const found = adminActionPolicy(req.path);
        result = found
          ? { found: true, source: found[0], action: found[1], attempted: found[2] }
          : { found: false };
        break;
      }
      case 'parse_console_line':
        result = parseConsoleLinePolicy(req.line);
        break;
      case 'parse_log_query': {
        const q = parseLogQueryPolicy({
          level: req.level,
          source: req.source,
          q: req.q,
          from: req.from,
          to: req.to,
          before: req.before,
          after: req.after,
          limit: req.limit,
        });
        result = {
          levels: q.levels ?? [],
          sources: q.sources ?? [],
          q: q.q ?? null,
          from: q.from ?? null,
          to: q.to ?? null,
          before: q.before ?? null,
          after: q.after ?? null,
          limit: q.limit ?? null,
        };
        break;
      }
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Logbook native policy', () => {
  test('matches TS reference across action labels, console tags and query parsing', () => {
    expect(verifyLogbookPolicy(referenceBridge())).toBe(13);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      adminActionPolicy('/admin/settings', (_, out) =>
        out.write(JSON.stringify({ found: true, source: 1 })),
      ),
    ).toThrow('Invalid native logbook policy result.');
  });
});
