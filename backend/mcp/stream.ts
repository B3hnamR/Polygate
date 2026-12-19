export type StreamBridge=(op:number,id:number,bytes:Buffer)=>number;
type Event={event:string;data:string};
type Frame<K>=K extends 'sse'?Event:string;
const empty=Buffer.alloc(0);
const invalid=()=>Error('Invalid native MCP stream.');

export function openStream<K extends 'sse'|'stdio'>(kind:K,bridge:StreamBridge){
  let id=bridge(kind==='sse'?1:2,0,empty);
  if(!Number.isSafeInteger(id)||id<=0)throw invalid();
  function close(){
    if(!id)return;
    const current=id;
    id=0;
    bridge(5,current,empty);
  }
  function feed(bytes:Uint8Array):Frame<K>[]{
    if(!id)throw invalid();
    try{
      const input=Buffer.from(bytes.buffer,bytes.byteOffset,bytes.byteLength);
      const n=bridge(3,id,input);
      if(n===0)return [];
      if(!Number.isSafeInteger(n)||n<0||n>128*1024*1024)throw invalid();
      const out=Buffer.alloc(n);
      if(bridge(4,id,out)!==n)throw invalid();
      const frames=JSON.parse(out.toString());
      if(!Array.isArray(frames)||frames.some(frame=>kind==='sse'?
        typeof frame?.event!=='string'||typeof frame?.data!=='string':typeof frame!=='string'))throw invalid();
      return frames;
    }catch(error){close();throw error;}
  }
  return {feed,close};
}
