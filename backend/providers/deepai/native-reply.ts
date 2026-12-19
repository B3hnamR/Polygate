import {transform,type ProviderBridge} from '../native-transform';

type Head={id:string,object:string,model:string,created:number};
type Batch={state:Record<string,unknown>,chunks:any[],done:boolean};
const invalid=()=>new Error('Invalid native DeepAI response frame.');

export function replyConverter(head:Head,bridge:ProviderBridge){
  let state:Record<string,unknown>={};
  let terminal=false;
  return (mode:'json'|'done'|'event',data:unknown):Batch=>{
    if(terminal)return {state,chunks:[],done:false};
    const batch=transform({head,state,mode,data},bridge,invalid);
    if(!batch?.state||typeof batch.state!=='object'||!Array.isArray(batch.chunks)||
       typeof batch.done!=='boolean'||(mode==='json'&&!batch.done))throw invalid();
    for(const chunk of batch.chunks){
      if(chunk?.error){if(batch.done)throw invalid();terminal=true;continue;}
      if(chunk?.model!==head.model||chunk?.id!==head.id||chunk?.object!==head.object||
        chunk?.created!==head.created||!Array.isArray(chunk?.choices))throw invalid();
    }
    state=batch.state;
    if(batch.done)terminal=true;
    return batch;
  };
}
