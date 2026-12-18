import { existsSync, lstatSync, mkdirSync, renameSync } from 'node:fs';
import { join } from 'node:path';

const priorPaths = {
  zai: ['zai-generator', 'zai-autogen.json', 'genenv', 'ms-playwright'],
  deepai: ['proxies/deepai_clean_proxies.json'],
  freebuff: ['freebuff-device-key.json', 'freebuff-device-journal', 'freebuff-workspace-pending.json'],
  qwenwork: ['qwenwork-signup'],
  workbuddy: [],
  opencode: ['bridge', 'unused-protocol-settings.json'],
  kilo: [],
  nexamodel: [],
} as const;
export type Integration = keyof typeof priorPaths;

export function dataPath(root: string, kind: Integration) {
  if (!Object.hasOwn(priorPaths, kind)) throw Error('Unknown provider');
  return join(root, 'providers', kind, 'data');
}

function ensureChild(parent: string, name: string) {
  const child = join(parent, name);
  if (!existsSync(child)) mkdirSync(child, { mode: 0o700 });
  const info = lstatSync(child);
  if (info.isSymbolicLink() || !info.isDirectory()) throw Error('Invalid provider data directory');
  return child;
}

// The only migration source is this v2 profile. Never inspect a sibling installation.
export function prepareProviderData(root: string) {
  const base = ensureChild(root, 'providers');
  for (const kind of Object.keys(priorPaths) as Integration[]) {
    const data = ensureChild(ensureChild(base, kind), 'data');
    for (const relative of priorPaths[kind]) {
      const old = join(root, relative);
      if (!existsSync(old)) continue;
      if (
        lstatSync(old).isSymbolicLink() ||
        (relative.includes('/') && lstatSync(join(root, 'proxies')).isSymbolicLink())
      ) {
        throw Error('Refusing to relocate linked provider data');
      }
      const target = join(data, relative);
      if (existsSync(target))
        throw Error('Both old and new v2 data exist for ' + kind + '. Neither copy was overwritten.');
      if (relative.includes('/')) ensureChild(data, 'proxies');
      renameSync(old, target);
    }
  }
}
