import { createHash, createCipheriv, createDecipheriv, createHmac, randomBytes } from 'node:crypto';
import { existsSync, readFileSync, mkdirSync, lstatSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import type { Provider, Settings } from '../types';

const pools = ['zai', 'deepai', 'qwenwork', 'workbuddy', 'freebuff'] as const;
const builtins = new Set<string>([...pools, 'kilo', 'opencode', 'nexamodel']);
type Block = { entries: [number, Provider][]; pool?: unknown };
type Writer = (file: string, data: Buffer) => void;
type Reference = { folder: string; revision: string };
type Config = Settings & { providerFiles?: Reference[] };
export class ProviderReadError extends Error {}

function folderOf(p: Provider) {
  if (p.kind === 'free' && p.id === 'opencode') return 'opencode';
  if (p.id === 'nexamodel' && p.kind === 'openai') return 'nexamodel';
  if (p.kind === p.id && builtins.has(p.kind)) return p.kind;
  // Do not interpolate a user-supplied name in a path.
  return 'custom-' + createHash('sha256').update(p.id).digest('hex');
}
function directory(root: string, name: string, write: boolean) {
  if (!builtins.has(name) && !/^custom-[a-f0-9]{64}$/.test(name)) throw Error('Invalid provider directory');
  const base = join(root, 'providers');
  const dir = join(base, name);
  for (const path of [base, dir]) {
    if (write && !existsSync(path)) mkdirSync(path, { mode: 0o700 });
    const stat = lstatSync(path);
    if (!stat.isDirectory() || stat.isSymbolicLink()) throw Error('Provider path must be a directory');
  }
  return dir;
}
export function encrypt(key: Buffer, plain: string) {
  const nonce = randomBytes(12);
  const cipher = createCipheriv('aes-256-gcm', key, nonce);
  const bytes = Buffer.concat([cipher.update(plain, 'utf8'), cipher.final()]);
  return Buffer.concat([nonce, cipher.getAuthTag(), bytes]);
}
function decrypt(key: Buffer, raw: Buffer) {
  const cipher = createDecipheriv('aes-256-gcm', key, raw.subarray(0, 12));
  cipher.setAuthTag(raw.subarray(12, 28));
  return Buffer.concat([cipher.update(raw.subarray(28)), cipher.final()]).toString('utf8');
}
export function providerVault(root: string, master: Buffer, write: Writer) {
  const index = join(root, 'settings.vault');
  const derive = (folder: string) =>
    createHmac('sha256', master)
      .update('provider-v2/' + folder)
      .digest();
  const revision = (key: Buffer, data: string) =>
    createHmac('sha256', key)
      .update('revision/' + data)
      .digest('hex');
  const pathFor = ({ folder, revision }: Reference, create = false) => {
    if (!/^[a-f0-9]{64}$/.test(revision)) throw Error('Invalid provider revision');
    return join(directory(root, folder, create), revision + '.vault');
  };
  let committed: Reference[] = [];
  function load(): Settings {
    const saved: Config = JSON.parse(decrypt(master, readFileSync(index)));
    if (!saved.providerFiles) return saved;
    const refs = saved.providerFiles;
    delete saved.providerFiles;
    const ordered: Provider[] = [];
    for (const ref of refs) {
      try {
        const file = pathFor(ref);
        if (!lstatSync(file).isFile()) throw Error('Expected file');
        const key = derive(ref.folder);
        const data = decrypt(key, readFileSync(file));
        if (revision(key, data) !== ref.revision) throw Error('Revision mismatch');
        const block = JSON.parse(data);
        for (const [i, p] of block.entries) ordered[i] = p;
        for (const kind of pools)
          if (ref.folder === kind && block.pool !== undefined) saved[kind] = block.pool;
      } catch {
        throw new ProviderReadError(
          'Cannot open ' +
            ref.folder +
            ' provider data. Restore its matching vault before restarting. No settings were replaced.',
        );
      }
    }
    saved.providers = ordered;
    committed = refs;
    return saved;
  }
  function save(settings: Settings) {
    const shared: Config = { ...settings, providers: [] };
    const blocks = new Map<string, Block>();
    settings.providers.forEach((p, i) => {
      const folder = folderOf(p);
      const block: Block = blocks.get(folder) ?? { entries: [] };
      block.entries.push([i, p]);
      blocks.set(folder, block);
    });
    for (const kind of pools) {
      const block: Block = blocks.get(kind) ?? { entries: [] };
      if (settings[kind] !== undefined) {
        block.pool = settings[kind];
        blocks.set(kind, block);
      }
      delete shared[kind];
    }
    const next: Reference[] = [];
    const created: string[] = [];
    try {
      for (const [folder, block] of blocks) {
        const data = JSON.stringify(block);
        const key = derive(folder);
        const ref = { folder, revision: revision(key, data) };
        const target = pathFor(ref, true);
        if (!existsSync(target)) {
          write(target, encrypt(key, data));
          created.push(target);
        } else if (!lstatSync(target).isFile() || decrypt(key, readFileSync(target)) !== data) {
          throw new ProviderReadError('Provider revision corrupted: ' + folder);
        }
        next.push(ref);
      }
      // The encrypted manifest is the single commit point for all provider revisions.
      shared.providerFiles = next;
      write(index, encrypt(master, JSON.stringify(shared)));
    } catch (error) {
      for (const file of created)
        try {
          unlinkSync(file);
        } catch {
          /* Unreferenced immutable revision. */
        }
      throw error;
    }
    const previous = committed;
    committed = next;
    for (const old of previous)
      if (!next.some((ref) => ref.folder === old.folder && ref.revision === old.revision)) {
        try {
          unlinkSync(pathFor(old));
        } catch {
          /* Committed state does not depend on garbage collection. */
        }
      }
  }
  function snapshot(file: string) {
    // A pre-restore snapshot must outlive the individual revisions it references.
    const saved = providerVault(root, master, write).load();
    write(file, encrypt(master, JSON.stringify(saved)));
  }
  return { load, save, snapshot };
}
