import { randomBytes, randomUUID } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { deepaiIdentity } from '../../state';
import { fingerprintPolicy, validHostIdPolicy } from './identity-policy';

export const DEEPAI_APP_VERSION = '0.3.54';
export const DEEPAI_DEFAULT_LANE = '9';

// Generated once per gateway process to match DeepAI Code's per-process instance header.
export const PROCESS_INSTANCE = randomBytes(16).toString('hex');

let cachedHostId: string | undefined;

export function fingerprint(rawId: string): string {
  return fingerprintPolicy(rawId, deepaiIdentity);
}

export function newMachineUuid(): string {
  return randomUUID();
}

function validHostId(raw: string): string {
  return validHostIdPolicy(raw, deepaiIdentity);
}

function detectHostMachineId(): string {
  const fromEnv = validHostId(process.env.DEEPAI_MACHINE_ID || '');
  if (fromEnv) return fromEnv;

  try {
    if (process.platform === 'win32') {
      try {
        const ps = execFileSync(
          'powershell.exe',
          ['-NoProfile', '-NonInteractive', '-Command', '(Get-CimInstance Win32_ComputerSystemProduct).UUID'],
          { timeout: 3000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
        );
        const found = validHostId(ps);
        if (found) return found;
      } catch { /* fall back to MachineGuid */ }

      try {
        const reg = execFileSync(
          'reg.exe',
          ['query', 'HKLM\\SOFTWARE\\Microsoft\\Cryptography', '/v', 'MachineGuid'],
          { timeout: 3000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
        );
        const m = /MachineGuid\s+REG_SZ\s+([^\r\n]+)/i.exec(reg);
        if (m) {
          const found = validHostId(m[1]);
          if (found) return found;
        }
      } catch { /* ignore */ }
    } else if (process.platform === 'darwin') {
      const out = execFileSync(
        'ioreg',
        ['-rd1', '-c', 'IOPlatformExpertDevice'],
        { timeout: 3000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
      );
      const m = /"IOPlatformUUID"\s*=\s*"([^"]+)"/.exec(out);
      if (m) {
        const found = validHostId(m[1]);
        if (found) return found;
      }
    } else {
      for (const file of ['/etc/machine-id', '/var/lib/dbus/machine-id']) {
        if (!existsSync(file)) continue;
        const found = validHostId(readFileSync(file, 'utf8'));
        if (found) return found;
      }
    }
  } catch { /* fallback empty */ }

  return '';
}

export function hostMachineId(): string {
  const fromEnv = validHostId(process.env.DEEPAI_MACHINE_ID || '');
  if (fromEnv) return fromEnv;
  if (cachedHostId === undefined) cachedHostId = detectHostMachineId();
  return cachedHostId;
}

export function machineFingerprintFor(account?: { machineId?: string }): string {
  const raw = account?.machineId?.trim() || hostMachineId();
  return raw ? fingerprint(raw) : '';
}

export function __resetHostMachineCache() {
  cachedHostId = undefined;
}
