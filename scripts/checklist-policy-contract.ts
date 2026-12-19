import { strict as assert } from 'node:assert';
import {
  agentRecoveryItemsPolicy,
  evaluateChecklistPolicy,
  type AgentRecoveryPolicyInput,
  type ChecklistPolicyInput,
} from '../backend/checklist-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyChecklistPolicy(bridge: ProviderBridge) {
  let count = 0;
  const recoveryCases: AgentRecoveryPolicyInput[] = [
    {
      desktop: false,
      engine_state: 'failed',
      engine_installed: true,
      engine_message: 'boom',
      agent_key_problem: 'it is missing',
      paused_sessions: [{ id: 's1', detail: 'paused' }],
    },
    {
      desktop: true,
      engine_state: 'stopped',
      engine_installed: false,
      engine_message: '',
      agent_key_problem: '',
      paused_sessions: [],
    },
    {
      desktop: true,
      engine_state: 'failed',
      engine_installed: true,
      engine_message: '',
      agent_key_problem: 'it is disabled',
      paused_sessions: [{ id: 's1', detail: 'waiting for user' }],
    },
  ];
  for (const input of recoveryCases) {
    assert.deepEqual(agentRecoveryItemsPolicy(input, bridge), agentRecoveryItemsPolicy(input));
    count++;
  }
  const cases: ChecklistPolicyInput[] = [
    {
      provider_count: 0,
      known_count: 0,
      usable_count: 0,
      starting: false,
      first_back_label: '',
      usable_key_count: 0,
      key_count: 0,
      all_key_reasons: '',
      key_issues: [],
      any_allowed_model: false,
      any_routed: false,
      route_reason: '',
      missing_routes: [],
      catalog_issues: [],
      route_issues: [],
      agent_recovery: recoveryCases[0],
    },
    {
      provider_count: 1,
      known_count: 1,
      usable_count: 0,
      starting: false,
      first_back_label: '12:30',
      usable_key_count: 0,
      key_count: 1,
      all_key_reasons: '"Local" is disabled',
      key_issues: [],
      any_allowed_model: false,
      any_routed: false,
      route_reason: '',
      missing_routes: [{ provider_id: 'p1', provider_name: 'OpenAI' }],
      catalog_issues: [{ provider_id: 'p1', provider_name: 'OpenAI', error: 'timeout' }],
      route_issues: [
        {
          id: 'warp1',
          name: 'WARP 1',
          warp_down: true,
          rest_until_label: '13:00',
          reset_until_label: 'tomorrow',
        },
        {
          id: 'warp2',
          name: 'WARP 2',
          warp_down: true,
          rest_until_label: null,
          reset_until_label: null,
        },
      ],
      agent_recovery: recoveryCases[2],
    },
    {
      provider_count: 1,
      known_count: 2,
      usable_count: 2,
      starting: false,
      first_back_label: '',
      usable_key_count: 1,
      key_count: 2,
      all_key_reasons: '',
      key_issues: [{ id: 'k2', name: 'Expired', reason: 'has expired' }],
      any_allowed_model: true,
      any_routed: false,
      route_reason: 'All routes are busy',
      missing_routes: [],
      catalog_issues: [],
      route_issues: [],
      agent_recovery: recoveryCases[1],
    },
    {
      provider_count: 1,
      known_count: 0,
      usable_count: 0,
      starting: true,
      first_back_label: '',
      usable_key_count: 1,
      key_count: 1,
      all_key_reasons: '',
      key_issues: [],
      any_allowed_model: true,
      any_routed: true,
      route_reason: '',
      missing_routes: [],
      catalog_issues: [],
      route_issues: [],
      agent_recovery: recoveryCases[0],
    },
  ];
  for (const input of cases) {
    assert.deepEqual(evaluateChecklistPolicy(input, bridge), evaluateChecklistPolicy(input));
    count++;
  }
  return count;
}
