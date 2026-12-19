// Run only with an authorized, matching desktop host. No real project is used.
import {strict as assert} from 'node:assert';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {inspectGit} from '../backend/agent-git';
import {inspectNativeGit} from '../backend/agent-native-git';

const host=process.argv[2];
if(!host||!path.isAbsolute(host))throw Error('Supply the absolute path of the matching desktop host.');
const dir=mkdtempSync(path.join(tmpdir(),'pg-inspection-'));
const env=Object.fromEntries(Object.entries(process.env)
  .filter(([k])=>!/^GIT_|^POLYGATE_|^OPENCODE_|(?:TOKEN|PASSWORD|SECRET|API_KEY)/i.test(k)));
const git=(...args:string[])=>execFileSync('git',['-c','core.hooksPath='+(process.platform==='win32'?'NUL':'/dev/null'),...args],{
  cwd:dir,env:{...env,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:process.platform==='win32'?'NUL':'/dev/null'},windowsHide:true,
});
async function compare(folder:string,file?:string){
  const legacy=await inspectGit(folder,file);
  const native=await inspectNativeGit(host,folder,file);
  assert.deepEqual({...native as object,at:0},{...legacy,at:0});
}

try{
  await compare(dir);
  git('init','-q');
  git('config','core.autocrlf','false');
  const nested=path.join(dir,'nested');
  mkdirSync(nested);
  const file=path.join(nested,'a b.txt');
  writeFileSync(file,'original\n');
  await compare(dir);
  git('add','.');
  git('-c','user.name=Fixture','-c','user.email=fixture@example.invalid','commit','-qm','Initial fixture');
  writeFileSync(file,'staged\n');
  git('add','.');
  writeFileSync(file,'working\n');
  writeFileSync(path.join(dir,'文.txt'),'new\n');
  const index=readFileSync(path.join(dir,'.git/index'));
  await compare(dir);
  await compare(nested);
  await compare(nested,'a b.txt');
  await compare(dir,'nested/a b.txt');
  assert.deepEqual(readFileSync(path.join(dir,'.git/index')),index);
  assert.equal(readFileSync(file,'utf8'),'working\n');
  console.log('Verified six isolated Git inspections and unchanged index and working bytes.');
}finally{rmSync(dir,{recursive:true,force:true});}
