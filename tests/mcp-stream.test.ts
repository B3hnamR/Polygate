import {expect,test} from 'bun:test';
import {openStream,type StreamBridge} from '../backend/mcp/stream';
import {decodeEvent,readEvents} from '../backend/mcp/events';
import {verifyMcpStreams} from '../scripts/mcp-stream-contract';

function fixture(){
  let next=0;
  const live=new Map<number,{sse:boolean;input:Buffer;reply:string}>();
  const bridge:StreamBridge=(op,id,bytes)=>{
    if(op<3){
      live.set(++next,{sse:op===1,input:Buffer.alloc(0),reply:''});
      return next;
    }
    const s=live.get(id)!;
    if(op===5){live.delete(id);return 0;}
    if(op===4)return bytes.write(s.reply);
    s.input=Buffer.concat([s.input,bytes]);
    const text=s.input.toString('latin1');
    const parts=text.split(s.sse?/\r?\n\r?\n/:/\n/);
    if(parts.length===1)return 0;
    const tail=parts.pop()!;
    s.input=s.input.subarray(s.input.length-tail.length);
    const complete=parts.map(part=>Buffer.from(part,'latin1').toString('utf8'));
    const frames=s.sse?complete.map(x=>decodeEvent(x.replace(/^\ufeff/,''))):complete.map(x=>x.trim()).filter(Boolean);
    s.reply=JSON.stringify(frames);
    return Buffer.byteLength(s.reply);
  };
  return {bridge,live};
}

test('stream boundary comparisons isolate simultaneous decoders',()=>{
  const {bridge,live}=fixture();
  expect(verifyMcpStreams(bridge)).toBeGreaterThan(80);
  expect(live.size).toBe(0);
});

test('native SSE reader releases its handle on early stop',async()=>{
  const {bridge,live}=fixture();
  const source=new ReadableStream<Uint8Array>({start(c){c.enqueue(Buffer.from('data: hello\n\ndata: bye\n\n'));}});
  const seen:string[]=[];
  await readEvents(source,ev=>{seen.push(ev.data);return true;},undefined,bridge);
  expect(seen).toEqual(['hello']);
  expect(live.size).toBe(0);
  expect(source.locked).toBe(false);
});

test('bad native frames release once and reject later feeds',()=>{
  const ops:number[]=[];
  const d=openStream('stdio',(op,_,out)=>{
    ops.push(op);
    if(op===4)return out.write('[0]');
    return 3;
  });
  expect(()=>d.feed(Buffer.from('x'))).toThrow('Invalid native');
  d.close();
  expect(()=>d.feed(Buffer.from('x'))).toThrow('Invalid native');
  expect(ops).toEqual([2,3,4,5]);
});
