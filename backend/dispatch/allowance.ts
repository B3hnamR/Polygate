import type {Provider,Model} from '../types';
import {GatewayError} from '../queue';
import {DEFAULT_MAX_OUTPUT,MODEL_CAPS} from '../providers/zai/pool';
import {effectiveFreebuffTransportKind} from '../providers/freebuff/provider';

// These are accounting estimates, not provider tokenizers or billing guarantees. JSON/4 includes
// tools and image descriptors, but cannot know image tokenization, hidden prompts or reasoning.
// Output bounds follow the actual adapter; never shrink a client's output to fit a key's quota.
function isTextContentPart(part:any):boolean{
  if(part?.type==='text'||part?.type==='input_text')return typeof part.text==='string';
  if(part?.type==='thinking'||part?.type==='redacted_thinking'||part?.type==='tool_use')return true;
  if(part?.type==='tool_result'){
    return part.content==null||typeof part.content==='string'||(Array.isArray(part.content)&&part.content.every(isTextContentPart));
  }
  return false;
}
export function outputAllowance(p:Provider,m:Model,chat:any){
  if(p.kind==='free')throw new GatewayError('Token-limited API keys cannot use OpenCode Free while its bridge retries are not individually accounted. Use a bounded Chat Completions or Z.ai provider, or an unrestricted key.',400,'invalid_request_error');
  if(p.kind==='opencode')throw new GatewayError('Token-limited API keys cannot use OpenCode server sessions: that adapter does not forward an enforceable output limit. Use a bounded Chat Completions provider instead.',400,'invalid_request_error');
  if((p.kind==='openai'||p.kind==='workbuddy'||p.kind==='qwenwork'||p.kind==='kilo'||p.kind==='freebuff')&&chat.max_output_tokens!=null)throw new GatewayError('max_output_tokens is a Responses-only output field. For token-limited Chat Completions requests use max_completion_tokens or max_tokens instead.',400,'invalid_request_error');
  // Remote or encoded media expands independently of its JSON descriptor. Text accounting
  // cannot bound that expansion, so limited keys fail closed rather than reserve a tiny URL.
  if(chat.audio!=null||(chat.modalities!=null&&(!Array.isArray(chat.modalities)||chat.modalities.some((mode:any)=>mode!=='text')))||(chat.messages||[]).some((message:any)=>message.audio!=null||message.attachments!=null||(message.content!=null&&typeof message.content!=='string'&&(!Array.isArray(message.content)||message.content.some((part:any)=>!isTextContentPart(part))))))
    throw new GatewayError('Token-limited API keys currently support text-only input. Image, audio and file inputs need provider-specific token accounting; use a text request or an unrestricted key.',400,'invalid_request_error');
  const fields=['max_output_tokens','max_completion_tokens','max_tokens'];
  for(const field of fields)if(chat[field]!=null&&(!Number.isSafeInteger(chat[field])||chat[field]<=0))throw new GatewayError(`${field} must be a positive integer for a token-limited API key`,400,'invalid_request_error');
  const n=chat.n??1;
  if(!Number.isSafeInteger(n)||n<1)throw new GatewayError('n must be a positive integer for a token-limited API key',400,'invalid_request_error');
  if(chat.best_of!=null&&(!Number.isSafeInteger(chat.best_of)||chat.best_of<n))throw new GatewayError('best_of must be an integer at least n for a token-limited API key',400,'invalid_request_error');
  let output:number;
  let ceiling=Number.isSafeInteger(m.output)&&m.output>0?m.output:0;
  let fixed=false;
  if(p.kind==='zai'){const ceil=MODEL_CAPS[m.upstreamId]?.maxOutput??DEFAULT_MAX_OUTPUT;ceiling=ceil;output=Math.min(chat.max_tokens??chat.max_completion_tokens??ceil,ceil);}
  else if(p.kind==='deepai'){
    const requested=fields.map(field=>chat[field]).filter((value):value is number=>typeof value==='number');
    const ceil=m.output>0?m.output:131072;
    output=requested.length?Math.min(Math.max(...requested),ceil):ceil;
  }
  else if(p.kind==='freebuff'){
    const transport=effectiveFreebuffTransportKind();
    const ceil=m.output>0?m.output:16384;
    if(transport==='bearer'){
      const requested=fields.map(field=>chat[field]).filter((value):value is number=>typeof value==='number');
      output=requested.length?Math.min(Math.max(...requested),ceil):ceil;
    }else{
      // Workspace Agent and legacy web_cookie transports do not accept/enforce client max_tokens.
      fixed=true;
      output=ceil;
    }
  }
  else{
    const requested=fields.map(field=>chat[field]).filter((value):value is number=>typeof value==='number');
    output=requested.length?Math.max(...requested):m.output;
    // The plain OpenAI adapter clamps every supplied output-limit alias to the learned ceiling.
    if((p.kind==='openai'||p.kind==='workbuddy'||p.kind==='qwenwork')&&requested.length&&m.output>0)output=Math.min(output,m.output);
  }
  if(!Number.isSafeInteger(output)||output<=0)throw new GatewayError(`Cannot establish an output token bound for ${m.id} with this token-limited API key. Set max_completion_tokens/max_tokens, or use a provider/model with a known output ceiling (OpenCode servers ignore these request fields).`,400,'invalid_request_error');
  const allowance=output*Math.max(n,chat.best_of??n);
  if(!Number.isSafeInteger(allowance))throw new GatewayError('Requested output token allowance is too large',400,'invalid_request_error');
  const bound:OutputBound={kind:p.kind,ceiling,fixed,n,best:chat.best_of??n,
    max:chat.max_tokens??undefined,completion:chat.max_completion_tokens??undefined,
    output:chat.max_output_tokens??undefined};
  return {allowance,bound};
}

export type OutputBound={
  kind:Provider['kind'];ceiling:number;fixed:boolean;n:number;best:number;
  max?:number;completion?:number;output?:number;
};
export type ReservationBound=OutputBound & {input:number};
