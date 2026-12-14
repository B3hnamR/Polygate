export function accountImportEndpoint(text:string,bulk=false){
  const value=text.trim();
  if(!bulk&&value.startsWith('{')){
    try{
      const payload=JSON.parse(value);
      if(payload.format==='autozcoder-accounts')return '/admin/zai/import-bulk';
      if(payload.format==='autozcoder-account')return '/admin/zai/import';
    }catch{/* Concatenated snapshots and JSON lines go through the bulk parser. */}
  }
  return bulk||value.includes('\n')||value.startsWith('[')?'/admin/zai/import-bulk':'/admin/zai/import';
}
