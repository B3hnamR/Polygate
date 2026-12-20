import { describe, expect, test } from 'bun:test';
import {
  verifyOpencodeIdentityPolicy,
  verifyOpencodeServerPolicy,
} from '../scripts/opencode-identity-server-contract';
import {
  compareVersionsPolicy,
  isIpAbuseRejectionPolicy,
  isTrustedCatalogBaseUrlPolicy,
  isValidPricePolicy,
  parseVersionFloorPolicy,
  parseVersionsPolicy,
  selectVersionPolicy,
  sortVersionsPolicy,
  stableStringifyPolicy,
} from '../backend/providers/opencode/identity-policy';
import {
  buildIpThrottleHeadersPolicy,
  buildPlaceholderNotePolicy,
  getToolNamePolicy,
  isFreeTierCliGateErrorPolicy,
  isValidV2UserAgentPolicy,
  resolveIpThrottleStatusPolicy,
  withoutPlatformPolicy,
} from '../backend/providers/opencode/server-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function identityBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'stable_stringify':
        result = { text: stableStringifyPolicy(req.value) };
        break;
      case 'sort_versions':
        result = { versions: sortVersionsPolicy(req.list) };
        break;
      case 'parse_versions':
        result = { versions: parseVersionsPolicy(req.text) };
        break;
      case 'select_version':
        result = { version: selectVersionPolicy(req.versions, req.pinned_major ?? undefined) };
        break;
      case 'compare_versions':
        result = { cmp: compareVersionsPolicy(req.a, req.b) };
        break;
      case 'parse_version_floor':
        result = { version: parseVersionFloorPolicy(req.message) };
        break;
      case 'is_trusted_catalog_base_url':
        result = { trusted: isTrustedCatalogBaseUrlPolicy(req.url) };
        break;
      case 'is_valid_price':
        result = { valid: isValidPricePolicy(req.value) };
        break;
      case 'is_ip_abuse_rejection':
        result = { matched: isIpAbuseRejectionPolicy(req.status, req.err_msg) };
        break;
      default:
        throw new Error(`Unknown identity op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

function serverBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'is_free_tier_cli_gate_error':
        result = { matched: isFreeTierCliGateErrorPolicy(req.status, req.err_type, req.err_msg) };
        break;
      case 'is_valid_v2_user_agent':
        result = { valid: isValidV2UserAgentPolicy(req.ua) };
        break;
      case 'resolve_ip_throttle_status':
        result = {
          status: resolveIpThrottleStatusPolicy(
            req.upstream_status,
            req.free_tier_msg,
            req.ip_limit_status ?? undefined,
          ),
        };
        break;
      case 'build_ip_throttle_headers':
        result = buildIpThrottleHeadersPolicy(
          req.free_tier_msg,
          req.cooldown_ms,
          req.shape_ok ?? undefined,
          req.log_id ?? undefined,
        );
        break;
      case 'without_platform':
        result = { text: withoutPlatformPolicy(req.description) };
        break;
      case 'build_placeholder_note':
        result = { note: buildPlaceholderNotePolicy(req.appended_names) };
        break;
      case 'get_tool_name':
        result = { name: getToolNamePolicy(req.tool) };
        break;
      default:
        throw new Error(`Unknown server op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('OpenCode native identity and server policies', () => {
  test('matches TS reference across identity and server contracts', () => {
    expect(verifyOpencodeIdentityPolicy(identityBridge())).toBe(39);
    expect(verifyOpencodeServerPolicy(serverBridge())).toBe(31);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      isValidV2UserAgentPolicy('opencode/cli/2.0.0/win32', (_, out) =>
        out.write(JSON.stringify({ valid: 'yes' })),
      ),
    ).toThrow('Invalid native OpenCode server policy result.');
  });
});
