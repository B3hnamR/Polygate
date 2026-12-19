import type {Model,Provider} from '../types';

export type Facts={name?:string;images?:boolean;context?:number;maxOutput?:number;reasoning?:boolean};
function limit(value:unknown){
  const n=typeof value==='string' && /^\d+$/.test(value)?Number(value):value;
  return typeof n==='number' && Number.isSafeInteger(n) && n>0?n:0;
}
const flags=(id:string)=>({
  code:/coder|code|deepseek|qwen|glm/i.test(id),
  thinker:/reason|thinking/i.test(id),
  light:/flash|mini|light/i.test(id),
  large:Number(id.match(/(\d+)b(?:\b|-)/i)?.[1])>=70,
});

function score(s:ReturnType<typeof flags>){
  return 50+(s.code?15:0)+(s.thinker?8:0)-(s.light?4:0)+(s.large?10:0);
}
export const codingScore=(id:string)=>score(flags(id));

function compatibleFields(x:any){
  const parameters:unknown[]=Array.isArray(x.supported_parameters)?x.supported_parameters:[];
  return {
    contextWindow:limit(x.context_window),providerContext:limit(x.top_provider?.context_length),
    maxOutput:limit(x.max_output_tokens),maxCompletion:limit(x.max_completion_tokens),
    providerCompletion:limit(x.top_provider?.max_completion_tokens),
    parameterTools:typeof x.tool_call!=='boolean' && parameters.length?parameters.includes('tools'):undefined,
    parameterReasoning:typeof x.reasoning!=='boolean' &&
      (parameters.includes('reasoning')||parameters.includes('reasoning_effort')),
  };
}

// Keep provider payloads, names and identifiers local to the worker.
export function signals(id:string,x:any,facts?:Facts,prior?:Model,kind?:Provider['kind']){
  const inputs=x.modalities?.input ?? x.architecture?.input_modalities ?? x.input_modalities;
  return {
    ...flags(id),
    compatible:kind==='openai'?compatibleFields(x):undefined,
    context:limit(x.context_length), knownContext:limit(facts?.context), priorContext:limit(prior?.context),
    output:limit(x.maxOutput), knownOutput:limit(facts?.maxOutput), priorOutput:limit(prior?.output),
    learned:limit(prior?.learnedOutput), reasoning:!!x.reasoning, knownReasoning:!!facts?.reasoning,
    priorReasoning:!!prior?.reasoning, tools:x.tool_call!==false,
    images:Array.isArray(inputs)?inputs.some(v=>/^image(\/|$)/i.test(String(v))):typeof facts?.images==='boolean'?facts.images:undefined,
  };
}
export type Signals=ReturnType<typeof signals>;
export function referenceCapabilities(kind:Provider['kind'],s:Signals){
  const c=kind==='openai'?s.compatible:undefined;
  const output=s.knownOutput||s.output||c?.maxOutput||c?.maxCompletion||c?.providerCompletion||s.priorOutput;
  return {
    context:s.context||c?.contextWindow||c?.providerContext||s.knownContext||s.priorContext,
    output:s.learned?Math.min(s.learned,output||s.learned):output,
    reasoning:s.knownReasoning||s.reasoning||c?.parameterReasoning||(!['workbuddy','qwenwork'].includes(kind)&&s.priorReasoning),
    tools:c?.parameterTools??s.tools,...(s.images!==undefined?{images:s.images}:{}),
    score:score(s),priority:kind==='kilo'?150:100,
  };
}
export type Capabilities=ReturnType<typeof referenceCapabilities>;
