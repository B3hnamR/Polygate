import {strict as assert} from 'node:assert';
import {responsesToChatSse} from '../backend/providers/deepai/reply';
import type {ProviderBridge} from '../backend/providers/native-transform';

const usage={input_tokens:4,output_tokens:2,input_tokens_details:{cached_tokens:1},output_tokens_details:{reasoning_tokens:1}};
const completed={type:'response.completed',response:{usage}};
const text={type:'response.output_text.delta',delta:'hello 🌊'};
const tool=(id:string)=>({type:'function_call',name:'test',id,call_id:'call-'+id,arguments:'{}'});
const add=(id:string)=>({type:'response.output_item.added',item:tool(id)});
const streams=[
  [text,completed,'[DONE]'],[text],[text,'[DONE]'],[text,{type:'response.incomplete'}],
  [{type:'response.reasoning_summary_text.delta',delta:'thinking'},text,completed],
  [add('a'),add('b'),{type:'response.function_call_arguments.delta',item_id:'b',delta:'{}'},completed],
  [{type:'response.failed',response:{error:{message:'unavailable'}}},'[DONE]'],
  [{type:'error',message:'bad input'}],
];
const replies=[
  {output_text:'fallback',usage},
  {output:[{type:'message',content:[{text:'hello'},{text:'world'}]},tool('a')],usage},
  {output:[{type:'reasoning',summary:[{text:'thinking'}]}],usage:{prompt_tokens:2,completion_tokens:3}},
];

async function read(data:unknown,size:number,bridge?:ProviderBridge){
  const events=Array.isArray(data);
  const bytes=Buffer.from(events?data.map(e=>'data: '+(typeof e==='string'?e:JSON.stringify(e))+'\r\n\r\n').join(''):JSON.stringify(data));
  let offset=0;
  const source=new ReadableStream<Uint8Array>({pull(c){
    if(offset>=bytes.length){c.close();return;}
    c.enqueue(bytes.subarray(offset,offset+size));offset+=size;
  }});
  const response=new Response(source,{headers:{'content-type':events?'text/event-stream':'application/json'}});
  const reply=await responsesToChatSse(response,'demo',bridge);
  return (await reply.text()).trim().split('\n\n').filter(Boolean).map(block=>{
    if(block==='data: [DONE]')return 'done';
    const row=JSON.parse(block.slice(6));delete row.id;delete row.created;return row;
  });
}

export async function verifyDeepaiReplies(bridge?:ProviderBridge){
  let count=0;
  for(const sample of [...streams,...replies]){
    const expected=await read(sample,4096);
    for(const size of [1,17,4096]){
      assert.deepEqual(await read(sample,size,bridge),expected);
      count++;
    }
  }
  return count;
}
