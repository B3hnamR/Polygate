import {transform,type ProviderBridge} from '../providers/native-transform';

type Due=[deadline:number,id:number];
const invalid=()=>Error('Invalid native MCP pending request state.');
const integer=(n:unknown):n is number=>typeof n==='number'&&Number.isSafeInteger(n)&&n>=0;

export function pendingQueue(bridge?:ProviderBridge){
  let sequence=0,connection=0,closed=false;
  const deadlines=new Map<number,number>();
  function call(kind:string,args:object={}){
    return transform({op:'pending',command:{kind,...(connection?{connection}:{}),...args}},bridge!,invalid);
  }
  return {
    begin(deadline:number):number{
      if(closed||!integer(deadline))throw invalid();
      if(bridge){
        if(!connection){
          const handle=call('open');
          if(!integer(handle)||handle===0)throw invalid();
          connection=handle;
        }
        const id=call('begin',{deadline});
        if(!integer(id)||id===0)throw invalid();
        return id;
      }
      deadlines.set(++sequence,deadline);
      return sequence;
    },
    settle(id:number):boolean{
      if(closed||!integer(id)||!id)return false;
      if(!bridge)return deadlines.delete(id);
      if(!connection)return false;
      const value=call('settle',{id});
      if(typeof value!=='boolean')throw invalid();
      return value;
    },
    next():Due|null{
      if(closed)return null;
      if(bridge){
        if(!connection)return null;
        const pair=call('next');
        if(pair===null)return null;
        if(!Array.isArray(pair)||pair.length!==2||!integer(pair[0])||!integer(pair[1])||!pair[1])throw invalid();
        return [pair[0],pair[1]];
      }
      let first:Due|null=null;
      for(const [id,deadline] of deadlines)if(!first||deadline<first[0])first=[deadline,id];
      return first;
    },
    close(){
      if(closed)return;
      closed=true;
      deadlines.clear();
      if(connection)call('close');
    },
  };
}
