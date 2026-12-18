import assert from 'node:assert/strict';
import {copyFileSync,mkdirSync,readFileSync} from 'node:fs';
import {join} from 'node:path';
import {randomBytes} from 'node:crypto';

export async function verifyRestore(){
  if(process.env.POLYGATE_HARNESS!=='1'||process.env.POLYGATE_V2_QUEUE!=='synthetic')
    throw Error('Temporary worker fixture required');
  const {settings,stateDir,persist}=await import('../backend/state');
  assert.equal(readFileSync(join(stateDir,'.polygate-harness-owner'),'utf8'),String(process.pid));
  const {createBackup,restoreBackup}=await import('../backend/backup');
  const {providerVault}=await import('../backend/storage/provider-vault');
  const key=readFileSync(join(stateDir,'vault.key'));
  const load=dir=>providerVault(dir,key,()=>{throw Error('Reader cannot write');}).load();
  const passphrase=randomBytes(24).toString('hex');
  settings.maxQueue=42;
  persist();
  const backup=createBackup(passphrase);
  settings.maxQueue=23;
  persist();
  const index=join(stateDir,'settings.vault');
  const committed=readFileSync(index);
  const now=Date.now;
  const stamp=now();
  mkdirSync(join(stateDir,'settings.vault.before-restore-'+stamp));
  try{
    Date.now=()=>stamp;
    assert.throws(()=>restoreBackup(backup.content,passphrase,false));
    assert.deepEqual(readFileSync(index),committed);
    assert.equal(settings.maxQueue,23);
    Date.now=()=>stamp+1;
    const result=restoreBackup(backup.content,passphrase,false);
    assert.equal(settings.maxQueue,42);
    assert.equal(load(stateDir).maxQueue,42);
    const restore=join(stateDir,'restore-check');
    mkdirSync(restore);
    copyFileSync(join(stateDir,result.kept),join(restore,'settings.vault'));
    assert.equal(load(restore).maxQueue,23);
  }finally{Date.now=now;}
}
