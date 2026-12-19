import {test,expect} from 'bun:test';
import {verifySessions} from '../scripts/session-contract';
import {checkSession,issueSession,type SessionBridge} from '../backend/dashboard/session';

test('dashboard session format, expiry and epoch match the existing cookie',()=>{
  verifySessions();
  const scripted:SessionBridge=(key,input,out)=>{
    const req=JSON.parse(input.toString());
    return out.write(req.op==='issue'?issueSession(key,req.expires,req.epoch)
      :String(checkSession(key,req.value,req.now,req.epoch)));
  };
  verifySessions(scripted);
});

test('native session failures cannot grant access or issue a replacement cookie',()=>{
  const key=Buffer.alloc(32,7);
  const value=issueSession(key,200,0);
  const invalid:SessionBridge[]=[()=>0,()=>129,()=>{throw Error('offline');},(_,__,out)=>out.write('true!')];
  for(const bridge of invalid){
    expect(checkSession(key,value,100,0,bridge)).toBe(false);
    expect(()=>issueSession(key,200,0,bridge)).toThrow();
  }
});
