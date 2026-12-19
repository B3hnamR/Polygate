import {strict as assert} from 'node:assert';
import {DesktopGate,type GateBridge} from '../backend/dashboard/throttle';

// Run only in the isolated native library preflight process.
export function verifyGates(bridge:GateBridge){
  let now=1900000000000;
  const login=new DesktopGate('login',bridge,()=>now);
  const key=new DesktopGate('key',bridge,()=>now);
  const ip='192.0.2.7';
  login.reset();
  key.reset();
  try{
    for(let i=0;i<5;i++){
      assert.equal(login.retryAfter(ip),0);
      login.fail(ip);
    }
    assert.equal(login.retryAfter('::ffff:'+ip),600);
    assert.equal(key.retryAfter(ip),0);
    for(let i=0;i<30;i++)key.fail('2001:db8:0:1::1');
    assert.equal(key.retryAfter('2001:db8:0:1::2'),300);
    assert.equal(key.retryAfter('2001:db8:0:2::1'),0);
    login.clear(ip);
    assert.equal(login.retryAfter(ip),0);
    now+=299999;
    assert.equal(key.retryAfter('2001:db8:0:1::1'),1);
    now++;
    assert.equal(key.retryAfter('2001:db8:0:1::1'),0);
  }finally{login.reset();key.reset();}
}
