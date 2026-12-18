import {strict as assert} from 'node:assert';
import {readFileSync} from 'node:fs';
import {dirname,join} from 'node:path';
import {providerVault} from './provider-vault';

export function verifyNativeVault(){
  const state=process.env.POLYGATE_STATE;
  if(!state || process.env.POLYGATE_HARNESS!=='1' || process.env.PG_V2_SMOKE!=='1')
    throw Error('Temporary smoke profile required');
  function load(folder:string){
    const root=join(dirname(state!),folder);
    const key=readFileSync(join(root,'vault.key'));
    return providerVault(root,key,()=>{throw Error('Unexpected smoke fixture write');}).load();
  }
  const providers=[{id:'demo/模型',kind:'openai'},{id:'zai',kind:'zai'}];
  assert.deepEqual(load('vault-smoke-restore'),{providers,zai:{accounts:[]},enabled:false});
  assert.deepEqual(load('vault-smoke'),{providers:[...providers].reverse(),zai:{accounts:[]},enabled:true});
}
