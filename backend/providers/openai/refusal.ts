import patterns from '../../../shared/providers/openai/refusal-patterns.json';

const output=new RegExp(patterns.output,'i');
const exclude=new RegExp(patterns.exclude,'i');
const named=new RegExp(patterns.named,'i');
const oversized=new RegExp(patterns.oversized,'i');

export type RefusalClassifier=(message:Buffer)=>number;

export function namedOutputLimit(text:string){
  const digits=named.exec(text)?.[1]?.replaceAll(',','');
  return digits?Number(digits):0;
}

export function referenceRefusal(message:string){
  if(!output.test(message)||exclude.test(message))return -1;
  const match=named.exec(message);
  if(match)return Number(match[1].replaceAll(',',''))||-1;
  return oversized.test(message)?0:-1;
}

function details(text:string){
  let payload:any;
  try{payload=JSON.parse(text);}
  catch{
    // Never use fields from a truncated JSON response as evidence for another generation.
    const first=text.trimStart()[0];
    return {message:first==='{'||first==='['?'':text,usage:undefined};
  }
  const error=payload?.error??payload;
  const message=typeof error==='string'?error:error?.message??error?.detail;
  const param=typeof error?.param==='string'?error.param:'';
  const code=typeof error?.code==='string'?error.code.replaceAll('_',' '):'';
  return {
    message:typeof message==='string'?[param,code,message].join(' '):'',
    usage:payload?.usage??error?.usage,
  };
}

export function inspectRefusal(text:string,classify?:RefusalClassifier){
  const {message,usage}=details(text);
  const ceiling=!message?-1:classify?classify(Buffer.from(message)):referenceRefusal(message);
  return {usage,ceiling:Number.isInteger(ceiling)&&ceiling>=0&&ceiling<=9999999?ceiling:-1};
}

export type ErrorInspector=(input:Buffer,output:Buffer)=>number;

export function compatibleError(text:string,inspect?:ErrorInspector){
  if(!inspect||!text)return inspectRefusal(text);
  const input=Buffer.from(text);
  // Raw usage is a slice of the input. The only other output is the decision.
  const output=Buffer.alloc(input.length+64);
  try{
    const n=inspect(input,output);
    if(Number.isSafeInteger(n)&&n>0&&n<=output.length){
      const {usage,ceiling}=JSON.parse(output.toString('utf8',0,n));
      if(Number.isInteger(ceiling)&&ceiling>=-1&&ceiling<=9999999)return {usage,ceiling};
    }
  }catch{ /* no retry on invalid native evidence */ }
  return {usage:details(text).usage,ceiling:-1};
}
