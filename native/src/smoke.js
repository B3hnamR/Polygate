window.addEventListener('DOMContentLoaded',async()=>{
 for(let i=0;i<80;i++){
   await new Promise(resolve=>setTimeout(resolve,300));
   if(!document.querySelector('main h1'))continue;
   const res=await fetch('/admin/state');
   if(!res.ok||!(await res.json()).settings)continue;
   const d=window.polygateDesktop;
   await d.getPrefs();
   if(!(await d.setCompact(true)).compact)throw Error('Compact failed');
   if((await d.setCompact(false)).compact)throw Error('Restore failed');
   await window.__TAURI_INTERNALS__.invoke('desktop',{action:'verified',value:null});
   break;
 }
});
