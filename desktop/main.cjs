const {app,BrowserWindow,dialog,shell,Menu,Tray,nativeImage,ipcMain,net,screen,nativeTheme}=require('electron');
const {createPortableUpdater,portableTarget}=require('./updater.cjs');
const {COMPACT,FULL_MIN,placeCompact,placeFull,defaultFull}=require('./window-mode.cjs');
const {spawn,spawnSync}=require('node:child_process');
const path=require('node:path');
const fs=require('node:fs');
const {randomBytes}=require('node:crypto');
// The window and taskbar icon: the packaged app ships it in resources, a source checkout reads it from assets.
const iconPath=app.isPackaged?path.join(process.resourcesPath,'icon.png'):path.join(__dirname,'..','assets','icon.png');
// The tray takes the .ico on Windows, which holds sharp small sizes.
const trayIconPath=process.platform!=='win32'?iconPath:app.isPackaged?path.join(process.resourcesPath,'icon.ico'):path.join(__dirname,'..','assets','icon.ico');
// The documented gateway port; a desktop launch falls back to a free one when another program already holds it.
const DEFAULT_PORT=4317;
let child,win,tray,port,quitting=false,reaped=false;const token=randomBytes(32).toString('hex');
const killTree=()=>{
  if(reaped||!child||child.exitCode!==null||child.signalCode)return;reaped=true;
  if(process.platform==='win32'&&child.pid){const r=spawnSync(path.join(process.env.SystemRoot||'C:\\Windows','System32','taskkill.exe'),['/pid',String(child.pid),'/T','/F'],{windowsHide:true,stdio:'ignore',timeout:5000});if(r.error||r.status)child.kill();}
  else child.kill();
};
// The portable exe unpacks the whole app into %TEMP% on every start, and Windows (Storage Sense, disk cleanup) deletes files there that
// are not open at that moment, even while the app runs. Psiphon's settings, the dashboard's files, the WARP helper between two starts and
// Electron's own startup files (needed whenever a window process starts again) have gone missing that way. So the app copies itself once
// per build to %LOCALAPPDATA%\Polygate\app\<version> (on this computer only, never in a roaming profile), starts that copy and steps aside;
// the portable wrapper then removes its temp folder as usual. Updates still replace the portable exe (PORTABLE_EXECUTABLE_FILE is passed on).
// If the copy cannot be made (a full disk, a locked file), the app simply runs from the unpacked files as before.
const RELOCATED='POLYGATE_RELOCATED';
const COPY_VERSION=/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const copyBase=()=>path.join(process.env.LOCALAPPDATA||app.getPath('appData'),'Polygate','app');
const samePath=(a,b)=>path.resolve(a).toLowerCase()===path.resolve(b).toLowerCase();
// Reject links/junctions and resolved aliases, including ancestors. Missing paths are allowed only before creating the cache.
function plainCopyPath(ofs,file,allowMissing=false){
  if(!path.isAbsolute(file))return false;
  for(let current=path.resolve(file);;current=path.dirname(current)){
    try{if(ofs.lstatSync(current).isSymbolicLink()||!samePath(ofs.realpathSync(current),current))return false;}
    catch(e){if(!allowMissing||e.code!=='ENOENT')return false;}
    if(path.dirname(current)===current)return true;
  }
}
// Every file of the extraction with its size, written beside the copy: a copy that lost any of them (a dashboard script, a WARP or Psiphon
// helper, one of Electron's own files) is made again instead of being chosen on every start. A copy from before this list keeps the check below.
const FILE_LIST='.polygate-files';
const fullFlavor=(ofs,dir)=>ofs.existsSync(path.join(dir,'resources','python','python.exe'));
const cacheId=(ofs,dir,version)=>fullFlavor(ofs,dir)?`${version}-full`:version;
let verifiedCache=false;
function listFiles(ofs,root,dir=root,out=[]){for(const name of ofs.readdirSync(dir)){const file=path.join(dir,name),st=ofs.lstatSync(file);if(st.isDirectory())listFiles(ofs,root,file,out);else if(st.isFile())out.push([path.relative(root,file),st.size]);}return out;}
function listedFilesPresent(ofs,folder){
  const list=path.join(folder,FILE_LIST);if(!ofs.existsSync(list))return true;
  const files=JSON.parse(ofs.readFileSync(list,'utf8'));if(!Array.isArray(files)||!files.length)return false;
  return files.every(([rel,size])=>{if(typeof rel!=='string'||path.isAbsolute(rel)||rel.split(/[\\/]/).includes('..'))return false;try{const st=ofs.lstatSync(path.join(folder,rel));return st.isFile()&&st.size===size;}catch{return false;}});
}
// complete=false proves only that Polygate made the folder (to replace or prune it); true also that it has everything a start needs.
function ownedCopy(ofs,base,version,complete=true){
  if(!COPY_VERSION.test(version))return false;
  const folder=path.join(base,version),marker=path.join(folder,'.polygate-copy');
  try{
    if(!plainCopyPath(ofs,folder)||!ofs.lstatSync(folder).isDirectory())return false;
    // Ownership (the marker) and what a start needs: the app, the gateway, its Bun runtime and the dashboard. A copy missing any of them is
    // made again instead of being chosen on every start.
    const needed=complete?['Polygate.exe','resources/app.asar','resources/gateway.js','resources/bin/bun.exe','resources/ui/index.html'].map(file=>path.join(folder,file)):[];
    for(const file of [marker,...needed]){
      if(!plainCopyPath(ofs,file)||!ofs.lstatSync(file).isFile())return false;
    }
    if(!complete)for(const rel of ['Polygate.exe','resources/bin/bun.exe','resources/ui/index.html']){
      const file=path.join(folder,rel);
      try{if(!ofs.lstatSync(file).isFile()||!plainCopyPath(ofs,file))return false;}
      catch(e){if(e.code!=='ENOENT'||!plainCopyPath(ofs,file,true))return false;}
    }
    if(ofs.statSync(marker).size>256)return false;
    if(complete&&!listedFilesPresent(ofs,folder))return false;
    const stamp=ofs.readFileSync(marker,'utf8').split(' ');
    // cpSync does not preserve mtimes; the marker's timestamp describes the source, not the cached gateway.
    return stamp.length===4&&stamp[0]===version&&stamp.slice(1).every(n=>/^\d+$/.test(n))&&
      ['resources/app.asar','resources/gateway.js'].every((rel,i)=>{
        const file=path.join(folder,rel);
        try{const st=ofs.lstatSync(file);return plainCopyPath(ofs,file)&&st.isFile()&&Number(stamp[i+1])===st.size;}
        catch(e){return !complete&&e.code==='ENOENT'&&plainCopyPath(ofs,file,true);}
      });
  }catch{return false;}
}
function runningCopy(ofs){
  const base=copyBase(),version=app.getVersion(),id=cacheId(ofs,path.dirname(process.execPath),version);
  return COPY_VERSION.test(id)&&samePath(process.execPath,path.join(base,id,'Polygate.exe'))&&ownedCopy(ofs,base,id);
}
function relocate(){
  if(!app.isPackaged||process.platform!=='win32'||!process.env.PORTABLE_EXECUTABLE_DIR)return '';
  // Electron's fs reads app.asar as a folder; original-fs copies it as the file it is.
  const ofs=require('original-fs');
  // The new launcher has already validated this build against its embedded manifest.
  const launcherDir=process.env.POLYGATE_PORTABLE_CACHE;
  delete process.env.POLYGATE_PORTABLE_CACHE;
  if(launcherDir&&samePath(launcherDir,path.dirname(process.execPath))&&samePath(path.dirname(launcherDir),path.join(copyBase(),'..','portable')))return '';
  if(runningCopy(ofs)){verifiedCache=true;return '';}
  // Older update helpers pass this flag into a fresh temp extraction. It is not proof of relocation.
  delete process.env[RELOCATED];
  const source=path.dirname(process.execPath),base=copyBase(),version=app.getVersion(),id=cacheId(ofs,source,version);let staging='';
  try{
    if(!COPY_VERSION.test(id)||!plainCopyPath(ofs,base,true))throw new Error('Unsafe portable cache path');
    const target=path.join(base,id),marker=path.join(target,'.polygate-copy');
    if(samePath(source,target))throw new Error('The running cache copy is not valid');
    const asar=ofs.statSync(path.join(process.resourcesPath,'app.asar')),gw=ofs.statSync(path.join(process.resourcesPath,'gateway.js'));
    const stamp=`${id} ${asar.size} ${gw.size} ${Math.round(gw.mtimeMs)}`;
    if(!plainCopyPath(ofs,target,true))throw new Error('Unsafe portable copy path');
    const exists=ofs.existsSync(target),owned=ownedCopy(ofs,base,id,false);
    if(exists&&!owned)throw new Error('The portable cache folder is not an owned copy');
    // An owned copy that lost a file it needs (the runtime, the dashboard) is made again rather than chosen on every start.
    const ready=owned&&ofs.readFileSync(marker,'utf8')===stamp&&ownedCopy(ofs,base,id);
    if(!ready){
      ofs.mkdirSync(base,{recursive:true});
      if(!plainCopyPath(ofs,base))throw new Error('Unsafe portable cache path');
      staging=ofs.mkdtempSync(path.join(base,`${id}.copy-`));
      ofs.cpSync(source,staging,{recursive:true});ofs.writeFileSync(path.join(staging,FILE_LIST),JSON.stringify(listFiles(ofs,source)));ofs.writeFileSync(path.join(staging,'.polygate-copy'),stamp);
      if(exists){
        if(!ownedCopy(ofs,base,id,false))throw new Error('The portable copy changed during relocation');
        ofs.rmSync(target,{recursive:true,force:true});
      }
      ofs.renameSync(staging,target);staging='';
    }
    if(!ownedCopy(ofs,base,id))throw new Error('The portable copy could not be verified');
    return path.join(target,'Polygate.exe');
  }catch(e){
    // Only this invocation's freshly allocated staging directory can be removed on failure.
    try{if(staging&&plainCopyPath(ofs,staging))ofs.rmSync(staging,{recursive:true,force:true});}catch{/* in use */}
    console.error('[desktop] running from the unpacked files; the copy failed:',e.message);return '';
  }
}
// Told to the update helper once the gateway answers and the dashboard has drawn itself: it names this version and this executable, so the
// helper removes only the previous executable it kept for this very update (apply-update.ps1). Backups are otherwise left alone: another copy
// in the same folder may be waiting on its own. Only one left over for over a week (its update never confirmed) is cleared here.
const STALE_BACKUP=7*86400000;
function confirmStarted(resultPath){
  try{fs.writeFileSync(path.join(path.dirname(resultPath),'update-started.json'),JSON.stringify({version:app.getVersion(),exe:process.env.PORTABLE_EXECUTABLE_FILE||'',at:Date.now()}));}catch{/* no update is waiting */}
  const target=portableTarget(process.env.PORTABLE_EXECUTABLE_FILE,app.isPackaged);if(!target)return;
  // Older helpers did not record backup age. Never infer it from the executable's inherited timestamps.
  try{for(const name of fs.readdirSync(path.dirname(target))){
    const stamp=/^\.polygate-backup-(\d{13})-[0-9a-f]{32}\.exe$/i.exec(name);
    if(stamp&&Date.now()-Number(stamp[1])>STALE_BACKUP)try{fs.unlinkSync(path.join(path.dirname(target),name));}catch{/* in use */}
  }}catch{/* folder unreadable */}
}
// These views mount only after App receives a snapshot; a login, spinner or empty shell never qualifies.
async function confirmDashboardStartup(win,resultPath){
  if(!portableTarget(process.env.PORTABLE_EXECUTABLE_FILE,app.isPackaged))return;
  const probe=`(async()=>{
    const view=()=>document.querySelector('#root .page-content, #root .mini, #root .ag-app');
    if(!view())return false;
    const state=await fetch('/admin/state',{credentials:'same-origin',cache:'no-store',signal:AbortSignal.timeout(2000)});
    if(!state.ok)return false;
    const snapshot=await state.json();
    return snapshot?.server?.mode==='desktop'&&snapshot.version===${JSON.stringify(app.getVersion())}&&!!view();
  })()`;
  for(const end=Date.now()+20000;Date.now()<end;){
    if(quitting||win.isDestroyed())return;
    try{if(await win.webContents.executeJavaScript(probe)){if(!quitting&&!win.isDestroyed())confirmStarted(resultPath);return;}}catch{/* session or gateway not ready */}
    await new Promise(r=>setTimeout(r,250));
  }
}
// Copies made for other versions are no longer needed. One that is still in use is left for the next start.
// A mode and a window background from the dashboard, or null when either is not exactly what is expected.
function cleanLook(value){return value&&['system','light','dark'].includes(value.mode)&&typeof value.background==='string'&&/^#[0-9a-f]{6}$/i.test(value.background)?{mode:value.mode,background:value.background}:null;}
function pruneCopies(log){
  if(!app.isPackaged||process.platform!=='win32'||!process.env.PORTABLE_EXECUTABLE_DIR)return;
  const ofs=require('original-fs'),base=copyBase();
  if(!verifiedCache&&!runningCopy(ofs))return;
  try{for(const name of ofs.readdirSync(base))if(!samePath(path.join(base,name),path.dirname(process.execPath))&&ownedCopy(ofs,base,name,false))try{ofs.rmSync(path.join(base,name),{recursive:true,force:true});}catch{/* in use */}}catch{/* nothing to prune */}
  try{fs.writeSync(log,`[desktop] running from ${path.dirname(process.execPath)}\n`);}catch{/* logging never blocks the start */}
}
// The running-app check comes first: when Polygate already runs, this start only brings it forward and never touches the copy it runs
// from (refreshing that folder would delete its files from under it). The lock is handed to the copy when this start steps aside.
// The lock is released before the copy starts, so the copy can take it; the copy is started detached and this start then steps aside.
// Select the profile before Electron decides which instance owns it.
if(process.env.POLYGATE_USER_DATA)app.setPath('userData',process.env.POLYGATE_USER_DATA);
let copy='';
if(!app.requestSingleInstanceLock())app.quit();
else if((copy=relocate())){app.releaseSingleInstanceLock();spawn(copy,process.argv.slice(1),{detached:true,stdio:'ignore',env:{...process.env,[RELOCATED]:'1'}}).unref();app.exit(0);}
else{
app.on('second-instance',(_,args)=>{if(args?.includes('--login-minimized'))return;if(win&&!win.isDestroyed()){if(win.isMinimized())win.restore();win.show();win.focus();}});
app.whenReady().then(async()=>{

  Menu.setApplicationMenu(null);app.setAppUserModelId('dev.polygate.desktop');
  const logDir=app.getPath('userData');fs.mkdirSync(logDir,{recursive:true});const logFile=path.join(logDir,'gateway.log');
  // The gateway's output is appended for as long as the app is installed; past 5 MB the old part is set aside (one previous file is kept).
  try{if(fs.statSync(logFile).size>5*1024*1024)fs.renameSync(logFile,logFile+'.1');}catch{/* no log yet, or it is in use: keep appending */}
  const log=fs.openSync(logFile,'a');
  pruneCopies(log);
  const root=app.isPackaged?process.resourcesPath:path.resolve(__dirname,'..');
  const pinnedDevBun=process.platform==='win32'?path.join(root,'build','runtime','1.4.4','windows-x64','bun.exe'):'';
  const devBun=process.env.BUN_EXE||(pinnedDevBun&&fs.existsSync(pinnedDevBun)?pinnedDevBun:path.join(process.env.USERPROFILE,'.bun','bin','bun.exe'));
  const exe=app.isPackaged?path.join(root,'bin','bun.exe'):devBun;
  const entry=app.isPackaged?path.join(root,'gateway.js'):path.join(root,'backend','main.ts');
  // Desktop preferences: the API port (clients are set up with it, so it must not change between launches) and what closing the window does.
  const prefsFile=path.join(logDir,'desktop.json');let prefs={};
  try{const saved=JSON.parse(fs.readFileSync(prefsFile,'utf8'));if(saved&&typeof saved==='object')prefs=saved;}catch{/* first launch or an unreadable file: use the defaults */}
  const savePrefs=next=>{prefs={...prefs,...next};try{fs.writeFileSync(prefsFile,JSON.stringify(prefs));}catch(e){fs.writeSync(log,`[desktop] could not save preferences: ${e.message}\n`);}};
  const savedPort=Number(prefs.port);const preferred=Number.isInteger(savedPort)&&savedPort>=1024&&savedPort<=65535?savedPort:DEFAULT_PORT;
  const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!/^POLYGATE_(HOST|ALLOWED_HOSTS|TRUST_PROXY|COOKIE_SECURE|DEV|ADMIN_PASSWORD|PUBLIC_IP|ACME_INSECURE|ACME_DIRECTORY)$/i.test(k)));
  child=spawn(exe,[entry],{cwd:root,windowsHide:true,env:{...env,POLYGATE_DESKTOP:'1',POLYGATE_HOST:'127.0.0.1',POLYGATE_PORT:String(preferred),POLYGATE_ADMIN_TOKEN:token,POLYGATE_STATE:path.join(logDir,'state'),POLYGATE_UI_DIST:app.isPackaged?path.join(root,'ui'):path.join(root,'dist')},stdio:['ignore','pipe',log]});
  try{
    port=await new Promise((resolve,reject)=>{let buffer='';let ready=false;const timeout=setTimeout(()=>reject(new Error('Gateway startup timed out. See gateway.log in '+logDir)),25000);child.once('error',e=>{clearTimeout(timeout);reject(e);});child.stdout.on('data',chunk=>{fs.writeSync(log,chunk);if(ready)return;buffer+=chunk.toString();let i;while((i=buffer.indexOf('\n'))>=0){const line=buffer.slice(0,i);buffer=buffer.slice(i+1);try{const x=JSON.parse(line);if(x.polygateReady){ready=true;buffer='';clearTimeout(timeout);resolve(x.port);return;}}catch{}}});child.once('exit',code=>{clearTimeout(timeout);reject(new Error('Gateway exited before startup (code '+code+'). See '+logDir));});});
    child.on('exit',code=>{if(!quitting){dialog.showErrorBox('Polygate gateway stopped',`The gateway exited (${code}). Reopen Polygate. Details are in ${path.join(logDir,'gateway.log')}.`);app.quit();}});
    // When the saved port was taken, the gateway picked another; that one is kept from now on.
    savePrefs({port});
    // The look chosen in Settings > Appearance, remembered so the window opens in its colours (no flash of another theme) and the
    // Windows title bar follows the chosen mode.
    let look=cleanLook(prefs.appearance)||{mode:'system',background:nativeTheme.shouldUseDarkColors?'#000000':'#f4f4f4'};nativeTheme.themeSource=look.mode;
    const first=defaultFull(screen.getPrimaryDisplay().workArea);
    win=new BrowserWindow({x:first.x,y:first.y,width:first.width,height:first.height,minWidth:Math.min(FULL_MIN.width,first.width),minHeight:Math.min(FULL_MIN.height,first.height),title:'Polygate',icon:iconPath,backgroundColor:look.background,show:false,autoHideMenuBar:true,webPreferences:{preload:path.join(__dirname,'preload.cjs'),nodeIntegration:false,contextIsolation:true,sandbox:true,webSecurity:true}});
    const resultPath=path.join(logDir,'update-result.json');
    const isFull=fs.existsSync(path.join(root,'python','python.exe'));
    const updater=createPortableUpdater({version:app.getVersion(),full:isFull,target:portableTarget(process.env.PORTABLE_EXECUTABLE_FILE,app.isPackaged),tempDir:app.getPath('temp'),resultPath,fetcher:(...args)=>net.fetch(...args),onState:state=>{if(win&&!win.isDestroyed())win.webContents.send('polygate:updates:changed',state);},onReady:()=>setTimeout(()=>app.quit(),500)});
    // IPC is available only to this window's own top-level dashboard, never another frame or remote page.
    const fromDashboard=fn=>async(event,...args)=>{if(event.sender!==win.webContents||event.senderFrame!==win.webContents.mainFrame||new URL(event.senderFrame.url).origin!==`http://127.0.0.1:${port}`)throw new Error('This action is not allowed from this page');return fn(...args);};
    ipcMain.handle('polygate:desktop:appearance',fromDashboard(value=>{const next=cleanLook(value);if(!next)throw new Error('Expected a mode and a background colour');look=next;nativeTheme.themeSource=look.mode;if(!win.isDestroyed())win.setBackgroundColor(look.background);savePrefs({appearance:look});return look;}));
    ipcMain.handle('polygate:updates:state',fromDashboard(()=>updater.getState()));
    ipcMain.handle('polygate:updates:check',fromDashboard(()=>updater.check(true)));
    ipcMain.handle('polygate:updates:install',fromDashboard(()=>updater.install()));
    ipcMain.handle('polygate:updates:cancel',fromDashboard(()=>updater.cancel()));
    const login=require('./login.cjs').windowsLogin(app,portableTarget(process.env.PORTABLE_EXECUTABLE_FILE,app.isPackaged),async()=>{
      const answer=await dialog.showMessageBox(win,{type:'question',title:'Windows startup',
        message:'Start Polygate when you sign in to Windows?',
        detail:'The gateway will run with your saved settings. You can turn this off in Settings at any time.',
        buttons:['Cancel','Start with Windows'],defaultId:0,cancelId:0});
      return answer.response===1;
    });
    const minimizedLogin=process.platform==='win32'&&process.argv.includes('--login-minimized');
    const desktopPrefs=()=>({closeToTray:prefs.closeToTray!==false,startup:login.read()});
    ipcMain.handle('polygate:desktop:startup',fromDashboard(async value=>{
      await login.change(value?.enabled,value?.minimized);
      return desktopPrefs();
    }));
    ipcMain.handle('polygate:desktop:prefs',fromDashboard(desktopPrefs));
    ipcMain.handle('polygate:desktop:close-to-tray',fromDashboard(value=>{if(typeof value!=='boolean')throw new Error('Expected true or false');savePrefs({closeToTray:value});return desktopPrefs();}));
    // Closing the window keeps the gateway serving clients from the tray, unless that is turned off in Settings; the tray's Exit stops it.
    const showWindow=()=>{if(win.isDestroyed())return;if(win.isMinimized())win.restore();win.show();win.focus();};
    // Compact view: a small portrait window to keep beside other work. It remembers where it was, and where the full window was.
    let compact=prefs.compact===true,pinned=prefs.pinned!==false;
    const viewState=()=>({compact,pinned});
    const areas=()=>screen.getAllDisplays().map(d=>d.workArea);
    const sendView=()=>{if(!win.isDestroyed())win.webContents.send('polygate:desktop:view',viewState());};
    // Plain items only: a checkbox item makes Windows reserve a tick column, which pushes every label to the right. The item names the
    // view it switches to instead.
    let health='Connecting',enabled=null,trayBusy=false,healthSeq=0;
    async function readHealth(){
      const seq=++healthSeq;
      try{
        const res=await fetch('http://127.0.0.1:'+port+'/readyz',{signal:AbortSignal.timeout(2500),redirect:'error'});
        const state=await res.json();
        if(seq!==healthSeq||quitting)return;
        const label=({ready:'Ready',starting:'Starting',attention:'Needs attention',paused:'Paused'})[state.state];
        if(!label||typeof state.enabled!=='boolean')throw new Error('Invalid gateway status');
        if(enabled===state.enabled&&health===label)return;
        enabled=state.enabled;health=label;
      }catch{
        if(seq!==healthSeq||quitting)return;
        enabled=null;health='Unavailable';
      }
      refreshTray();
    }
    async function toggleGateway(){
      if(trayBusy||enabled===null)return;
      trayBusy=true;refreshTray();
      try{
        const res=await fetch('http://127.0.0.1:'+port+'/admin/settings',{method:'POST',redirect:'error',signal:AbortSignal.timeout(5000),
          headers:{authorization:'Bearer '+token,'content-type':'application/json'},body:JSON.stringify({enabled:!enabled})});
        if(!res.ok)throw new Error('Could not update gateway');
      }catch{dialog.showErrorBox('Gateway unavailable','Open Polygate and check the gateway status before trying again.');}
      finally{trayBusy=false;await readHealth();refreshTray();}
    }
    const refreshTray=()=>{
      if(!tray||tray.isDestroyed()||quitting)return;
      tray.setToolTip('Polygate · '+health+' · 127.0.0.1:'+port);
      tray.setContextMenu(Menu.buildFromTemplate([
        {label:'Gateway · '+health,enabled:false},
        {label:'Open Polygate',click:showWindow},
        {label:enabled===false?'Resume gateway':'Pause gateway',enabled:enabled!==null&&!trayBusy,click:toggleGateway},
        {label:compact?'Full view':'Compact view',click:()=>{setCompact(!compact);showWindow();}},
        {type:'separator'},{label:'Exit',click:()=>app.quit()}
      ]));
    };
    // Where the window is now is remembered for the view it is in; a maximized full window is remembered as maximized, with its normal size.
    const rememberBounds=()=>{if(win.isDestroyed()||win.isMinimized()||!win.isVisible())return;if(compact)savePrefs({compactBounds:win.getBounds()});else if(!win.isFullScreen())savePrefs({fullMaximized:win.isMaximized(),fullBounds:win.getNormalBounds()});};
    let remember;const rememberSoon=()=>{clearTimeout(remember);remember=setTimeout(rememberBounds,600);};
    // Windows can ignore a resize made while the window is minimized or still settling from maximized, so the size is checked once more shortly after.
    const apply=(b,mode)=>{win.setBounds(b);setTimeout(()=>{if(win.isDestroyed()||compact!==mode||win.isMaximized())return;const c=win.getBounds();if(c.width!==b.width||c.height!==b.height)win.setBounds(b);},250);};
    const placeWindow=()=>{
      // The compact view is resizable within its portrait bounds and remembers both position and size.
      if(compact){if(win.isMaximized())win.unmaximize();win.setResizable(true);win.setMaximizable(false);win.setMinimumSize(COMPACT.minWidth,COMPACT.minHeight);win.setMaximumSize(COMPACT.maxWidth,10000);apply(placeCompact(prefs.compactBounds,areas(),screen.getPrimaryDisplay().workArea),true);win.setAlwaysOnTop(pinned,'floating');}
      else{win.setResizable(true);win.setMaximizable(true);win.setAlwaysOnTop(false);win.setMaximumSize(0,0);const wa=screen.getPrimaryDisplay().workArea;win.setMinimumSize(Math.min(FULL_MIN.width,wa.width),Math.min(FULL_MIN.height,wa.height));const b=placeFull(prefs.fullBounds,areas());apply(b||defaultFull(wa),false);if(prefs.fullMaximized)win.maximize();}
    };
    // A window sitting in the tray or minimized is brought back first: the view is switched with the window in front of the user, never behind their back.
    const setCompact=value=>{if(value===compact)return viewState();if(win.isMinimized()||!win.isVisible())showWindow();rememberBounds();compact=value;savePrefs({compact});placeWindow();refreshTray();sendView();return viewState();};
    const setPinned=value=>{pinned=value;savePrefs({pinned});if(compact)win.setAlwaysOnTop(pinned,'floating');sendView();return viewState();};
    const initView=()=>{if(compact)placeWindow();else{const b=placeFull(prefs.fullBounds,areas());if(b)win.setBounds(b);if(!minimizedLogin&&prefs.fullMaximized)win.maximize();}};
    // The page is told which view it is in whenever the window comes back, so a change made while it was hidden in the tray cannot leave it showing the other layout.
    win.on('show',sendView);win.on('restore',sendView);
    win.on('resized',rememberSoon);win.on('moved',rememberSoon);win.on('maximize',rememberSoon);win.on('unmaximize',rememberSoon);
    // Ctrl+Shift+M switches between the two views from inside the window.
    win.webContents.on('before-input-event',(e,input)=>{if(input.type==='keyDown'&&input.control&&input.shift&&!input.alt&&!input.meta&&String(input.key).toLowerCase()==='m'){e.preventDefault();setCompact(!compact);}});
    ipcMain.handle('polygate:desktop:view',fromDashboard(()=>viewState()));
    ipcMain.handle('polygate:desktop:set-compact',fromDashboard(value=>{if(typeof value!=='boolean')throw new Error('Expected true or false');return setCompact(value);}));
    // The Agent page's working folder: Windows' own folder dialog, so the page never types or guesses a path. Only the chosen folder comes back.
    ipcMain.handle('polygate:desktop:pick-folder',fromDashboard(async()=>{const r=await dialog.showOpenDialog(win,{title:"Choose the agent's working folder",properties:['openDirectory']});return r.canceled?'':r.filePaths[0]||'';}));
    ipcMain.handle('polygate:desktop:set-pinned',fromDashboard(value=>{if(typeof value!=='boolean')throw new Error('Expected true or false');return setPinned(value);}));
    tray=new Tray(nativeImage.createFromPath(trayIconPath));tray.setToolTip(`Polygate · 127.0.0.1:${port}`);
    refreshTray();
    void readHealth();
    const healthTimer=setInterval(readHealth,5000);
    app.once('before-quit',()=>clearInterval(healthTimer));
    tray.on('click',showWindow);
    win.on('close',e=>{
      rememberBounds();
      if(quitting||prefs.closeToTray===false)return;e.preventDefault();win.hide();
      if(!prefs.trayHintShown&&process.platform==='win32'){tray.displayBalloon({iconType:'info',title:'Polygate is still running',content:'Your clients keep working. Open or exit Polygate from this tray icon.'});savePrefs({trayHintShown:true});}
    });
    win.webContents.setWindowOpenHandler(({url})=>{if(/^https:\/\//.test(url)||/^http:\/\/127\.0\.0\.1:\d+\/auth\/login\/launch\/[A-Za-z0-9_-]+$/.test(url))shell.openExternal(url);return {action:'deny'};});
    const ses=win.webContents.session,ok=p=>p==='clipboard-sanitized-write';ses.setPermissionRequestHandler((_,p,cb)=>cb(ok(p)));ses.setPermissionCheckHandler((_,p)=>ok(p));
    const pin=e=>{let o;try{o=new URL(e.url).origin;}catch{}if(o!==`http://127.0.0.1:${port}`)e.preventDefault();};
    win.webContents.on('will-navigate',pin);win.webContents.on('will-redirect',pin);
    const home=`http://127.0.0.1:${port}/#token=${token}`;let lastGone=0;
    win.webContents.on('render-process-gone',(_,d)=>{fs.writeSync(log,`[desktop] renderer gone: ${d.reason} (${d.exitCode})\n`);if(quitting||d.reason==='clean-exit')return;const soon=lastGone&&Date.now()-lastGone<120000;lastGone=Date.now();if(soon){dialog.showErrorBox('Polygate window crashed',`The window crashed twice in a row. Reopen Polygate. Details are in ${path.join(logDir,'gateway.log')}.`);app.quit();}else win.loadURL(home);});
    initView();
    await win.loadURL(home);if(!minimizedLogin&&process.env.POLYGATE_DESKTOP_SMOKE!=='1')win.show();
    // Do not hold up startup or gateway exit handling while waiting for the renderer.
    void confirmDashboardStartup(win,resultPath);
    if(fs.existsSync(resultPath)){try{const result=JSON.parse(fs.readFileSync(resultPath,'utf8'));fs.unlinkSync(resultPath);if(!result.ok)dialog.showErrorBox('Update could not finish',String(result.error||'Your previous app was kept. Download the latest release to try again.'));}catch{/* An interrupted result file must not prevent startup. */}}
    if(process.env.POLYGATE_DESKTOP_SMOKE==='1'){
      // The dashboard exchanges the launch token for a session cookie and then forgets it; the smoke check uses that cookie, like the UI.
      const authenticated=await win.webContents.executeJavaScript(`(async()=>{for(let i=0;i<50;i++){const w=await fetch('/admin/whoami').then(r=>r.json());if(w.authenticated)return (await fetch('/admin/state')).ok;await new Promise(r=>setTimeout(r,100));}return false;})()`);
      const identity=await win.webContents.executeJavaScript(`fetch('/admin/whoami').then(r=>r.json())`);
      const updateState=await win.webContents.executeJavaScript(`window.polygateUpdates.getState()`);
      fs.writeFileSync(path.join(logDir,'desktop-smoke.json'),JSON.stringify({ok:authenticated&&identity.authenticated&&identity.mode==='desktop'&&updateState.kind==='windows',mode:identity.mode,title:win.getTitle(),url:new URL(win.webContents.getURL()).pathname,updates:{bridge:true,kind:updateState.kind,canInstall:updateState.canInstall,currentVersion:updateState.currentVersion}}));setTimeout(()=>app.quit(),1000);
    }
  }catch(e){dialog.showErrorBox('Could not start Polygate',String(e.message||e));app.quit();}
}).catch(e=>{dialog.showErrorBox('Polygate startup failed',String(e.message||e));app.quit();});
app.on('window-all-closed',()=>{if(!quitting)app.quit();});
app.on('before-quit',event=>{
  if(quitting||!child)return;event.preventDefault();quitting=true;tray?.destroy();
  const force=setTimeout(()=>{killTree();app.exit(0);},12000);
  (async()=>{try{if(!port){killTree();return;}await fetch(`http://127.0.0.1:${port}/admin/shutdown`,{method:'POST',headers:{authorization:'Bearer '+token,'content-type':'application/json'},body:'{}'});if(child.exitCode===null&&!child.signalCode)await new Promise(r=>{child.once('exit',r);setTimeout(r,10000);});}catch{}finally{clearTimeout(force);killTree();app.exit(0);}})();
});
}
