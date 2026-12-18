import { homedir } from 'node:os';
import { join, resolve } from 'node:path';

export function zcodeDataDir(): string {
  const home = homedir();
  const expand = (value: string) => value === '~' ? home : /^~[\\/]/.test(value) ? join(home, value.slice(2)) : value;
  const override = process.env.ZCODE_HOME?.trim();
  if (override) return resolve(expand(override));
  const base = process.env.ZCODE_DATA_BASE_DIR?.trim();
  return base ? join(resolve(expand(base)), '.zcode') : join(home, '.zcode');
}
