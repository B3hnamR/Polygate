import type {Backup} from './agent-backup';
import {runAgentHelper} from './agent-host';
import path from 'node:path';

const failed=()=>Error('Agent backup failed. Check folder access and free space before trying again.');
const relative=(name:unknown):name is string=>typeof name==='string' && !name.includes('\0')
  && !name.includes('\\') && !path.isAbsolute(name) && !(process.platform==='win32'&&name.includes(':'))
  && name.split('/').every(part=>part!==''&&part!=='.'&&part!=='..');

export function snapshotReply(text:string,maxFiles:number):Backup{
  let reply;
  try {reply=JSON.parse(text);} catch {throw failed();}
  if(!reply?.files||typeof reply.files!=='object'||Array.isArray(reply.files)
    ||!Array.isArray(reply.excluded)||reply.excluded.some((name:unknown)=>name!==''&&!relative(name))
    ||(reply.limited!==undefined&&typeof reply.limited!=='boolean'))throw failed();
  const files:Backup['files']=Object.create(null);
  for(const [name,file] of Object.entries<any>(reply.files)){
    if(--maxFiles<0||!relative(name)||typeof file?.hash!=='string'||!/^[a-f0-9]{64}$/.test(file.hash)
      ||!Number.isInteger(file.mode)||file.mode<0||file.mode>0o777)throw failed();
    files[name]={hash:file.hash,mode:file.mode};
  }
  return {files,excluded:reply.excluded,...(reply.limited?{limited:true}:{})};
}

export async function captureNative(host:string,folder:string,root:string,key:string,files:number,bytes:number){
  if(!path.isAbsolute(folder)||!path.isAbsolute(root)||!/^[a-f0-9]{64}$/.test(key))throw failed();
  const input=JSON.stringify({folder,root,key,files,bytes});
  return snapshotReply(await runAgentHelper(host,'--agent-capture',input,failed),files);
}
