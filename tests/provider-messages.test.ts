import {test,expect} from 'bun:test';
import {referenceFeed} from '../backend/providers/messages-reference';
import {convertMessages} from '../backend/providers/messages-stream';
import {verifyMessageStreams} from '../scripts/messages-contract';

test('stream adapter preserves fragmented tool, usage, reasoning and terminal behavior',async()=>{
  let feed:ReturnType<typeof referenceFeed>;
  const count=await verifyMessageStreams((input,out)=>{
    const {state,event,model,created,includeUsage}=JSON.parse(input.toString());
    if(!state.started)feed=referenceFeed(model,state.id,created,includeUsage,'QwenWork');
    let chunk:any=null;
    try{feed(event,result=>{chunk=result;});}
    catch(e:any){
      const error=event.error||event;
      return out.write(JSON.stringify({error:{message:error.message||'the stream reported an error',
        code:String(error.code||error.type||'api_error'),retryable:e.retryable}}));
    }
    return out.write(JSON.stringify({state:{started:true,id:chunk?.id||state.id},chunk}));
  });
  expect(count).toBe(54);
});

test('bad native replies release and cancel the upstream only once',async()=>{
  let released=0,cancelled=0;
  const stream=new ReadableStream<Uint8Array>({
    start(c){c.enqueue(Buffer.from('data: {"type":"message_stop"}\n\n'));},
    cancel(){cancelled++;},
  });
  const result=convertMessages(stream,'demo',()=>released++,true,'QwenWork',()=>0);
  await expect(new Response(result).text()).rejects.toThrow('invalid native stream frame');
  expect(released).toBe(1);
  expect(cancelled).toBe(1);
});
