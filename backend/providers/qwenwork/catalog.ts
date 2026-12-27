import {GatewayError} from '../../queue';
import {nativeCatalog,type CatalogBridge} from '../native-catalog';
import defaultsManifest from '../../../shared/providers/qwenwork/catalog.json';

const fallbackModels=defaultsManifest.models;
const aliases:Record<string,string>=defaultsManifest.aliases;

export function parseQwenModels(data:any,bridge?:CatalogBridge){
  const models=new Map<string,any>();
  if(!Array.isArray(data?.catalog))throw new GatewayError('QwenWork catalog unavailable.',502);
  if(bridge)return nativeCatalog({kind:'qwenwork',rows:data.catalog},bridge);
  for(const entry of data.catalog){
    const id=entry?.key;
    if(!entry||entry.enable===false||typeof id!=='string'||!id||id.length>=200||/\s/.test(id)||models.has(id)&&!entry.frontier)continue;
    const format=entry.format||(/^(qwen4-max|minimax-m4|minimax-m3\.1-flash)$/.test(id)?'anthropic/messages':'openai/chat-completions');
    if(!['openai/chat-completions','anthropic/messages'].includes(format))continue;
    const defaults=fallbackModels.find(m=>m.key===id);
    const name=entry.i18n?.display_name?.en??defaults?.i18n.display_name.en;
    const effort=entry.model_params?.reasoning_effort??entry.thinking_config?.effort??defaults?.thinking_config.effort;
    const vision=entry.is_vl??defaults?.is_vl??false;
    models.set(id,{id,name:typeof name==='string'?name:id,format,region:format==='anthropic/messages'?'Messages':'Chat',
      aliases:Object.keys(aliases).filter(k=>aliases[k]===id),effort:typeof effort==='string'?effort:'',
      toggle:entry.supports_thinking_toggle??['glm-5.3','glm-5.3-flash'].includes(id),
      context_length:Number(entry.max_input_tokens)||defaults?.max_input_tokens||0,maxOutput:Number(entry.max_output_tokens)||0,
      credits:typeof entry.price_factor==='number'?'×'+entry.price_factor:'',vendor:'QwenWork',
      reasoning:entry.is_reasoning!==false,tool_call:entry.supports_tools!==false,modalities:vision?{input:['text','image']}:undefined});
  }
  if(!models.size)throw new GatewayError('QwenWork returned no supported models. Check plan access.',502);
  return [...models.values()];
}
