import {transform,type ProviderBridge} from '../providers/native-transform';

type Source={remote:boolean;event:boolean;command:boolean;enabled:boolean;disabled:boolean};
type Edit=
  | {kind:'slug';raw:string;taken:string[]}
  | {kind:'import';rows:Source[]}
  | {kind:'keys';selected:string[];known:string[]}
  | {kind:'fields';header:boolean;rows:[string,boolean,boolean][]}
  | {kind:'server';name:string;transport:string;previous?:string;taken:string[]};

const namePattern=/^[a-z][a-z0-9-]{0,23}$/;
const headerPattern=/^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/;
const variablePattern=/^[A-Za-z_][A-Za-z0-9_]*$/;

function reference(e:Edit):any{
  switch(e.kind){
    case 'slug':{
      let base=e.raw.toLowerCase().replace(/[^a-z0-9-]+/g,'-').replace(/^[^a-z]+/,'').replace(/-+/g,'-').replace(/-$/,'').slice(0,24)||'server';
      if(base==='polygate')base='polygate-tools';
      let name=base;
      for(let i=2;e.taken.includes(name);i++)name=base.slice(0,23-String(i).length)+'-'+i;
      return name;
    }
    case 'import':return e.rows.map(r=>[r.remote?(r.event?'sse':'http'):r.command?'stdio':'invalid',r.enabled&&!r.disabled]);
    case 'keys':return e.selected.every(id=>e.known.includes(id));
    case 'fields':{
      const pattern=e.header?headerPattern:variablePattern;
      for(const [i,[name,masked,known]] of e.rows.entries()){
        if(!pattern.test(name))return [i,'invalid'];
        if(masked&&!known)return [i,'missing'];
      }
      return null;
    }
    case 'server':
      if(!['http','sse','stdio'].includes(e.transport))return 'transport';
      if(e.previous&&(e.previous==='stdio')!==(e.transport==='stdio'))return 'change';
      if(!namePattern.test(e.name))return 'name';
      if(e.name==='polygate')return 'reserved';
      return e.taken.includes(e.name)?'duplicate':'ok';
  }
}

export function editor(edit:Edit,bridge?:ProviderBridge){
  if(!bridge)return reference(edit);
  const invalid=()=>Error('Invalid native MCP editor result.');
  const result=transform({op:'editor',edit},bridge,invalid);
  switch(edit.kind){
    case 'slug':
      if(typeof result!=='string'||!namePattern.test(result)||result==='polygate'||edit.taken.includes(result))throw invalid();
      break;
    case 'keys':if(typeof result!=='boolean')throw invalid();break;
    case 'import':
      if(!Array.isArray(result)||result.length!==edit.rows.length||result.some(r=>!Array.isArray(r)
        ||!['stdio','sse','http','invalid'].includes(r[0])||typeof r[1]!=='boolean'))throw invalid();
      break;
    case 'fields':
      if(result!==null&&(!Array.isArray(result)||!Number.isSafeInteger(result[0])||!edit.rows[result[0]]
        ||!['invalid','missing'].includes(result[1])))throw invalid();
      break;
    case 'server':
      if(!['transport','change','name','reserved','duplicate','ok'].includes(result))throw invalid();
  }
  return result;
}
