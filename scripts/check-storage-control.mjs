import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const root=fileURLToPath(new URL('../',import.meta.url));
const bun=process.platform==='win32'?root+'runtime/bun.exe':'bun';
const script=`
  import assert from 'node:assert/strict';
  import {prepareDatabase,databaseReady,takeSnapshot,nativePenalties} from './backend/storage/native-init';
  import {nativeClear,drainHistory} from './backend/storage/native-activity';
  import {listen} from './backend/native-pipe';
  const startup=prepareDatabase();
  if(process.env.EXPECT_REJECTION==='1'){
    await assert.rejects(startup,/initialization failed/);
    assert.equal(databaseReady(),false);
    assert.throws(takeSnapshot);
    process.exit(0);
  }
  await startup;
  assert.deepEqual(takeSnapshot(),[]);
  assert.throws(takeSnapshot);
  assert.equal(nativePenalties().get('example'),8);
  const completed=[];
  listen('S',async message=>{
    assert.equal(message,'stop');
    await drainHistory();
    assert.deepEqual(completed,[1,2]);
    assert.equal(nativePenalties().size,0);
    process.exit(0);
  });
  for(const n of [1,2])void nativeClear().then(()=>completed.push(n));
`;

async function scenario(response,reject){
  const child=spawn(bun,['-e',script],{
    cwd:root,windowsHide:true,stdio:['pipe','pipe','inherit'],
    env:{...process.env,POLYGATE_V2_QUEUE:'synthetic',EXPECT_REJECTION:reject?'1':'0'},
  });
  const stopped=new Promise((resolve,reject)=>{
    child.once('exit',resolve);
    child.once('error',reject);
  });
  const timer=setTimeout(()=>child.kill(),5000);
  let init=false,writes=0;
  try{
    for await(const line of createInterface({input:child.stdout})){
      if(!line)continue;
      if(line==='PGI synthetic {}'){
        assert.equal(init,false);
        init=true;
        child.stdin.write(response);
        continue;
      }
      assert.equal(reject,false);
      assert.ok(line.startsWith('PGW synthetic '));
      const frame=JSON.parse(line.slice('PGW synthetic '.length));
      assert.deepEqual(frame,{op:'clear',id:++writes});
      if(writes===2)child.stdin.write('P {}\n');
      if(writes===1)child.stdin.write('S stop\n');
      await new Promise(resolve=>setTimeout(resolve,20));
      child.stdin.write('W'+writes+' ok\n');
    }
    assert.equal(await stopped,0);
    assert.ok(init);
    assert.equal(writes,reject?0:2);
  }finally{
    clearTimeout(timer);
    if(child.exitCode===null)child.kill();
  }
}

await scenario('I ok 1\n',true);
await scenario('I row "bad"\nI ok 0\n',true);
await scenario('I ok 0\n',true);
await scenario('P {"example":9}\nI ok 0\n',true);
await scenario('P {"example":8}\nI ok 0\nP {"bad":2}\n',false);
console.log('Verified missing and invalid model and penalty snapshots are rejected and shutdown drains two queued acknowledgements.');
