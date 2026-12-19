// Run only with an authorized matching host. No configured programs or user profile.
import {strict as assert} from 'node:assert';
import {once} from 'node:events';
import {mkdtempSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {createInterface} from 'node:readline';
import {startProgram,stopProgram} from '../backend/mcp/program';

const host=process.argv[2];
if(!host||!path.isAbsolute(host))throw Error('Supply the absolute matching host path.');
const dir=mkdtempSync(path.join(tmpdir(),'pg mcp-'));
const args=['literal %PATH%','a & b','工具'];
const file=path.join(dir,'echo.cjs');
writeFileSync(file,[
  "const rl=require('node:readline').createInterface({input:process.stdin});",
  "rl.on('line',line=>console.log(JSON.stringify({msg:JSON.parse(line),args:process.argv.slice(2),",
  "test:process.env.EXAMPLE,cwd:process.cwd(),private:Object.keys(process.env).some(k=>/^polygate_/i.test(k))})));",
].join('\n'));
try{
  const server=startProgram(host,{command:process.execPath,args:[file,...args],cwd:dir,env:{EXAMPLE:'fixture'}});
  const signal=AbortSignal.timeout(10000);
  const closed=once(server,'close',{signal});
  const output=createInterface({input:server.stdout!});
  const reply=once(output,'line',{signal});
  server.stdin!.on('error',()=>{});
  try{
    await once(server,'spawn',{signal});
    const msg={jsonrpc:'2.0',id:1,method:'ping'};
    server.stdin!.write(JSON.stringify(msg)+'\n');
    const [line]=await reply;
    const value=JSON.parse(line);
    assert.deepEqual(value.msg,msg);
    assert.deepEqual(value.args,args);
    assert.equal(value.private,false);
    assert.equal(value.test,'fixture');
    assert.equal(path.relative(dir,value.cwd),'');
  }finally{
    output.close();
    stopProgram(server);
    await closed;
  }
  console.log('Local MCP supervisor pipe and environment checks passed');
}finally{rmSync(dir,{recursive:true,force:true});}
