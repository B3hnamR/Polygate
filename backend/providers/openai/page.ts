export type PageLocator=(bytes:Buffer)=>bigint;
type Page={list:unknown[];partial:boolean};
const more=['has_more','hasMore','next_page','next_cursor','nextPageToken','next'];

export function parsePage(bytes:Buffer,locate?:PageLocator):Page{
  try{
    if(!locate){
      const data=JSON.parse(new TextDecoder().decode(bytes));
      const list=data?.data||data?.models;
      if(Array.isArray(list))return {list,partial:more.some(key=>!!data[key])};
    }else if(bytes.length){
      const packed=locate(bytes);
      const start=Number((packed>>32n)&0x7fffffffn),end=Number(packed&0xffffffffn);
      if(start>0&&end>start&&end<=bytes.length&&bytes[start]===91&&bytes[end-1]===93){
        const list=JSON.parse(bytes.toString('utf8',start,end));
        if(Array.isArray(list))return {list,partial:(packed>>63n)===1n};
      }
    }
  }catch{
    // Do not surface server payloads from decoder errors.
  }
  throw Error('Catalog response has no model list');
}

export async function readPage(response:Response,locate?:PageLocator){
  const page=parsePage(Buffer.from(await response.arrayBuffer()),locate);
  const links=response.headers.get('link')||'';
  if(/;\s*rel\s*=\s*(?:"[^"]*\bnext\b[^"]*"|next\b)/i.test(links))page.partial=true;
  return page;
}
