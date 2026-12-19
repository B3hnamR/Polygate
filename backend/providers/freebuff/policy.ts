import {transform,type ProviderBridge} from '../native-transform';
import type {FreebuffModelMeta,LiveCatalogRowInput} from './models';

const invalid=()=>new Error('Invalid native Freebuff policy result');

export function nativeString(bridge:ProviderBridge,request:object):string{
  const result=transform(request,bridge,invalid);
  if(typeof result!=='string'||!result.trim())throw invalid();
  return result;
}

export function nativeList(bridge:ProviderBridge,now:Date,liveRows:readonly LiveCatalogRowInput[]=[],prices={}):FreebuffModelMeta[]{
  const rows=liveRows.map(({key,displayName,premium,multimodal,access,contextWindow,efforts,
    reasoningEffort,defaultEffort,badges,legacyDigests})=>({
    key,displayName,premium,multimodal,access,contextWindow,efforts,
    reasoningEffort,defaultEffort,badges,legacyDigests,
  }));
  const result=transform({op:'list',now:now.getTime(),rows,prices},bridge,invalid);
  if(!Array.isArray(result)||!result.length)throw invalid();
  const ids=new Set<string>();
  for(const row of result){
    if(!row||typeof row.id!=='string'||!row.id||ids.has(row.id)||typeof row.displayName!=='string'
      ||typeof row.availableNow!=='boolean'||typeof row.available!=='boolean'
      ||typeof row.multimodal!=='boolean'||typeof row.premium!=='boolean'
      ||!Number.isSafeInteger(row.contextWindow)||row.contextWindow<1
      ||!['compiled','live'].includes(row.source)
      ||(row.efforts!==null&&(!Array.isArray(row.efforts)||row.efforts.some((e:unknown)=>typeof e!=='string'))))throw invalid();
    ids.add(row.id);
    if(row.availableAt!==null){
      if(!Number.isSafeInteger(row.availableAt)||!Number.isFinite(new Date(row.availableAt).getTime()))throw invalid();
      row.availableAt=new Date(row.availableAt).toISOString();
    }
  }
  return result;
}
