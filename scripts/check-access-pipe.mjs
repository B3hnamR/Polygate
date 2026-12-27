// Exercise worker encoding and reply routing without starting the app or compiling Rust.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const bun = process.platform === 'win32' ? root + 'runtime/bun.exe' : 'bun';
const script = `
  import { verifyAccess } from './scripts/reference/access-smoke';
  import { verifyTokenLedger } from './scripts/reference/token-smoke';
  import { verifyRouting } from './scripts/reference/routing-smoke';
  import { prepareDatabase, databaseReady, takeSnapshot } from './backend/storage/native-init';
  await Promise.all([prepareDatabase(), prepareDatabase()]);
  if (!databaseReady()) throw Error('Database initialization not acknowledged');
  const restored=takeSnapshot();
  if(restored.length!==1 || restored[0].name!=='A model 🌐 with spaces')throw Error('Invalid snapshot');
  await (await import('./scripts/reference/dispatch-smoke')).verifyDispatch();
  await verifyRouting();
  await verifyAccess();
  await verifyTokenLedger();
  process.exit(0);
`;
const worker = spawn(bun, ['-e', script], {
  cwd: root, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'],
  env: {...process.env, POLYGATE_V2_QUEUE: 'synthetic'},
});
const stopped = new Promise((resolve, reject) => {
  worker.once('exit', resolve);
  worker.once('error', reject);
});
const timeout = setTimeout(() => worker.kill(), 10000);
const access = ['invalid', 'invalid', '1:disabled', '1:expired', '1:budget', '1:ok', '1:ok', '1:rpm:60', '1:ok'];
const tokens = ['forbidden', 'ok', 'budget', null, 'budget', 'allowance:60', 'ok', 'rate:60', null, 'ok', 'ok', null, 'ok'];
let initialized = false;
let catalog = false;
let lookups = 0;
const health = [
  {state:'cooldown',failCount:1,cooldownUntil:1000099.5},
  {state:'cooldown',failCount:2,cooldownUntil:3600100},
  {state:'available',failCount:0,cooldownUntil:0}
];
const dispatch = ['retry','finish','reject','finish','next','finish','retry','finish'];
const routing = [
  {picks:[3],retry:{statuses:[],server_errors:false},reports:[{selected:[3],skipped:[0],extra:0,relaxed:false}]},
  {picks:[2,3],retry:{statuses:[404,410,429,401,403],server_errors:true},reports:[{selected:[3,2],skipped:[1],extra:0,relaxed:false},{selected:[3],skipped:[0],extra:0,relaxed:false}]}
];
const charges = [20, 80, 0];
try {
  for await (const line of createInterface({input: worker.stdout})) {
    if (!line) continue;
    const match = /^PG([ATIRLXDH]) synthetic (.+)$/.exec(line);
    assert.ok(match, 'unexpected pipe message');
    const [, channel, payload] = match;
    const frame = JSON.parse(payload);
    if (channel === 'I') {
      assert.equal(initialized, false);
      assert.deepEqual(frame, {});
      initialized = true;
      const row=JSON.stringify({id:'demo/a',name:'A model 🌐 with spaces'});
      const bytes=Buffer.from('I row '+JSON.stringify(row)+'\nP {}\nI ok 1\n');
      const cut=bytes.indexOf('🌐')+1;
      worker.stdin.write(bytes.subarray(0,cut));
      await new Promise(resolve=>setTimeout(resolve,15));
      worker.stdin.write(bytes.subarray(cut));
      continue;
    }
    assert.ok(initialized);
    if (channel === 'H') {
      assert.deepEqual(Object.keys(frame).sort(),['current','event','id']);
      assert.deepEqual(Object.keys(frame.current).sort(),['cooldownUntil','failCount','state']);
      assert.deepEqual(Object.keys(frame.event).sort(),['cooldowns','firstPause','now','quota','retryAfter','status']);
      assert.equal(frame.event.status,[200,403,429][health.length-1]);
      assert.equal(frame.current.failCount,3-health.length);
      assert.equal(frame.event.retryAfter,999999.5);
      assert.ok(!payload.includes('private-'));
      worker.stdin.write('H'+frame.id+' '+JSON.stringify(health.shift())+'\n');
      continue;
    }
    if (channel === 'D') {
      assert.deepEqual(Object.keys(frame).sort(),['chain','id','kind','later','pool','refused','remaining','status']);
      const action=dispatch.shift();
      assert.ok(action);
      worker.stdin.write('D'+frame.id+' '+action+'\n');
      continue;
    }
    if (channel === 'X') {
      assert.deepEqual(frame.rows.map(r => r.canonical), lookups ? [false] : [false,true]);
      assert.ok(frame.rows.every(row => Object.values(row).every(v =>
        typeof v === 'boolean' || Number.isFinite(v))));
      worker.stdin.write('X'+frame.id+' '+(lookups++ ? 'null' : '1')+'\n');
      continue;
    }
    if (channel === 'L') {
      assert.equal(catalog,false);
      assert.equal(frame.kind,'openai');
      assert.deepEqual(frame.rows.map(r => r.seen), [true,false,false]);
      assert.ok(frame.rows.every(row => !('id' in row)));
      catalog = true;
      assert.equal(frame.features.length,1);
      assert.ok(!payload.includes('private-'));
      assert.equal(frame.features[0].large,true);
      const plan={actions:['retry','keep','missing'],capabilities:[
        {output:8192,context:0,reasoning:false,tools:false,images:true,priority:100,score:75}
      ]};
      worker.stdin.write('L'+frame.id+' '+JSON.stringify(plan)+'\n');
      continue;
    }
    if (channel === 'R') {
      assert.equal(frame.rows.length, 4);
      assert.equal(frame.needs.tools, true);
      assert.deepEqual(frame.steps, frame.chain ? [2,'auto:fast','auto:smart'] : ['auto']);
      worker.stdin.write('R'+frame.id+' '+JSON.stringify(routing.shift())+'\n');
      continue;
    }
    const reply = (channel === 'A' ? access : tokens).shift();
    assert.notEqual(reply, undefined);
    if (channel === 'A') {
      for (const key of frame.keys) {
        assert.deepEqual(Object.keys(key).sort(), ['budget','enabled','expires','id','rpm','tag','tpm','used']);
        assert.match(key.tag, /^[a-f0-9]{64}$/);
      }
      assert.equal(frame.presented === frame.keys[1].tag, reply !== 'invalid');
      assert.equal(frame.count, ![8, 3, 0].includes(access.length));
    } else if (frame.op === 'reserve') {
      assert.deepEqual(frame.bound,{kind:'openai',ceiling:frame.amount,input:0,n:1,best:1,fixed:false});
      assert.equal(frame.permission.model, 'one/a');
      assert.deepEqual(frame.permission.grants, [reply === 'forbidden' ? 'two/a' : 'one/a']);
    }
    if (reply === null) {
      assert.equal(frame.op, 'settle');
      const expected=charges.shift();
      if(expected===20){
        assert.equal(frame.tokens,undefined);
        assert.deepEqual(frame.evidence,{estimated:30,characters:14,
          reported:{input:12,output:8},terminal:{input:12,output:8}});
        assert.ok(!payload.includes('private-'));
      }else assert.equal(frame.tokens, expected);
    } else {
      worker.stdin.write(channel + frame.id + ' ' + reply + '\n');
    }
  }
  assert.equal(await stopped, 0);
  assert.ok(catalog);
  assert.equal(lookups, 2);
  assert.equal(access.length + tokens.length + charges.length + routing.length + dispatch.length + health.length, 0);
  console.log('Verified startup, catalog, 3 health, 8 dispatch, 2 lookup, 2 routing, 9 authorization and 13 token frames with scripted replies.');
} finally {
  clearTimeout(timeout);
  if (worker.exitCode === null) worker.kill();
}
