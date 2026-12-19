import { strict as assert } from 'node:assert';
import {
  deviceIdentityPolicy,
  folderBindingPolicy,
  gateDeviceOperationPolicy,
  toolManifestPolicy,
  validateDeviceConfigPolicy,
  validateRelPathPolicy,
} from '../backend/providers/freebuff/device-policy-native';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyFreebuffDevice(bridge: ProviderBridge) {
  let count = 0;
  for (const hex of [
    '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
    'ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff',
  ]) {
    assert.equal(deviceIdentityPolicy(hex, bridge), deviceIdentityPolicy(hex));
    count++;
  }
  for (const input of [
    {
      apiHost: 'https://www.codebuff.com/',
      accountId: 'acc1',
      installId: '01234567-89ab-4def-a123-456789abcdef',
      folderPath: 'C:\\work\\repo',
      dev: '12345',
      ino: '67890',
    },
    {
      apiHost: 'https://www.codebuff.com',
      accountId: 'acc2',
      installId: '01234567-89ab-4def-a123-456789abcdef',
      folderPath: '/tmp/repo',
      dev: '9999999999999999999999',
      ino: '42',
    },
  ]) {
    assert.equal(folderBindingPolicy(input, bridge), folderBindingPolicy(input));
    count++;
  }
  for (const input of [
    {
      enabled: false,
      deviceId: 'bad',
      bindingId: 'bad',
      cwd: '',
      cwdIsAbs: false,
      cwdIsDir: false,
      projectId: '',
    },
    {
      enabled: true,
      deviceId: '01234567-89ab-4def-a123-456789abcdef',
      bindingId: '01234567-89ab-4def-a123-456789abcdef',
      cwd: 'C:\\work',
      cwdIsAbs: true,
      cwdIsDir: true,
      projectId: 'proj_1',
    },
    {
      enabled: true,
      deviceId: 'bad',
      bindingId: '01234567-89ab-4def-a123-456789abcdef',
      cwd: 'C:\\work',
      cwdIsAbs: true,
      cwdIsDir: true,
      projectId: 'proj_1',
    },
    {
      enabled: true,
      deviceId: '01234567-89ab-4def-a123-456789abcdef',
      bindingId: '01234567-89ab-4def-a123-456789abcdef',
      cwd: 'relative',
      cwdIsAbs: false,
      cwdIsDir: false,
      projectId: 'proj_1',
    },
    {
      enabled: true,
      deviceId: '01234567-89ab-4def-a123-456789abcdef',
      bindingId: '01234567-89ab-4def-a123-456789abcdef',
      cwd: 'C:\\work',
      cwdIsAbs: true,
      cwdIsDir: false,
      projectId: 'proj_1',
    },
    {
      enabled: true,
      deviceId: '01234567-89ab-4def-a123-456789abcdef',
      bindingId: '01234567-89ab-4def-a123-456789abcdef',
      cwd: 'C:\\work',
      cwdIsAbs: true,
      cwdIsDir: true,
      projectId: 'bad space!',
    },
  ]) {
    assert.deepEqual(validateDeviceConfigPolicy(input, bridge), validateDeviceConfigPolicy(input));
    count++;
  }
  for (const mode of ['read_only', 'full_tools'] as const) {
    assert.deepEqual(toolManifestPolicy(mode, bridge), toolManifestPolicy(mode));
    count++;
  }
  for (const input of [
    { rel: 'src/index.ts', isAbs: false, isWin32: true },
    { rel: '../secret', isAbs: false, isWin32: false },
    { rel: 'C:\\Windows\\System32', isAbs: false, isWin32: true },
    { rel: 'sub/CON.txt', isAbs: false, isWin32: true },
    { rel: 'sub/CON.txt', isAbs: false, isWin32: false },
    { rel: 'a//b/', isAbs: false, isWin32: false },
    { rel: '', isAbs: false, isWin32: false },
    { rel: 'bad\0path', isAbs: false, isWin32: false },
  ]) {
    assert.deepEqual(validateRelPathPolicy(input, bridge), validateRelPathPolicy(input));
    count++;
  }
  for (const input of [
    { method: 'manifest', toolName: '', safetyMode: 'read_only', scopeMode: '' },
    { method: 'receipt', toolName: '', safetyMode: 'read_only', scopeMode: '' },
    { method: 'tool', toolName: 'read_file', safetyMode: 'read_only', scopeMode: '' },
    { method: 'tool', toolName: 'write_file', safetyMode: 'read_only', scopeMode: '' },
    { method: 'tool', toolName: 'write_file', safetyMode: 'full_tools', scopeMode: 'plan' },
    { method: 'tool', toolName: 'write_file', safetyMode: 'full_tools', scopeMode: 'build' },
    { method: 'exec', toolName: '', safetyMode: 'full_tools', scopeMode: 'build' },
    { method: 'other', toolName: '', safetyMode: 'full_tools', scopeMode: '' },
  ]) {
    assert.deepEqual(gateDeviceOperationPolicy(input, bridge), gateDeviceOperationPolicy(input));
    count++;
  }
  return count;
}
