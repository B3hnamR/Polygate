import {strict as assert} from 'node:assert';
import {parsePage,type PageLocator} from '../backend/providers/openai/page';

export function verifyPages(locate?:PageLocator){
  const list=[{id:'模型🌐',context_length:'8192'},'other',null];
  const pages=[
    {data:list,models:[]},{data:null,models:list},{data:false,models:list},
    {models:list,next:null},{data:list,has_more:false},{data:list,next_cursor:''},
  ];
  for(const payload of pages){
    const bytes=Buffer.from('\uFEFF'+JSON.stringify({name:'非 ASCII',...payload}));
    assert.deepEqual(parsePage(bytes,locate),{list,partial:false});
  }
  for(const key of ['has_more','hasMore','next_page','next_cursor','nextPageToken','next']){
    const bytes=Buffer.from(JSON.stringify({data:list,[key]:'page2'}));
    assert.deepEqual(parsePage(bytes,locate),{list,partial:true});
  }
  for(const body of ['','{}','[]','{"models":[}','{"data":true,"models":[]}', '{"data":{"private":"x"}}']){
    assert.throws(()=>parsePage(Buffer.from(body),locate),{message:'Catalog response has no model list'});
  }
}
