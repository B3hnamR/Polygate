import {test,expect} from 'bun:test';
import {DesktopGate,FailureGate} from '../backend/dashboard/throttle';
import {verifyGates} from '../scripts/gate-contract';

test('desktop gate contract matches isolated login and key failure windows',()=>{
  const gates={key:new FailureGate(30,300000),login:new FailureGate(5,600000)};
  const original=Date.now;
  try{
    verifyGates(bytes=>{
      const req=JSON.parse(bytes.toString());
      Date.now=()=>req.now;
      const gate=gates[req.scope as keyof typeof gates];
      if(req.op==='wait')return gate.retryAfter(req.ip);
      if(req.op==='fail')gate.fail(req.ip);
      else if(req.op==='clear')gate.clear(req.ip);
      else gate.reset();
      return 0;
    });
  }finally{Date.now=original;}
});

test('native authentication gate errors fail closed',()=>{
  for(const value of [-1,0.5,NaN,Infinity]){
    const gate=new DesktopGate('key',()=>value);
    expect(()=>gate.retryAfter('fixture')).toThrow();
    expect(()=>gate.clear('fixture')).toThrow();
  }
});
