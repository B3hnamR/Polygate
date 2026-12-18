// Exercise a real Bun pipe with synthetic model metadata and scripted replies.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const root=fileURLToPath(new URL('../',import.meta.url));
const bun=process.platform==='win32'?root+'runtime/bun.exe':'bun';
const script=`
  import assert from 'node:assert/strict';
  import {pickerIds,refreshRows} from './backend/providers/openai/discovery';
  const list=['private-a',{id:'private-b',note:'private-note'},null,{id:'private-a',context_length:42}];
  const choice={selected:['private-a'],models:['private-b','private-b']};
  const read=()=>refreshRows(list,choice);
  for(let i=0;i<7;i++)await assert.rejects(read(),/Invalid compatible/);
  const pending=read();
  choice.models[0]='private-changed';
  assert.deepEqual(await pending,[list[0],list[3],{id:'private-b'}]);
  const [a,b]=await Promise.all([pickerIds(list),pickerIds(['private-c'])]);
  assert.deepEqual(a,['private-a','private-b']);
  assert.deepEqual(b,['private-c']);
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
const invalid=['broken','null',...[
  [[0],[0]],[[1,3],[0]],[[0,3],[]],[[0,3],[0,1]],[[0,4],[0]],
].map(([rows,manual])=>JSON.stringify({rows,manual}))];
let count=0;
try{
  for await(const line of createInterface({input:worker.stdout})){
    if(!line)continue;
    assert.ok(line.startsWith('PGC synthetic '));
    assert.ok(!line.includes('private'));
    const frame=JSON.parse(line.slice('PGC synthetic '.length));
    assert.equal(frame.id,++count);
    assert.equal(frame.detect,count>8);
    if(count<=8){
      assert.deepEqual(frame.selected,[0]);
      assert.deepEqual(frame.manual,[1,1]);
      worker.stdin.write('C'+count+' '+(invalid[count-1]??'{"rows":[0,3],"manual":[0]}')+'\n');
    }
    if(count===10){
      worker.stdin.write('C10 {"rows":[0],"manual":[]}\nC9 {"rows":[0,1],"manual":[]}\n');
    }
  }
  assert.equal(await stopped,0);
  assert.equal(count,10);
  console.log('Verified seven invalid plans, recovery, snapshot isolation and reversed picker replies.');
}finally{
  clearTimeout(timeout);
  if(worker.exitCode===null)worker.kill();
}
