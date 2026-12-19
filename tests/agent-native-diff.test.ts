import {test,expect} from 'bun:test';
import {verifyDiff} from '../scripts/agent-diff-contract';
import {byteDiff} from '../backend/agent-diff';

test('Agent patch bridge retains line endings, fallback counts and preview limit',()=>{
  let calls=0;
  expect(verifyDiff((input,out)=>{
    calls++;
    const req=JSON.parse(input.toString());
    const diff=byteDiff(req.file,Buffer.from(req.before),Buffer.from(req.after));
    const result=Buffer.from(JSON.stringify(diff));
    return result.length>out.length?-result.length:result.copy(out);
  })).toBe(67);
  expect(calls).toBeGreaterThanOrEqual(67);
});

test('binary and oversized snapshots never cross the text adapter',()=>{
  const unexpected=()=>{throw Error('unexpected bridge call');};
  expect(byteDiff('binary',Buffer.from([0]),Buffer.alloc(0),unexpected).patch).toContain('Binary');
  expect(byteDiff('large',Buffer.alloc(2097153,1),Buffer.alloc(0),unexpected).patch).toContain('too large');
  expect(()=>byteDiff('bad',Buffer.alloc(0),Buffer.from('x'),(_,out)=>out.write('{}'))).toThrow('Invalid native');
});
