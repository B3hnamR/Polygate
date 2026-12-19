import {GatewayError} from '../../queue';

function blocks(content:any){
  if(typeof content==='string')return content?[{type:'text',text:content}]:[];
  if(!Array.isArray(content))return [];
  return content.map((b:any)=>{
    if(typeof b==='string')return {type:'text',text:b};
    if(b?.type==='text'||b?.type==='input_text')return {type:'text',text:String(b.text??'')};
    if(b?.type==='image_url'){
      const url=b.image_url?.url||b.image_url;
      const data=typeof url==='string'?/^data:(image\/[\w.+-]+);base64,(.+)$/.exec(url):null;
      if(data)return {type:'image',source:{type:'base64',media_type:data[1],data:data[2]}};
      if(typeof url==='string'&&/^https?:\/\//.test(url))return {type:'image',source:{type:'url',url}};
    }
    throw new GatewayError('Unsupported QwenWork content block.',400);
  });
}
export function qwenMessages(model:string,chat:any){
  const messages:any[]=[],system:any[]=[];
  for(const m of chat.messages){
    let content:any[]=blocks(m.content);
    if(['system','developer'].includes(m.role)){system.push(...content);continue;}
    const role=m.role==='assistant'?'assistant':'user';
    if(m.role==='tool')content=[{type:'tool_result',tool_use_id:m.tool_call_id,content:content.length?content:[{type:'text',text:''}]}];
    for(const call of m.tool_calls||[]){
      let input;
      try{
        const raw=call.function?.arguments;
        input=typeof raw==='string'?JSON.parse(raw||'{}'):raw??{};
        if(!input||typeof input!=='object'||Array.isArray(input))input={value:input};
      }catch{throw new GatewayError('Invalid tool arguments.',400);}
      content.push({type:'tool_use',id:call.id,name:call.function?.name,input});
    }
    if(!content.length)content=[{type:'text',text:''}];
    if(messages.at(-1)?.role===role)messages.at(-1).content.push(...content);
    else messages.push({role,content});
  }
  const out:any={model,messages,stream:true,max_tokens:chat.max_tokens??chat.max_completion_tokens??16384};
  if(system.length)out.system=system;
  if(chat.stop)out.stop_sequences=[chat.stop].flat();
  if(chat.response_format&&chat.response_format.type!=='text')throw new GatewayError('This Messages model does not support response_format.',400);
  for(const key of ['temperature','top_p','thinking'])if(chat[key]!=null)out[key]=chat[key];
  if(model==='qwen4-max'&&['low','medium','high'].includes(chat.reasoning_effort))out.output_config={effort:chat.reasoning_effort};
  if(chat.tools?.length){
    out.tools=chat.tools.map(({function:f}:any)=>({name:f.name,description:f.description,input_schema:f.parameters||{type:'object',properties:{}}}));
    const choice=chat.tool_choice;
    if(choice)out.tool_choice=choice.function?{type:'tool',name:choice.function.name}:{type:choice==='required'?'any':choice};
  }
  return out;
}
