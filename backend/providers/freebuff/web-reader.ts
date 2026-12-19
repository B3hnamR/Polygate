import {WebStreamEncoder,findDoubleNewline} from './web-stream';

/** Buffer complete SSE blocks so UTF-8 and CRLF may be split anywhere. */
export function webReader(source:ReadableStream<Uint8Array>,encoder:WebStreamEncoder){
  const reader=source.getReader();
  let pending=Buffer.alloc(0);
  let stopped=false;
  let received=false;

  async function stop(reason?:unknown){
    if(stopped)return;
    stopped=true;
    pending=Buffer.alloc(0);
    try{await reader.cancel(reason);}catch{/* keep original stream failure */}
    finally{reader.releaseLock();}
  }

  return new ReadableStream<Uint8Array>({
    async pull(controller){
      try{
        while(!stopped){
          const {value,done}=await reader.read();
          if(stopped)return;
          if(value?.length)pending=Buffer.concat([pending,value]);
          let output='';
          let terminal=false;
          while(pending.length){
            const boundary=findDoubleNewline(pending);
            if(boundary<0&&!done)break;
            const size=boundary<0?pending.length:boundary;
            const block=pending.toString('utf8',0,size);
            pending=pending.subarray(size);
            const result=encoder.encodeBlock(block);
            output+=result.output;
            if(result.done){terminal=true;break;}
          }
          if(output)received=true;
          if(done&&!received)throw Error('Freebuff returned no chat events.');
          // Preserve Freebuff's clean EOF fallback. A read or conversion error
          // goes directly to the catch path and never gets a completion marker.
          if(done&&!terminal&&!encoder.upstreamError)output+=encoder.finishChunk()+'data: [DONE]\n\n';
          if(output)controller.enqueue(Buffer.from(output));
          if(done||terminal){
            controller.close();
            await stop();
            return;
          }
          if(output)return;
        }
      }catch(error){
        controller.error(error);
        await stop(error);
      }
    },
    cancel:stop,
  },{highWaterMark:0});
}
