import {test,expect} from 'bun:test';
import {webReader} from '../backend/providers/freebuff/web-reader';
import {WebStreamEncoder} from '../backend/providers/freebuff/web-stream';

function fragmented(text:string){
  const bytes=Buffer.from(text);
  let index=0;
  return new ReadableStream<Uint8Array>({
    pull(controller){
      if(index===bytes.length)controller.close();
      else controller.enqueue(bytes.subarray(index,++index));
    },
  });
}

test('split UTF-8, mixed newlines and an unterminated final frame finish once',async()=>{
  for(const end of ['data: {"type":"done"}','data: [DONE]\n\n','']){
    const source=fragmented('data: {"type":"delta","text":"🌊"}\r\n\r\ndata: {"type":"agent_delta","text":"a"}\n\n'+end);
    const output=await new Response(webReader(source,new WebStreamEncoder())).text();
    expect(output).toContain('🌊');
    expect(output).toContain('"content":"a"');
    expect(output.split('[DONE]').length).toBe(2);
    expect(source.locked).toBe(false);
  }
});

test('web error drops trailing bytes and cancels upstream',async()=>{
  let cancelled=false;
  const source=new ReadableStream<Uint8Array>({
    start(c){c.enqueue(Buffer.from('data: {"error":"stopped"}\n\ndata: {"type":"done"}\n\n'));},
    cancel(){cancelled=true;},
  });
  const result=await new Response(webReader(source,new WebStreamEncoder())).text();
  expect(result).toContain('stopped');
  expect(result).not.toContain('[DONE]');
  expect(cancelled).toBe(true);
});

test('converter failures cancel the source and reject the consumer',async()=>{
  let cancelled=false;
  const source=new ReadableStream<Uint8Array>({
    start(c){c.enqueue(Buffer.from('data: {}\n\n'));},
    cancel(){cancelled=true;},
  });
  const result=new Response(webReader(source,new WebStreamEncoder(()=>0)));
  await expect(result.text()).rejects.toThrow('Invalid native');
  expect(cancelled).toBe(true);
});

test('cancel during a pending read releases the upstream reader',async()=>{
  const source=new ReadableStream<Uint8Array>();
  const reader=webReader(source,new WebStreamEncoder()).getReader();
  const read=reader.read();
  await Bun.sleep(1);
  await reader.cancel();
  expect((await read).done).toBe(true);
  expect(source.locked).toBe(false);
});

test('empty or metadata-only responses never report a successful completion',async()=>{
  for(const body of ['', 'data: malformed\n\n', 'data: {"type":"title","threadId":"one"}\n\n']){
    const response=new Response(webReader(fragmented(body),new WebStreamEncoder()));
    await expect(response.text()).rejects.toThrow('no chat events');
  }
});
