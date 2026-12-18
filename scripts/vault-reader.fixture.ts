import {expect, test} from 'bun:test';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {providerVault} from '../backend/storage/provider-vault';

test('worker reads the native provider manifest and separate pre-restore file',()=>{
  const base=process.env.PG_VAULT_REFERENCE;
  if(!base)throw Error('Use the isolated vault parity harness');
  const expected=JSON.parse(readFileSync(join(base,'fixture','expected.json'),'utf8'));
  const load=(folder:string)=>{
    const dir=join(base,folder);
    const key=readFileSync(join(dir,'vault.key'));
    return providerVault(dir,key,()=>{throw Error('Unexpected fixture write');}).load();
  };
  expect(load('native')).toEqual(expected.settings);
  expect(load('snapshot')).toEqual(expected.changed);
});
