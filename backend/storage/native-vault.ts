import {createHmac} from 'node:crypto';
import {isAbsolute,join} from 'node:path';
import type {Settings} from '../types';
import {encrypt} from './provider-vault';

export type VaultCommit=(path:Buffer,packet:Buffer)=>number;

const errors=[
  '',
  'Cannot verify the settings vault. Check the matching key and provider files.',
  'A settings snapshot already exists. Retry the restore.',
  'Cannot write the settings vault. Check profile permissions.',
  'Cannot save settings. Check the profile directory and available disk space.',
];

export function vaultClient(root:string,master:Buffer,commit:VaultCommit){
  if(!isAbsolute(root)||master.length!==32)throw Error('Invalid settings profile');
  const key=createHmac('sha256',master).update('provider-v2/vault-bridge/v1').digest();
  const path=Buffer.from(root);
  function send(request:object){
    const packet=encrypt(key,JSON.stringify(request));
    const result=commit(path,packet);
    if(result!==0)throw Error(errors[result]||'Native settings writer failed. Restart PolyGate.');
  }
  return {
    save(settings:Settings){send({op:'save',settings});},
    snapshot(file:string){
      const prefix=join(root,'settings.vault.before-restore-');
      const stamp=Number(file.slice(prefix.length));
      if(!Number.isSafeInteger(stamp)||stamp<0||file!==prefix+stamp)
        throw Error('Invalid restore snapshot path');
      send({op:'snapshot',stamp});
    },
  };
}

export function desktopVault(root:string,master:Buffer,library:string){
  if(!isAbsolute(library))throw Error('Expected the desktop vault library beside PolyGate');
  const {dlopen}=require('bun:ffi') as typeof import('bun:ffi');
  const handle=dlopen(library,{
    pg_compatible_page_v1:{args:['buffer','buffer_length'],returns:'u64'},
    pg_vault_commit_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
  });
  return {
    ...vaultClient(root,master,(path,packet)=>handle.symbols.pg_vault_commit_v1(path,path,packet,packet)),
    locatePage:(bytes:Buffer)=>handle.symbols.pg_compatible_page_v1(bytes,bytes),
  };
}
