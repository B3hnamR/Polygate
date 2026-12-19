import {execFile} from 'node:child_process';
import path from 'node:path';

// The desktop parent supplies this executable once. Only fixed modes are
// available to callers. Working paths and backup metadata travel over stdin.
export function runAgentHelper(host:string,mode:'--agent-git-inspect'|'--agent-capture',input:string,failed:()=>Error){
  if(!path.isAbsolute(host))throw failed();
  const env=Object.fromEntries(Object.entries(process.env)
    .filter(([key])=>!/^GIT_|^POLYGATE_|^OPENCODE_|(?:TOKEN|PASSWORD|SECRET|API_KEY)/i.test(key)));
  const capture=mode==='--agent-capture';
  return new Promise<string>((resolve,reject)=>{
    const child=execFile(host,[mode],{
      env,windowsHide:true,timeout:capture?300000:50000,maxBuffer:(capture?64:40)*1024*1024,encoding:'utf8',
    },(error,stdout)=>error?reject(failed()):resolve(stdout));
    child.stdin?.on('error',()=>reject(failed()));
    child.stdin?.end(input);
  });
}
