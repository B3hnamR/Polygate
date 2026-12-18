// Script a faulty parent without starting the desktop or loading a profile.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const root=fileURLToPath(new URL('../',import.meta.url));
const bun=process.platform==='win32'?root+'runtime/bun.exe':'bun';
const script=`
  import assert from 'node:assert/strict';
  import {orderedHealth} from './backend/dispatch/native-health';
  const m={state:'available',failCount:0,cooldownUntil:0,checkedAt:1};
  const event={status:429,quota:false,cooldowns:true,firstPause:900000,retryAfter:0,now:100};
  const updates=[];
  const submit=status=>orderedHealth(m,{...event,status},()=>true,next=>{
    updates.push(next);
    Object.assign(m,next);
  });
  await submit(429);
  await submit(429);
  await submit(429);
  await submit(200);
  assert.deepEqual(updates.map(h=>h.cooldownUntil),[900100,3600100,3600100,0]);
  assert.deepEqual(updates.map(h=>h.failCount),[1,2,3,0]);
  process.exit(0);
`;
const worker=spawn(bun,['-e',script],{
  cwd:root,windowsHide:true,stdio:['pipe','pipe','inherit'],
  env:{...process.env,POLYGATE_V2_QUEUE:'synthetic'},
});
const stopped=new Promise((resolve,reject)=>{
  worker.once('exit',resolve);
  worker.once('error',reject);
});
const timeout=setTimeout(()=>worker.kill(),10000);
let count=0;
try {
  for await (const line of createInterface({input:worker.stdout})){
    if(!line)continue;
    assert.ok(line.startsWith('PGH synthetic '));
    const {id,current}=JSON.parse(line.slice('PGH synthetic '.length));
    assert.equal(id,++count);
    assert.equal(current.failCount,id-1);
    if(id===1) worker.stdin.write('H1 broken\n');
    if(id===2) worker.stdin.write('H2 {"state":"cooldown","failCount":-1,"cooldownUntil":1}\n');
    // Wait for the worker timeout on H3. A late reply must not apply to H4.
    if(id===4) worker.stdin.write('H3 {"state":"unchecked","failCount":9,"cooldownUntil":0}\nH4 {"state":"available","failCount":0,"cooldownUntil":0}\n');
  }
  assert.equal(await stopped,0);
  assert.equal(count,4);
  console.log('Verified malformed, invalid, timed-out and late health replies with recovery.');
} finally {
  clearTimeout(timeout);
  if(worker.exitCode===null)worker.kill();
}
