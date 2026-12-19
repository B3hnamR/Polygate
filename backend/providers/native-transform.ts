export type ProviderBridge=(input:Buffer,out:Buffer)=>number;

export function transform(request:object,bridge:ProviderBridge,invalid:()=>Error){
  const input=Buffer.from(JSON.stringify(request));
  let out=Buffer.alloc(Math.min(1024*1024,input.length*2+4096));
  let length=bridge(input,out);
  if(Number.isSafeInteger(length)&&-length>out.length&&-length<=64*1024*1024){
    out=Buffer.alloc(-length);
    length=bridge(input,out);
  }
  if(!Number.isSafeInteger(length)||length<1||length>out.length)throw invalid();
  try{return JSON.parse(out.toString('utf8',0,length));}catch{throw invalid();}
}
