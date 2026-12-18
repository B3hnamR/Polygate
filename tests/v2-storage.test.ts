import {mkdirSync,existsSync} from 'node:fs';
import {dirname} from 'node:path';
import layout from '../backend/storage/provider-layout.json';
import { afterEach, expect, test } from 'bun:test';
import { mkdtempSync, rmSync, readFileSync, readdirSync, writeFileSync, copyFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { randomBytes, createDecipheriv } from 'node:crypto';
import { providerVault, ProviderReadError } from '../backend/storage/provider-vault';
import { initialSettings, writeFileAtomic } from '../backend/state';
const folders: string[] = [];
afterEach(() => {
  for (const root of folders.splice(0)) rmSync(root, { recursive: true, force: true });
});
function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'pg-vault-check-'));
  folders.push(root);
  const key = randomBytes(32);
  const index = join(root, 'settings.vault');
  const provider = (id: string) => join(root, 'providers', id);
  const open = () => providerVault(root, key, writeFileAtomic);
  const source = initialSettings();
  source.zai = { accounts: [{ id: 'one', name: 'synthetic' }] } as any;
  source.providers.push({
    ...source.providers[0],
    id: '../../outside',
    kind: 'openai',
    apiKey: 'fixture-secret',
  });
  const store = open();
  store.save(source);
  return { root, key, index, provider, open, source, store };
}
test('each provider has independent encrypted revisions and custom names cannot escape', () => {
  const { root, key, index, provider, open, source, store } = fixture();
  const names = readdirSync(join(root, 'providers'));
  expect(names).toHaveLength(source.providers.length);
  expect(names.find((n) => n.startsWith('custom-'))).toMatch(/^custom-[0-9a-f]{64}$/);
  const bytes = readFileSync(index);
  const d = createDecipheriv('aes-256-gcm', key, bytes.subarray(0, 12));
  d.setAuthTag(bytes.subarray(12, 28));
  const manifest = JSON.parse(Buffer.concat([d.update(bytes.subarray(28)), d.final()]).toString());
  expect(manifest.providers).toEqual([]);
  expect(manifest.zai).toBeUndefined();
  expect(JSON.stringify(manifest)).not.toContain('fixture-secret');
  expect(open().load()).toEqual(source);
  const keep = readdirSync(provider('deepai'));
  const prior = readdirSync(provider('zai'));
  source.zai!.accounts = [];
  store.save(source);
  expect(readdirSync(provider('deepai'))).toEqual(keep);
  expect(readdirSync(provider('zai'))).not.toEqual(prior);
  expect(open().load()).toEqual(source);
});
test('failed manifest write leaves all previous revisions usable', () => {
  const { root, key, index, open, source } = fixture();
  const failing = providerVault(root, key, (file, data) => {
    if (file === index) throw Error('disk full');
    writeFileAtomic(file, data);
  });
  const next = failing.load();
  next.providers[0].enabled = false;
  next.zai!.accounts = [];
  expect(() => failing.save(next)).toThrow('disk full');
  expect(open().load()).toEqual(source);
});
test('snapshot remains self-contained when an old revision is retired', () => {
  const { root, store, source, index, open } = fixture();
  const snapshot = join(root, 'snapshot');
  store.snapshot(snapshot);
  store.save(initialSettings());
  copyFileSync(snapshot, index);
  expect(open().load()).toEqual(source);
});
test('damaged provider vault aborts startup without replacing the index', () => {
  const { index, provider, open } = fixture();
  const original = readFileSync(index);
  const folder = provider('zai');
  writeFileSync(join(folder, readdirSync(folder)[0]), 'invalid');
  expect(() => open().load()).toThrow(ProviderReadError);
  expect(readFileSync(index)).toEqual(original);
});

import { prepareProviderData, dataPath } from '../backend/storage/provider-paths';
test('runtime migration is local, repeatable and never overwrites a conflict', () => {
  const { root } = fixture();
  const file = join(root, 'freebuff-device-key.json');
  writeFileSync(file, 'example');
  prepareProviderData(root);
  prepareProviderData(root);
  const target = join(dataPath(root, 'freebuff'), 'freebuff-device-key.json');
  expect(readFileSync(target, 'utf8')).toBe('example');
  writeFileSync(file, 'second');
  expect(() => prepareProviderData(root)).toThrow('Neither copy was overwritten');
  expect(readFileSync(target, 'utf8')).toBe('example');
  expect(readFileSync(file, 'utf8')).toBe('second');
  expect(() => dataPath(root, '../unsafe' as any)).toThrow();
});

test('a later provider conflict leaves earlier source files in place',()=>{
  const {root}=fixture();
  prepareProviderData(root);
  const old=join(root,'zai-autogen.json');
  writeFileSync(old,'first');
  writeFileSync(join(root,'freebuff-device-key.json'),'old');
  const target=join(dataPath(root,'freebuff'),'freebuff-device-key.json');
  writeFileSync(target,'new');
  expect(()=>prepareProviderData(root)).toThrow('Neither copy was overwritten');
  expect(readFileSync(old,'utf8')).toBe('first');
  expect(readFileSync(target,'utf8')).toBe('new');
});

test('every configured v2 path migrates once and unrelated data stays put',()=>{
  const {root}=fixture();
  const sources=new Map<string,string>();
  for(const [kind,paths] of Object.entries(layout)){
    for(const relative of paths){
      const old=join(root,relative);
      mkdirSync(dirname(old),{recursive:true});
      const target=join(root,'providers',kind,'data',relative);
      writeFileSync(old,relative);
      sources.set(old,target);
    }
  }
  const unrelated=join(root,'proxies','leave.txt');
  writeFileSync(unrelated,'other');
  prepareProviderData(root);
  prepareProviderData(root);
  expect(Object.keys(layout)).toHaveLength(8);
  expect(sources.size).toBe(11);
  for(const [source,target] of sources){
    expect(existsSync(source)).toBe(false);
    expect(readFileSync(target,'utf8')).toBe(source.slice(root.length+1).replaceAll('\\','/'));
  }
  expect(readFileSync(unrelated,'utf8')).toBe('other');
});
