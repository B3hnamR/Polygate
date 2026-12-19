import path from 'node:path';

type Prune=(input:Buffer)=>number;
const step=Buffer.from('{"action":"step"}');
const cancel=Buffer.from('{"action":"cancel"}');

export async function pruneNative(prune:Prune,root:string,refs:Set<string>,now:number,keep:boolean,interrupted:()=>boolean){
  if(!path.isAbsolute(root)||!Number.isSafeInteger(now)||now<0||interrupted())return 0;
  let input=Buffer.from(JSON.stringify({action:'begin',root,refs:[...refs],now,keep}));
  let removed=0;
  for(;;){
    const reply=prune(input);
    // A reply contains a count of up to 200 removals and a continuation bit.
    if(!Number.isInteger(reply)||reply<0||reply>456||(reply&255)>200){
      prune(cancel);
      throw Error('Could not verify the Agent backup cleanup state.');
    }
    removed+=reply&255;
    if(reply<256)return removed;
    input=step;
    await Bun.sleep(0);
    if(interrupted()){prune(cancel);return removed;}
  }
}
