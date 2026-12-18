import {strict as assert} from 'node:assert';
import {randomBytes} from 'node:crypto';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {mkdtempSync,mkdirSync,readFileSync,readdirSync,rmSync,writeFileSync,copyFileSync} from 'node:fs';
import {providerVault} from '../backend/storage/provider-vault';
import type {Settings} from '../backend/types';

type Writer={save:(value:Settings)=>void;snapshot:(path:string)=>void};
export function verifyVaultWriter(connect:(root:string,key:Buffer)=>Writer){
  const temp=mkdtempSync(join(tmpdir(),'pg-vault-contract-'));
  try{
    const root=join(temp,'模型 profile');
    mkdirSync(root);
    const master=randomBytes(32);
    const keyFile=join(root,'vault.key');
    writeFileSync(keyFile,master,{flag:'wx'});
    const index=join(root,'settings.vault');
    const original={
      providers:[{id:'zai',kind:'zai'},{id:'test/模型',kind:'openai'},{id:'opencode',kind:'free'}],
      zai:{accounts:[{name:'synthetic'}]},deepai:{accounts:[]},enabled:true,
    } as unknown as Settings;
    const write=(file:string,data:Buffer)=>writeFileSync(file,data);
    const read=(dir:string)=>providerVault(dir,master,write).load();
    providerVault(root,master,write).save(original);
    const writer=connect(root,master);
    const before=join(root,'settings.vault.before-restore-123');
    writer.snapshot(before);
    const changed={...original,providers:[...original.providers].reverse(),enabled:false};
    writer.save(changed);
    assert.deepEqual(read(root),changed);
    assert.throws(()=>writer.snapshot(before));
    const restore=join(temp,'restore');
    mkdirSync(restore);
    copyFileSync(before,join(restore,'settings.vault'));
    assert.deepEqual(read(restore),original);
    const committed=readFileSync(index);
    writeFileSync(keyFile,randomBytes(32));
    assert.throws(()=>writer.save(original));
    assert.deepEqual(readFileSync(index),committed);
    writeFileSync(keyFile,master);
    const pool=join(root,'providers','zai');
    const revision=join(pool,readdirSync(pool).find(name=>name.endsWith('.vault'))!);
    const intact=readFileSync(revision);
    writeFileSync(revision,'corrupt');
    assert.throws(()=>writer.save(original));
    assert.deepEqual(readFileSync(index),committed);
    writeFileSync(revision,intact);
    writer.save(original);
    assert.deepEqual(read(root),original);
  } finally {rmSync(temp,{recursive:true,force:true});}
}
