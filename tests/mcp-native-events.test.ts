import {expect,test} from 'bun:test';
import {readEvents,decodeEvent} from '../backend/mcp/events';
import {verifyMcpEvents} from '../scripts/mcp-event-contract';

test('MCP event decoder preserves whitespace, multiline JSON and endpoint events',()=>{
  expect(verifyMcpEvents((input,out)=>out.write(JSON.stringify(decodeEvent(JSON.parse(input.toString()).block))))).toBe(14);
});

test('split Unicode and CRLF stop on the answer and cancel the remaining stream',async()=>{
  let cancelled=false;
  const source=new ReadableStream<Uint8Array>({
    start(controller){
      for(const byte of Buffer.from('data: 🌊\r\n\r\ndata: answer\n\ndata: late\n\n'))controller.enqueue(Uint8Array.of(byte));
    },
    cancel(){cancelled=true;},
  });
  const seen:string[]=[];
  await readEvents(source,ev=>{seen.push(ev.data);return ev.data==='answer';});
  expect(seen).toEqual(['🌊','answer']);
  expect(cancelled).toBe(true);
  expect(source.locked).toBe(false);
});

test('an invalid native event cancels an open upstream',async()=>{
  let closed=false;
  const source=new ReadableStream<Uint8Array>({
    start(c){c.enqueue(Buffer.from('data: {}\n\n'));},
    cancel(){closed=true;},
  });
  await expect(readEvents(source,()=>{},()=>0)).rejects.toThrow('Invalid native');
  expect(closed).toBe(true);
  expect(source.locked).toBe(false);
});
