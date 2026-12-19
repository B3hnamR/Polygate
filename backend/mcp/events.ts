import {openStream,type StreamBridge} from './stream';
import {transform,type ProviderBridge} from '../providers/native-transform';

type Event={event:string;data:string};
export function decodeEvent(block:string,bridge?:ProviderBridge):Event{
  if(bridge){
    const invalid=()=>Error('Invalid native MCP event.');
    const result=transform({op:'event',block},bridge,invalid);
    if(typeof result?.event!=='string'||typeof result?.data!=='string')throw invalid();
    return result;
  }
  let event='message';
  const data:string[]=[];
  for(const line of block.split(/\r?\n/)){
    if(line.startsWith('event:'))event=line.slice(6).trim();
    else if(line.startsWith('data:'))data.push(line.slice(5).replace(/^ /,''));
  }
  return {event,data:data.join('\n')};
}

export async function readEvents(body:ReadableStream<Uint8Array>,onEvent:(event:Event)=>boolean|void,bridge?:ProviderBridge,stream?:StreamBridge){
  const reader=body.getReader();
  let native:ReturnType<typeof openStream<'sse'>>|undefined;
  const decoder=new TextDecoder();
  let buffer='';
  try{
    if(stream)native=openStream('sse',stream);
    for(;;){
      const {value,done}=await reader.read();
      if(done)return;
      if(native){
        for(const frame of native.feed(value)){
          if(onEvent(frame)){await reader.cancel().catch(()=>{});return;}
        }
        continue;
      }
      buffer+=decoder.decode(value,{stream:true});
      const boundary=/\r?\n\r?\n/g;
      let start=0,match;
      while((match=boundary.exec(buffer))){
        const block=buffer.slice(start,match.index);
        start=boundary.lastIndex;
        if(onEvent(decodeEvent(block,bridge))){
          await reader.cancel().catch(()=>{});
          return;
        }
      }
      buffer=buffer.slice(start);
    }
  }catch(error){
    await reader.cancel(error).catch(()=>{});
    throw error;
  }finally{reader.releaseLock();native?.close();}
}
