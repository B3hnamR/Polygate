// Requires the matching host and library. Uses only synthetic temporary data.
import {strict as assert} from 'node:assert';
import {createHash} from 'node:crypto';
import {mkdtempSync,mkdirSync,readFileSync,rmSync,writeFileSync,existsSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {desktopLibrary} from '../backend/native-library';
import {captureNative,restoreNative} from '../backend/agent-native-backup';

const [host,library]=process.argv.slice(2);
if(!host||!library||!path.isAbsolute(host)||!path.isAbsolute(library))throw Error('Supply absolute host and library paths.');
const {agentRestore}=desktopLibrary(library);
const dir=mkdtempSync(path.join(tmpdir(),'pg-backup-'));
const digest=(bytes:Buffer)=>createHash('sha256').update(bytes).digest('hex');
try {
  const folder=path.join(dir,'workspace Ω'),root=path.join(dir,'store');
  const rel='src/binary.dat',file=path.join(folder,rel);
  const bytes=Buffer.from([255,0,13,10]),empty=Buffer.alloc(0);
  mkdirSync(path.dirname(file),{recursive:true});
  mkdirSync(path.join(folder,'.git'));
  writeFileSync(file,bytes);
  const capture=(size:number)=>captureNative(host,folder,root,'a'.repeat(64),100,size);
  const first=await capture(100);
  assert.deepEqual(first.excluded,['.git']);
  const saved=first.files[rel];
  assert.equal(saved.hash,digest(bytes));
  const blob=path.join(root,'backups',saved.hash);
  assert.deepEqual(readFileSync(blob),bytes);
  writeFileSync(blob,Buffer.alloc(bytes.length));
  assert.deepEqual(await capture(100),first);
  assert.deepEqual(readFileSync(blob),bytes);
  const limited=await capture(1);
  assert.equal(limited.limited,true);
  assert.ok(limited.excluded.includes(rel));
  writeFileSync(file,empty);
  assert.throws(()=>restoreNative(agentRestore,folder,rel,null,saved.hash,empty));
  assert.deepEqual(readFileSync(file),empty);
  restoreNative(agentRestore,folder,rel,saved,digest(empty),bytes);
  assert.deepEqual(readFileSync(file),bytes);
  restoreNative(agentRestore,folder,rel,null,saved.hash,empty);
  assert.equal(existsSync(file),false);
  restoreNative(agentRestore,folder,rel,saved,null,bytes);
  assert.deepEqual(readFileSync(file),bytes);
  console.log('Agent capture, repair, limits, conflict, restore, deletion and recreation passed');
}finally{rmSync(dir,{recursive:true,force:true});}
