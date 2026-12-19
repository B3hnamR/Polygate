import {GatewayError} from '../../queue';
import {nativeCatalog,type CatalogBridge} from '../native-catalog';

const text=(v:unknown)=>typeof v==='string'?v.trim().slice(0,200):'';
const count=(v:unknown)=>typeof v==='number'&&Number.isSafeInteger(v)&&v>0?v:0;
export function parseWorkbuddyCatalog(doc:any){
  if(!Array.isArray(doc?.data)||!doc.data.length)throw new GatewayError('WorkBuddy returned no models. Check your account status and model access.',502);
  const seen=new Set<string>();
  const chat=(doc.data as any[]).filter(row=>!row?.image_generation&&!row?.video_generation&&
    (!Array.isArray(row?.modalities?.output)||row.modalities.output.includes('text')));
  if(!chat.length)throw new GatewayError('WorkBuddy did not list any chat models.',502);
  return chat.map(row=>{
    const id=text(row?.id);
    if(!id||id!==row.id||id.length>=200||/[\s\x00-\x1f]/.test(id)||seen.has(id))
      throw new GatewayError('WorkBuddy returned an invalid or duplicate model ID.',502);
    seen.add(id);
    return {id,name:text(row.name)||id,region:id.startsWith('global:')?'Global':id.startsWith('cn:')?'CN':'Default',
      context_length:count(row.context_length),maxOutput:count(row.max_output_tokens),
      reasoning:row.supports_reasoning===true||row.reasoning===true,
      tool_call:row.supports_tool_call===true||row.tool_call===true,
      ...(row.supports_images===true||(Array.isArray(row.modalities?.input)&&row.modalities.input.includes('image'))?{modalities:{input:['text','image']}}:{}),
      paidVariantOf:text(row.paid_variant_of),credits:text(row.credits),promo:text(row.promo_label),promoCredits:text(row.promo_credits),
      tier:text(row.tier),vendor:text(row.vendor)};
  });
}

export function workbuddyModels(models:any[],region:'cn'|'global',bridge?:CatalogBridge):ReturnType<typeof parseWorkbuddyCatalog>{
  if(bridge)return nativeCatalog({kind:'workbuddy',region,rows:models},bridge);
  const rows=models.filter((m:any)=>m&&!m.disabled&&typeof m.id==='string'&&m.id.trim()&&
    !m.imageGeneration&&!m.videoGeneration&&!m.tags?.some?.((t:string)=>/^(image_generation|video_generation|embedding)$/i.test(t)));
  return parseWorkbuddyCatalog({data:rows.map((m:any)=>({...m,id:region+':'+m.id.trim(),
    context_length:m.maxInputTokens||m.contextWindow?.defaultLength,max_output_tokens:m.maxOutputTokens,
    supports_reasoning:m.supportsReasoning||m.onlyReasoning,supports_tool_call:m.supportsToolCall,supports_images:m.supportsImages,
    paid_variant_of:m.paidVariantOf||m.paid_variant_of}))});
}
