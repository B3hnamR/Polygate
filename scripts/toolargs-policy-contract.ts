import { strict as assert } from 'node:assert';
import { repairArgsPolicy, type ToolSchemaSpec } from '../backend/toolargs-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyToolargsPolicy(bridge: ProviderBridge) {
  let count = 0;
  const readSchema: ToolSchemaSpec = {
    properties: {
      filePath: { type: 'string' },
      offset: { type: 'number' },
    },
    required: ['filePath'],
  };
  const cases: Array<[ToolSchemaSpec | undefined, string]> = [
    [undefined, '{"path":"a.ts"}'],
    [readSchema, 'not-json'],
    [readSchema, '[1,2]'],
    [readSchema, '{"filePath":"a.ts"}'],
    [readSchema, '{"file_path":"a.ts"}'],
    [readSchema, '{"path":"a.ts","offset":1}'],
    [readSchema, '{"path":123}'],
    [readSchema, '{"path":"a.ts","file":"b.ts"}'],
    [
      { properties: { command: { type: 'string' } }, required: ['command'] },
      '{"cmd":"ls -la"}',
    ],
  ];
  for (const [schema, raw] of cases) {
    assert.deepEqual(repairArgsPolicy(schema, raw, bridge), repairArgsPolicy(schema, raw));
    count++;
  }
  return count;
}
