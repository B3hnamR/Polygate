// Validate both reader harnesses using synthetic Bun output while builds are on hold.
import {spawnSync} from 'node:child_process';
import {mkdtempSync, mkdirSync, rmSync, readFileSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {randomBytes} from 'node:crypto';
import {fileURLToPath} from 'node:url';
import {providerVault} from '../backend/storage/provider-vault.ts';

const root=fileURLToPath(new URL('../',import.meta.url));
const dir=mkdtempSync(join(tmpdir(),'pg-vault-fixture-'));
function run(args){
  const child=spawnSync(process.execPath,args,{
    cwd:root,windowsHide:true,timeout:30000,stdio:'inherit',
    env:{...process.env,POLYGATE_HARNESS:'0',PG_VAULT_REFERENCE:dir},
  });
  if(child.status!==0)throw Error('Vault fixture failed');
}
function write(name,settings,snapshot=false){
  const folder=join(dir,name);
  mkdirSync(folder);
  const key=randomBytes(32);
  writeFileSync(join(folder,'vault.key'),key,{flag:'wx'});
  const store=providerVault(folder,key,(file,data)=>writeFileSync(file,data));
  store.save(settings);
  if(snapshot){
    const file=join(folder,'snapshot');
    store.snapshot(file);
    writeFileSync(join(folder,'settings.vault'),readFileSync(file));
  }
}
try{
  run(['test','./scripts/vault-reference.test.ts']);
  const expected=JSON.parse(readFileSync(join(dir,'fixture','expected.json'),'utf8'));
  write('native',expected.settings);
  write('snapshot',expected.changed,true);
  run(['test','./scripts/vault-reader.fixture.ts']);
  const providers=[{id:'demo/模型',kind:'openai'},{id:'zai',kind:'zai'}];
  write('vault-smoke-restore',{providers,zai:{accounts:[]},enabled:false},true);
  write('vault-smoke',{providers:[...providers].reverse(),zai:{accounts:[]},enabled:true});
  process.env.POLYGATE_STATE=join(dir,'state');
  process.env.POLYGATE_HARNESS='1';
  process.env.PG_V2_SMOKE='1';
  (await import('../backend/storage/vault-smoke.ts')).verifyNativeVault();
  console.log('Verified both synthetic reader fixtures with Bun-produced ciphertext.');
}finally{
  rmSync(dir,{recursive:true,force:true});
}
