import {existsSync,readFileSync,writeFileSync} from 'node:fs';
import {providerVault} from '../backend/storage/provider-vault';
import {verifyVaultWriter} from '../scripts/vault-contract';
import {test,expect} from 'bun:test';
import {createDecipheriv,createHmac,randomBytes} from 'node:crypto';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {vaultClient} from '../backend/storage/native-vault';
import type {Settings} from '../backend/types';

const root=join(tmpdir(),'fixture-模型');
const master=randomBytes(32);
const settings={providers:[],label:'synthetic-vault-value'} as unknown as Settings;

test('native vault receives UTF-8 byte lengths and distinct encrypted requests',()=>{
  const packets:Buffer[]=[];
  const client=vaultClient(root,master,(path,n,packet,len)=>{
    expect(n).toBe(Buffer.byteLength(root));
    expect(path.toString()).toBe(root);
    expect(len).toBe(packet.length);
    expect(packet.includes('synthetic-vault-value')).toBe(false);
    packets.push(packet);
    return 0;
  });
  client.save(settings);
  client.save(settings);
  client.snapshot(join(root,'settings.vault.before-restore-123'));
  expect(packets[0].equals(packets[1])).toBe(false);
  const key=createHmac('sha256',master).update('provider-v2/vault-bridge/v1').digest();
  const messages=packets.map(bytes=>{
    const d=createDecipheriv('aes-256-gcm',key,bytes.subarray(0,12));
    d.setAuthTag(bytes.subarray(12,28));
    return JSON.parse(Buffer.concat([d.update(bytes.subarray(28)),d.final()]).toString());
  });
  expect(messages).toEqual([{op:'save',settings},{op:'save',settings},{op:'snapshot',stamp:123}]);
});

test('native failure reaches the caller synchronously without retry',()=>{
  let calls=0;
  const client=vaultClient(root,master,()=>{calls++;return 4;});
  expect(()=>client.save(settings)).toThrow('disk space');
  for(const name of ['../other','settings.vault','settings.vault.before-restore--1','settings.vault.before-restore-01'])
    expect(()=>client.snapshot(join(root,name))).toThrow('snapshot path');
  expect(calls).toBe(1);
});

test('encrypted client contract against an isolated TypeScript receiver',()=>{
  verifyVaultWriter((root,master)=>vaultClient(root,master,(path,n,bytes,len)=>{
    expect(n).toBe(path.length);
    expect(len).toBe(bytes.length);
    const dir=path.toString('utf8');
    const diskKey=readFileSync(join(dir,'vault.key'));
    const key=createHmac('sha256',diskKey).update('provider-v2/vault-bridge/v1').digest();
    try{
      const decipher=createDecipheriv('aes-256-gcm',key,bytes.subarray(0,12));
      decipher.setAuthTag(bytes.subarray(12,28));
      const data=Buffer.concat([decipher.update(bytes.subarray(28)),decipher.final()]);
      const request=JSON.parse(data.toString('utf8'));
      const store=providerVault(dir,diskKey,(file,value)=>writeFileSync(file,value));
      store.load();
      if(request.op==='snapshot'){
        const file=join(dir,'settings.vault.before-restore-'+request.stamp);
        if(existsSync(file))return 2;
        store.snapshot(file);
      }else store.save(request.settings);
      return 0;
    }catch{return 1;}
  }));
});
