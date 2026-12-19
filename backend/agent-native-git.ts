import {execFile} from 'node:child_process';
import path from 'node:path';

const failed=()=>Error('Git inspection failed. Check folder access and repository configuration in your Git client.');
export function inspectionRequest(folder:string,file?:string){
  if(!path.isAbsolute(folder))throw failed();
  if(file!==undefined){
    const rel=path.relative(folder,path.resolve(folder,file));
    if(!file||file.includes('\0')||path.isAbsolute(file)||rel==='..'||rel.startsWith('..'+path.sep)||path.isAbsolute(rel))
      throw Error('Choose a file inside this working folder.');
  }
  return JSON.stringify({folder,file,confirmed:true});
}

export function inspectionReply(text:string,file?:string){
  let reply:any;
  try{reply=JSON.parse(text);}catch{throw failed();}
  if(typeof reply?.error==='string')throw Error(reply.error);
  if(reply?.repository===false)return {repository:false};
  if(reply?.repository!==true)throw failed();
  if(file!==undefined){
    if(reply.file!==file||typeof reply.worktree!=='string'||typeof reply.staged!=='string'
      ||typeof reply.truncated!=='boolean'||reply.worktree.length>200000||reply.staged.length>200000)throw failed();
  }else if(!Array.isArray(reply.files)||!Array.isArray(reply.commits)
    ||typeof reply.branch!=='string'||!Number.isSafeInteger(reply.at))throw failed();
  return reply;
}

// The desktop parent supplies this executable path once. The request cannot
// select a program or arguments. Repository paths travel only via stdin.
export async function inspectNativeGit(host:string,folder:string,file?:string){
  if(!path.isAbsolute(host))throw failed();
  const input=inspectionRequest(folder,file);
  const env=Object.fromEntries(Object.entries(process.env)
    .filter(([key])=>!/^GIT_|^POLYGATE_|^OPENCODE_|(?:TOKEN|PASSWORD|SECRET|API_KEY)/i.test(key)));
  return new Promise((resolve,reject)=>{
    const child=execFile(host,['--agent-git-inspect'],{
      env,windowsHide:true,timeout:50000,maxBuffer:40*1024*1024,encoding:'utf8',
    },(error,stdout)=>{
      if(error)return reject(failed());
      try{resolve(inspectionReply(stdout,file));}catch(e){reject(e);}
    });
    child.stdin?.on('error',()=>reject(failed()));
    child.stdin?.end(input);
  });
}
