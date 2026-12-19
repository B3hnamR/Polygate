import { strict as assert } from 'node:assert';
import {
  autoCheckMinutesPolicy,
  formatCheckRunNotePolicy,
  isSharedProviderPolicy,
  pickNextAutoCheckPolicy,
} from '../backend/model-checks-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyChecksPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const kind of ['free', 'kilo', 'zai', 'freebuff', 'openai', 'qwenwork', 'workbuddy']) {
    assert.equal(isSharedProviderPolicy(kind, bridge), isSharedProviderPolicy(kind));
    count++;
  }
  for (const input of [
    { ownMinutes: 30, autoProbe: false, kind: 'kilo', refreshMinutes: 60 },
    { autoProbe: true, kind: 'kilo', refreshMinutes: 60 },
    { autoProbe: true, kind: 'free', refreshMinutes: 60 },
    { autoProbe: false, kind: 'free', refreshMinutes: 60 },
  ]) {
    assert.equal(autoCheckMinutesPolicy(input, bridge), autoCheckMinutesPolicy(input));
    count++;
  }
  for (const input of [
    { minutes: 0, now: 7_200_000, candidates: [] },
    {
      minutes: 60,
      now: 7_200_000,
      candidates: [
        { id: 'a', cooldown_until: 0, checked_at: 2_000_000, attempted_at: 0 },
        { id: 'b', cooldown_until: 0, checked_at: 1_000_000, attempted_at: 0 },
        { id: 'c', cooldown_until: 9_000_000, checked_at: 0, attempted_at: 0 },
        { id: 'd', cooldown_until: 0, checked_at: 0, attempted_at: 6_000_000 },
      ],
    },
  ]) {
    assert.equal(pickNextAutoCheckPolicy(input, bridge), pickNextAutoCheckPolicy(input));
    count++;
  }
  for (const input of [
    { halted: '', stopped: false, done: 2, total: 2, limited: 0 },
    { halted: '', stopped: true, done: 2, total: 5, limited: 1 },
    { halted: 'Rate limited', stopped: false, done: 1, total: 4, limited: 2 },
  ]) {
    assert.equal(formatCheckRunNotePolicy(input, bridge), formatCheckRunNotePolicy(input));
    count++;
  }
  return count;
}
