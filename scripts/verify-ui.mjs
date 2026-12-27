import {chromium} from '@playwright/test';
import assert from 'node:assert/strict';
import { startFixture, stopFixture } from './ui-fixture.mjs';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,rmSync,readFileSync,writeFileSync} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import net from 'node:net';
import http from 'node:http';
import {navigateUI} from './ui-navigation.mjs';
const state=mkdtempSync(path.join(os.tmpdir(),'polygate-ui-'));const evidence=path.resolve('build/verification/ui');mkdirSync(evidence,{recursive:true});
const adminToken=crypto.randomUUID();const errors=[];let child,browser,base,page;
const port=async()=>{const s=net.createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const n=s.address().port;await new Promise(r=>s.close(r));return n;};
const webhook=http.createServer((req,res)=>{req.resume();req.on('end',()=>{webhook.received=true;res.writeHead(204);res.end();});});await new Promise(r=>webhook.listen(0,'127.0.0.1',r));
try{
 const fixture=await startFixture(adminToken);
 child=fixture.child;
 base='http://127.0.0.1:'+fixture.port;
  browser=await chromium.launch({headless:true});const context=await browser.newContext({viewport:{width:1440,height:980},ignoreHTTPSErrors:true,serviceWorkers:'block'});await context.route('**/*',route=>{const request=route.request(),u=new URL(request.url());if(u.pathname.startsWith('/admin/surfshark/')&&(request.method()!=='GET'||u.pathname!=='/admin/surfshark/status')){errors.push('Blocked unsafe Surfshark request: '+request.method()+' '+u.pathname);return route.abort('blockedbyclient');}if(!['127.0.0.1','[::1]'].includes(u.hostname)){errors.push('Blocked external browser request: '+u.href);return route.abort('blockedbyclient');}return route.continue();});page=await context.newPage();page.on('pageerror',e=>errors.push(e.message));
 let expectedLoginFailure=true;page.on('response',r=>{if(r.status()<400)return;if(expectedLoginFailure&&r.status()===401&&new URL(r.url()).pathname==='/admin/login'){expectedLoginFailure=false;return;}errors.push(`HTTP ${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);});
 await page.goto(base);await page.getByLabel('Password',{exact:true}).fill('incorrect');await page.getByRole('button',{name:'Sign in',exact:true}).click();await page.getByRole('alert').filter({hasText:/^Incorrect password$/}).waitFor();assert.equal(expectedLoginFailure,false);
 await page.getByLabel('Password',{exact:true}).fill(adminToken);await page.getByRole('button',{name:'Sign in',exact:true}).click();await page.getByRole('heading',{name:'Overview',exact:true}).waitFor();
 await page.screenshot({path:path.join(evidence,'desktop.png'),fullPage:true});
   const pages=['Overview','Models','Chains','Providers','Relays','Routing','Playground','Requests','WARP','Surfshark','Proxies','Settings'];
  for(const name of pages.slice(1,8))await navigateUI(page,name);
  await navigateUI(page,'Routing');await page.screenshot({path:path.join(evidence,'routing.png'),fullPage:true});
   await navigateUI(page,'WARP');await page.getByRole('heading',{name:'Cloudflare WARP',exact:true}).waitFor();await page.screenshot({path:path.join(evidence,'warp.png'),fullPage:true});
   // WARP opens the Routing submenu; Surfshark is a passive visit, never a key or network action.
   await navigateUI(page,'Surfshark');await page.locator('.surfshark-panel').getByRole('heading',{name:'Surfshark',exact:true,level:2}).waitFor();
  await navigateUI(page,'Proxies');await page.getByRole('heading',{name:'Find alive proxies',exact:true}).waitFor();
  await navigateUI(page,'Settings');await page.getByRole('heading',{name:'Client API keys',exact:true}).waitFor();await page.screenshot({path:path.join(evidence,'settings.png'),fullPage:true});
  const keys=page.locator('section').filter({has:page.getByRole('heading',{name:'Client API keys',exact:true})});
  const alerts=page.locator('section').filter({has:page.getByRole('heading',{name:/^Alerts\b/})});
  const security=page.locator('section').filter({has:page.getByRole('heading',{name:'Dashboard security',exact:true})});
  await keys.getByRole('button',{name:'Create API key',exact:true}).click();const form=page.getByRole('dialog');await form.getByPlaceholder('Coding client').fill('Browser verification key');await form.getByLabel(/^Requests per minute/).fill('5');await form.getByLabel(/^Total token budget/).fill('20000');await form.getByRole('button',{name:'Create key',exact:true}).click();await form.getByRole('button',{name:'Done',exact:true}).click();await keys.getByText('Browser verification key',{exact:true}).waitFor();
  await alerts.getByLabel(/^Webhook URL/).fill('http://127.0.0.1:'+webhook.address().port);await alerts.getByRole('button',{name:'Save & send test',exact:true}).click();await page.getByText('Test notification sent',{exact:true}).waitFor();assert(webhook.received);
  await page.locator('.header-actions').getByRole('button',{name:/^Notifications(?:, \d+ unread)?$/}).click();const notifications=page.getByRole('dialog',{name:'Notifications',exact:true});await notifications.waitFor();await notifications.getByRole('button',{name:'Mark all read',exact:true}).click();await page.keyboard.press('Escape');await notifications.waitFor({state:'hidden'});
  await security.getByLabel('Current password',{exact:true}).fill(adminToken);await security.getByLabel(/^New password/).fill('browser-verification-password');await security.getByLabel('Repeat new password',{exact:true}).fill('browser-verification-password');await security.getByRole('button',{name:'Change password',exact:true}).click();await page.getByText('Password changed',{exact:true}).waitFor();
  await page.locator('.sidebar-bottom').getByRole('button',{name:'Sign out',exact:true}).click();await page.getByRole('heading',{name:'Sign in to Polygate',exact:true}).waitFor();await page.getByLabel('Password',{exact:true}).fill('browser-verification-password');await page.getByRole('button',{name:'Sign in',exact:true}).click();await page.getByRole('heading',{name:'Settings',exact:true}).waitFor();await navigateUI(page,'Overview');
 await page.setViewportSize({width:390,height:844});await page.screenshot({path:path.join(evidence,'mobile.png'),fullPage:true});assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+2),'Page must not overflow the viewport');await page.setViewportSize({width:1440,height:980});
 // Actual certificate transition from the UI, with a temporary self-signed fixture.
 const cert=path.join(state,'fixture.pem'),key=path.join(state,'fixture.key');const openssl=process.platform==='win32'?'C:/Program Files/Git/usr/bin/openssl.exe':'openssl';
 execFileSync(openssl,['req','-x509','-newkey','ec','-pkeyopt','ec_paramgen_curve:P-256','-nodes','-days','1','-subj','/CN=127.0.0.1','-addext','subjectAltName=IP:127.0.0.1','-keyout',key,'-out',cert],{stdio:'ignore',windowsHide:true});
  const tlsPort=await port();await navigateUI(page,'Settings');const httpsPanel=page.locator('.https-panel');await httpsPanel.getByRole('tab',{name:'Own certificate',exact:true}).click();await httpsPanel.getByLabel('Certificate chain (PEM)',{exact:true}).fill(readFileSync(cert,'utf8'));await httpsPanel.getByLabel('Private key (PEM)',{exact:true}).fill(readFileSync(key,'utf8'));await httpsPanel.getByText('Ports & advanced',{exact:true}).click();await httpsPanel.getByLabel(/^HTTPS port/).fill(String(tlsPort));await httpsPanel.getByRole('button',{name:'Get certificate & enable HTTPS',exact:true}).click();await httpsPanel.getByText('New dashboard address',{exact:true}).waitFor();
 const target=await page.locator('.https-panel a.button').getAttribute('href');assert(target.includes(':'+tlsPort));base=target.replace(/\/$/,'');await page.goto(target);await page.getByRole('heading',{name:'Overview',exact:true}).waitFor();
 const response=await context.request.post(target+'admin/session',{headers:{authorization:'Bearer '+adminToken,'content-type':'application/json'},data:{}});assert(response.headers()['set-cookie'].includes('Secure'));
   assert.deepEqual(errors,[]);const summary={ok:true,pages:pages.length,login:true,passwordChange:true,scopedKeyCreation:true,webhookDelivery:true,notifications:true,proxiesPage:true,chainsPage:true,warpPage:true,surfsharkPage:true,responsive:true,customCertificateUi:true,secureCookie:true};writeFileSync(path.join(evidence,'result.json'),JSON.stringify(summary,null,2));console.log(JSON.stringify(summary));
}catch(e){if(page){await page.screenshot({path:path.join(evidence,'failure.png'),fullPage:true}).catch(()=>{});console.error((await page.locator('body').innerText()).slice(0,1200));}throw e;}finally{
  try{await browser?.close();}finally{await stopFixture(child);webhook.closeAllConnections();webhook.close();try{rmSync(state,{recursive:true,force:true});}catch{}}
}
