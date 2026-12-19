import { describe, expect, test } from 'bun:test';
import { verifyFreebuffDevice } from '../scripts/freebuff-device-contract';
import {
  deviceIdentityPolicy,
  folderBindingPolicy,
  gateDeviceOperationPolicy,
  toolManifestPolicy,
  validateDeviceConfigPolicy,
  validateRelPathPolicy,
} from '../backend/providers/freebuff/device-policy-native';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    if (req.op !== 'device') throw new Error(`Unexpected op: ${req.op}`);
    const cmd = req.command;
    let result: any;
    switch (cmd.op) {
      case 'device_identity':
        result = { id: deviceIdentityPolicy(cmd.sha256_hex) };
        break;
      case 'folder_binding':
        result = {
          binding_id: folderBindingPolicy({
            apiHost: cmd.api_host,
            accountId: cmd.account_id,
            installId: cmd.install_id,
            folderPath: cmd.folder_path,
            dev: cmd.dev,
            ino: cmd.ino,
          }),
        };
        break;
      case 'validate_config':
        result = validateDeviceConfigPolicy({
          enabled: cmd.enabled,
          deviceId: cmd.device_id,
          bindingId: cmd.binding_id,
          cwd: cmd.cwd,
          cwdIsAbs: cmd.cwd_is_abs,
          cwdIsDir: cmd.cwd_is_dir,
          projectId: cmd.project_id,
        });
        break;
      case 'tool_manifest':
        result = { tools: toolManifestPolicy(cmd.safety_mode) };
        break;
      case 'validate_rel_path':
        result = validateRelPathPolicy({
          rel: cmd.rel,
          isAbs: cmd.is_abs,
          isWin32: cmd.is_win32,
        });
        break;
      case 'gate_operation':
        result = gateDeviceOperationPolicy({
          method: cmd.method,
          toolName: cmd.tool_name,
          safetyMode: cmd.safety_mode,
          scopeMode: cmd.scope_mode,
        });
        break;
      default:
        throw new Error(`Unknown device op: ${cmd.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Freebuff native device policy', () => {
  test('matches TS reference across identities, folder bindings, config checks and manifests', () => {
    expect(verifyFreebuffDevice(referenceBridge())).toBe(28);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      toolManifestPolicy('read_only', (_, out) => out.write(JSON.stringify({ tools: 'bad' }))),
    ).toThrow('Invalid native Freebuff device policy result.');
  });
});
