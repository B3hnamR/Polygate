import {test,expect} from 'bun:test';
import {quotaReport,balanceReport} from '../backend/providers/qwenwork/quota';
import {verifyQwenQuota} from '../scripts/qwenwork-quota-contract';

test('quota uses explicit remaining first and distinguishes unavailable from exhausted',()=>{
  expect(quotaReport({quota:{remaining:'bad',available:9,exceeded:true}},5)).toBeNull();
  expect(quotaReport({quota:{exceeded:true}},5)).toMatchObject({credits:0,exceeded:true,delta:-5});
  expect(quotaReport({quota:{remaining:0,available:9}},0)).toMatchObject({credits:0,delta:null});
  expect(quotaReport({quota:{available:7,exceeded:true}},null)).toMatchObject({credits:7,exceeded:true,delta:null});
  expect(balanceReport({balance:'2',used:0,secret:1})).toEqual({used:0});
});

test('native reports exclude identity fields and reject malformed history and unexpected fields',()=>{
  const data={user:'private',token:'private',plan:{name:'A',secret:'private'},quota:{remaining:2,token:'private'}};
  const reply={credits:2,total:null,delta:1,exceeded:false,plan:'A',subscription:{name:'A'}};
  const bridge=(input:Buffer,out:Buffer)=>{
    expect(input.toString()).not.toContain('private');
    return out.write(JSON.stringify(reply));
  };
  expect(quotaReport(data,1,bridge)).toEqual(reply);
  expect(()=>quotaReport(data,5,bridge)).toThrow('Invalid native');
  expect(()=>balanceReport(data,(_,out)=>out.write('{"balance":{"secret":5}}'))).toThrow('Invalid native');
});

test('quota preflight exercises all sanitized desktop comparison inputs',()=>{
  expect(verifyQwenQuota((input,out)=>{
    const req=JSON.parse(input.toString());
    const reply=req.op==='quota'?quotaReport(req,req.previous)??{error:'missing'}:
      {balance:balanceReport(req.fields)??{}};
    return out.write(JSON.stringify(reply));
  })).toBe(68);
});
