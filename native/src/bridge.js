(() => {
 if (location.origin !== 'http://127.0.0.1:14317' || window !== top) return;
 const call = (action,value=null)=>window.__TAURI_INTERNALS__.invoke('desktop',{action,value});
 const listeners=new Set();
 const update=async (action,value)=>{
   const view=await call(action,value);
   for(const f of listeners)f(view);
   return view;
 };
 window.polygateDesktop=Object.freeze({
   getPrefs:()=>call('prefs'),setCloseToTray:v=>call('tray',v),
   setStartup:(enabled,minimized)=>call('startup',{enabled,minimized}),
   setAppearance:v=>call('appearance',v.mode),
   getView:()=>call('view'),setCompact:v=>update('compact',v),setPinned:v=>update('pin',v),
   onView:f=>{listeners.add(f);return ()=>listeners.delete(f)},
   pickFolder:()=>call('folder')
 });
 window.addEventListener('keydown',async e=>{
   if(e.ctrlKey&&e.shiftKey&&!e.altKey&&e.code==='KeyM'&&!e.repeat){
     e.preventDefault();await update('compact',!(await call('view')).compact);
   }
 });
})();
