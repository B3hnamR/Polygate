import { strict as assert } from 'node:assert';
import {
  chainSummaryPolicy,
  isProjectSourcePolicy,
  trustBehaviorPolicy,
  validateAgentFilesPolicy,
  validatePendingTurnsPolicy,
  validateProjectPreferencesPolicy,
} from '../backend/agent-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyAgentPolicy(bridge: ProviderBridge) {
  let count = 0;
  const validationCases = [
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: 'Be concise.',
      templates: [{ id: 'cmd_1', kind: 'command', name: ' Test ', text: 'Run tests' }],
    },
    {
      revision: 'old',
      currentRevision: 'rev1',
      instructions: '',
      templates: [],
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: 'bad\0text',
      templates: [],
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: '',
      templates: [
        { kind: 'command', name: 'Dup', text: 'a' },
        { kind: 'command', name: 'dup', text: 'b' },
      ],
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: '',
      templates: [
        { kind: 'command', name: 'Same', text: 'a' },
        { kind: 'skill', name: 'same', text: 'b' },
      ],
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: '',
      templates: [{ id: 'bad id!', kind: 'skill', name: 'Name', text: 'Body' }],
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: '',
      templates: [{ kind: 'command', name: 'Bad\nName', text: 'Body' }],
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: '',
      templates: Array.from({ length: 51 }, (_, i) => ({
        kind: 'command',
        name: `n${i}`,
        text: 'x',
      })),
    },
    {
      revision: 'rev1',
      currentRevision: 'rev1',
      instructions: 'a'.repeat(32000),
      templates: [
        { kind: 'command', name: 'a', text: 'b'.repeat(32000) },
        { kind: 'command', name: 'b', text: 'c'.repeat(32000) },
        { kind: 'command', name: 'c', text: 'd'.repeat(32000) },
        { kind: 'command', name: 'd', text: 'e' },
      ],
    },
  ];
  for (const input of validationCases) {
    assert.deepEqual(
      validateProjectPreferencesPolicy(input, bridge),
      validateProjectPreferencesPolicy(input),
    );
    count++;
  }
  for (const [p, bytes] of [
    ['AGENTS.md', 100],
    ['nested/CLAUDE.md', 32000],
    ['AGENTS.md', 32001],
    ['.claude/commands/fix.md', 50],
    ['.opencode/command/run.md', 50],
    ['.agents/skills/my-skill/SKILL.md', 50],
    ['.agents/skills/my-skill/README.md', 50],
    ['opencode.json', 50],
  ] as const) {
    assert.equal(isProjectSourcePolicy(p, bytes, bridge), isProjectSourcePolicy(p, bytes));
    count++;
  }
  for (const p of ['AGENTS.md', 'a/b/claude.md', '.opencode/config.json', 'README.md']) {
    assert.deepEqual(trustBehaviorPolicy(p, bridge), trustBehaviorPolicy(p));
    count++;
  }
  for (const input of [
    { name: 'empty', description: 'none', stepNames: ['auto'], members: [] },
    {
      name: 'fast',
      description: 'desc',
      stepNames: ['auto:fast', 'm1'],
      members: [
        { context: 64000, output: 8192, is_free: false },
        { context: 0, output: 4096, is_free: true },
      ],
    },
    {
      name: 'no-output',
      description: '',
      stepNames: ['m2'],
      members: [{ context: 128000, output: 0, is_free: false }],
    },
  ]) {
    assert.deepEqual(chainSummaryPolicy(input, bridge), chainSummaryPolicy(input));
    count++;
  }
  for (const input of [
    undefined,
    null,
    [{ name: 'note.txt', mime: 'Text/Plain', data: 'AA==' }],
    [{ name: 'bad.txt', mime: 'text/plain', data: 'AB==' }],
    [{ name: 'bad.txt', mime: 'text/plain', data: 'AAA=' }],
    [{ name: 'bad.txt', mime: 'text/plain', data: 'AAB=' }],
    [{ name: 'bad\nname', mime: 'text/plain', data: 'AA==' }],
    [{ name: 'ok.txt', mime: 'notamime', data: 'AA==' }],
    Array.from({ length: 9 }, (_, i) => ({ name: `f${i}.txt`, mime: 'text/plain', data: 'AA==' })),
  ]) {
    assert.deepEqual(validateAgentFilesPolicy(input, bridge), validateAgentFilesPolicy(input));
    count++;
  }
  const hash = 'a'.repeat(64);
  for (const val of [
    null,
    { files: { 'a.ts': { hash, mode: 0o644 } }, excluded: [] },
    { version: 1, completions: [] },
    { version: 1, unsafeTurn: 'bogus', completions: [] },
    {
      version: 1,
      backup: { files: { 'a.ts': { hash, mode: 0o644 } }, excluded: ['node_modules'] },
      turnMessage: 'hi',
      unsafeTurn: 'foreign',
      completions: [
        {
          id: 'c1',
          at: 1000,
          message: 'done',
          noBackup: 'off',
          files: [{ file: 'a.ts', status: 'modified', patch: '', additions: 1, deletions: 0, hashOnly: true, after: hash, before: null }],
        },
      ],
    },
    { version: 1, completions: [{ id: 'c1', at: 1000, files: [{ file: 'a.ts', status: 'm', patch: '', additions: 0, deletions: 0, after: 'bad' }] }] },
  ]) {
    assert.deepEqual(validatePendingTurnsPolicy(val, bridge), validatePendingTurnsPolicy(val));
    count++;
  }
  return count;
}
