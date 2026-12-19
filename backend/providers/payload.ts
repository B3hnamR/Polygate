import {GatewayError} from '../queue';
import {transform,type ProviderBridge} from './native-transform';
import {qwenMessages} from './qwenwork/messages';

type Request={model:string,chat:any,maxOutput?:number}&(
  {kind:'workbuddy'}|
  {kind:'qwenwork',messages:boolean,reasoning:boolean,toggle:boolean,effort:string}
);

const errors:Record<string,string>={
  block:'Unsupported QwenWork content block.',
  arguments:'Invalid tool arguments.',
  format:'This Messages model does not support response_format.',
  messages:'Invalid messages.',
  tool:'Invalid tool definition.',
};
const invalid=()=>new GatewayError('Invalid native provider payload.',502);

export function providerRequest(req:Request,bridge?:ProviderBridge){
  const {chat,model,maxOutput}=req;
  const upstream=req.kind==='workbuddy'?model.slice(model.indexOf(':')+1):model;
  if(bridge){
    const data=transform(req,bridge,invalid);
    if(typeof data?.error==='string'&&Object.hasOwn(errors,data.error))
      throw new GatewayError(errors[data.error],400);
    const payload=data?.payload;
    if(payload?.model!==upstream||payload.stream!==true||!Array.isArray(payload.messages)||
       (maxOutput&&maxOutput>0&&typeof payload.max_tokens==='number'&&payload.max_tokens>maxOutput))throw invalid();
    return payload;
  }
  let payload:any;
  if(req.kind==='workbuddy'){
    payload={...chat,model:upstream,stream:true};
    if(payload.max_completion_tokens!=null)payload.max_tokens=payload.max_completion_tokens;
  }else{
    const input={...chat};
    if(input.reasoning_effort==null&&input.thinking==null&&req.reasoning&&req.effort!=='auto')input.reasoning_effort=req.effort;
    if(req.toggle&&input.thinking==null&&input.reasoning_effort)input.thinking=input.reasoning_effort==='none'?{type:'disabled'}:{type:'enabled',clear_thinking:false};
    payload=req.messages?qwenMessages(model,input):{...input,model,stream:true,stream_options:{...chat.stream_options,include_usage:true}};
  }
  if(payload.max_completion_tokens!=null){payload.max_tokens??=payload.max_completion_tokens;delete payload.max_completion_tokens;}
  if(maxOutput&&maxOutput>0&&typeof payload.max_tokens==='number'&&payload.max_tokens>maxOutput)payload.max_tokens=maxOutput;
  return payload;
}
