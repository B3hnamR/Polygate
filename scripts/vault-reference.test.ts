import {test,expect} from 'bun:test';
import {randomBytes} from 'node:crypto';
import {mkdtempSync,mkdirSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {providerVault} from '../backend/storage/provider-vault';
import type {Settings} from '../backend/types';

test('synthetic provider manifest retains ordering, independent pools and snapshot recovery',()=>{
  const target=process.env.PG_VAULT_REFERENCE;
  const root=target?join(target,'fixture'):mkdtempSync(join(tmpdir(),'pg-vault-test-'));
  if(target)mkdirSync(root);
  try{
    const master=randomBytes(32);
    writeFileSync(join(root,'vault.key'),master,{flag:'wx'});
    const write=(file:string,data:Buffer)=>writeFileSync(file,data);
    const vault=providerVault(root,master,write);
    const pools=['zai','deepai','qwenwork','workbuddy','freebuff'];
    const settings={
      providers:[
        {id:'zai',kind:'zai'},
        {id:'example/模型',kind:'openai'},
        {id:'qwenwork',kind:'qwenwork'},
        {id:'opencode',kind:'free'},
        {id:'workbuddy',kind:'workbuddy'},
        {id:'deepai',kind:'deepai'},
        {id:'freebuff',kind:'freebuff'},
      ],
      ...Object.fromEntries(pools.map(id=>[id,{accounts:[{name:'fixture-'+id}],enabled:true}])),
      enabled:true,
    } as unknown as Settings;
    vault.save(settings);
    expect(vault.load()).toEqual(settings);
    const snapshot=join(root,'restore.vault');
    vault.snapshot(snapshot);
    const changed={...settings,providers:[...settings.providers].reverse(),enabled:false};
    vault.save(changed);
    expect(vault.load()).toEqual(changed);
    const restore=join(root,'restore-check');
    mkdirSync(restore);
    writeFileSync(join(restore,'settings.vault'),readFileSync(snapshot),{flag:'wx'});
    expect(providerVault(restore,master,write).load()).toEqual(settings);
    if(target)writeFileSync(join(root,'expected.json'),JSON.stringify({settings,changed}),{flag:'wx'});
  }finally{if(!target)rmSync(root,{recursive:true,force:true});}
});
