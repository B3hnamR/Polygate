import { strict as assert } from 'node:assert';
import {
  exhaustionDecisionPolicy,
  toolTrimPolicy,
  validateChainPolicy,
} from '../backend/edge-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyEdgePolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const status of [200, 429, 503]) {
    for (const seconds of [0, 30, 7200, 999999]) {
      for (const text of ['Free usage limit reached', 'FreeUsageLimitError', 'Too many requests']) {
        const input = { status, seconds, text, now: 1_000_000 };
        assert.deepEqual(exhaustionDecisionPolicy(input, bridge), exhaustionDecisionPolicy(input));
        count++;
      }
    }
  }
  for (const [tools, required] of [
    [['bash', 'read'], []],
    [['bash', 'custom_a', 'custom_b'], []],
    [['bash', 'custom_a'], ['custom_a']],
    [['bash', 'custom_a'], ['missing']],
    [['custom_a'], []],
  ] as Array<[string[], string[]]>) {
    assert.deepEqual(toolTrimPolicy(tools, required, bridge), toolTrimPolicy(tools, required));
    count++;
  }
  const chainCases = [
    { name: 'BAD NAME', collidesModel: false, collidesChain: false, steps: ['auto'], knownMask: [true], description: '', enabledValid: true },
    { name: 'auto', collidesModel: false, collidesChain: false, steps: ['auto'], knownMask: [true], description: '', enabledValid: true },
    { name: 'my-model', collidesModel: true, collidesChain: false, steps: ['auto'], knownMask: [true], description: '', enabledValid: true },
    { name: 'dup', collidesModel: false, collidesChain: true, steps: ['auto'], knownMask: [true], description: '', enabledValid: true },
    { name: 'empty', collidesModel: false, collidesChain: false, steps: [], knownMask: [], description: '', enabledValid: true },
    { name: 'long', collidesModel: false, collidesChain: false, steps: Array.from({ length: 9 }, (_, i) => `m${i}`), knownMask: Array(9).fill(true), description: '', enabledValid: true },
    { name: 'unknown', collidesModel: false, collidesChain: false, steps: ['missing'], knownMask: [false], description: '', enabledValid: true },
    { name: 'twice', collidesModel: false, collidesChain: false, steps: ['auto', 'auto'], knownMask: [true, true], description: '', enabledValid: true },
    { name: 'bad-bool', collidesModel: false, collidesChain: false, steps: ['auto'], knownMask: [true], description: '', enabledValid: false },
    { name: 'coding', collidesModel: false, collidesChain: false, steps: ['auto:smart', 'm1'], knownMask: [false, true], description: 'a'.repeat(250), enabledValid: true },
  ];
  for (const c of chainCases) {
    assert.deepEqual(validateChainPolicy(c, bridge), validateChainPolicy(c));
    count++;
  }
  return count;
}
