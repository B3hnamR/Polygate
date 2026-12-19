import type {McpServer} from '../types';
import path from 'node:path';
import {spawn,type ChildProcess} from 'node:child_process';

type Program=Pick<McpServer,'command'|'args'|'env'|'cwd'>;
export function publicEnvironment(){
  return Object.fromEntries(Object.entries(process.env).filter(([name])=>!/^POLYGATE_/i.test(name)));
}

export function programConfig(host:string,s:Program){
  if(!path.isAbsolute(host)||!s.command?.trim()||s.command.includes('\0')||(s.args?.length??0)>100)
    throw Error('Invalid local MCP program.');
  const packet=Buffer.from(JSON.stringify({command:s.command,args:s.args??[],env:s.env??{},cwd:s.cwd||undefined})+'\n');
  if(packet.length>1024*1024)throw Error('Local MCP configuration exceeds 1 MiB.');
  return packet;
}

export function startProgram(host:string,s:Program):ChildProcess{
  const config=programConfig(host,s);
  const proc=spawn(host,['--mcp-stdio'],{env:publicEnvironment(),windowsHide:true,stdio:['pipe','pipe','pipe']});
  // Write before initialize. Subsequent stdin writes preserve ordering even
  // when the configuration is larger than the pipe buffer.
  proc.once('spawn',()=>{if(proc.stdin.writable)proc.stdin.write(config);});
  return proc;
}

export function stopProgram(proc:ChildProcess){
  proc.stdin?.end();
  if(proc.exitCode!==null||proc.signalCode!==null||!proc.pid)return;
  // A blocked server may stop reading stdin. Force termination only after
  // allowing the supervisor to observe EOF and stop descendants.
  const timer=setTimeout(()=>{
    if(proc.exitCode===null&&proc.signalCode===null)proc.kill();
  },2000);
  timer.unref();
  proc.once('exit',()=>clearTimeout(timer));
}
