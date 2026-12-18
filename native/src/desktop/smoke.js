window.addEventListener('DOMContentLoaded',async()=>{
 for(let i=0;i<80;i++){
   await new Promise(resolve=>setTimeout(resolve,300));
   if(!document.querySelector('main h1'))continue;
   const res=await fetch('/admin/state');
   if(!res.ok||!(await res.json()).settings)continue;
   const scrape=await fetch('/metrics');
   if(!scrape.ok || !(await scrape.text()).includes('polygate_requests_24h{result="success"}'))throw Error('Metrics export failed');
   if((await fetch('/metrics',{credentials:'omit'})).status!==401)throw Error('Metrics require sign-in');
   const stats=await (await fetch('/admin/metrics?view=overview')).json();
   if(stats.performance.length!==30||stats.rangeHours!==24||stats.key)throw Error('Overview metrics failed');
   const usage=await (await fetch('/admin/usage?days=7')).json();
   if(usage.daily.length!==7||usage.account)throw Error('Usage failed');
   const state=await (await fetch('/admin/state')).json();
   const key=state.settings.keys.find(k=>k.enabled&&k.value);
   if(!key)throw Error('Missing fixture key');
   const headers={'x-api-key':key.value,'content-type':'application/json'};
   const catalog=await (await fetch('/v1/models',{headers})).json();
   if(catalog.data[0].id!=='auto'||catalog.grants)throw Error('Catalog projection');
   const counted=await (await fetch('/v1/messages/count_tokens',{method:'POST',headers,body:'{"x":"hello"}'})).json();
   if(counted.input_tokens!==4)throw Error('Wrong token estimate');
   if((await fetch('/v1/models')).status!==401)throw Error('Missing key must fail');
   const d=window.polygateDesktop;
   await d.getPrefs();
   if(!(await d.setCompact(true)).compact)throw Error('Compact failed');
   if((await d.setCompact(false)).compact)throw Error('Restore failed');
   await window.__TAURI_INTERNALS__.invoke('desktop',{action:'verified',value:null});
   break;
 }
});
