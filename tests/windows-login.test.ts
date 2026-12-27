import {expect, test} from 'bun:test';
const {windowsLogin} = require('./fixtures/beta3/desktop/login.cjs');

test('login is opt-in and uses the portable executable for both launch modes', async () => {
  let approved=false, prompts=0, active='', writes=0;
  const path='C:/My Apps/Polygate.exe';
  const app={
    getLoginItemSettings(options:any) {
      return {openAtLogin:active===options.args[0], executableWillLaunchAtLogin:!!active};
    },
    setLoginItemSettings(options:any) {
      expect(options.path).toBe(path);
      writes++;
      active=options.openAtLogin?options.args[0]:'';
    }
  };
  const login=windowsLogin(app,path,async()=>{prompts++;return approved;});
  expect(login.read().enabled).toBe(false);
  await login.change(true,false);
  expect(writes).toBe(0);
  approved=true;
  expect((await login.change(true,false)).enabled).toBe(true);
  expect(active).toBe('--windows-login');
  expect((await login.change(true,true)).minimized).toBe(true);
  expect(active).toBe('--login-minimized');
  expect((await login.change(false,false)).enabled).toBe(false);
  expect(active).toBe('');
  expect(prompts).toBe(2);
  expect(windowsLogin(app,'',()=>true).read().available).toBe(false);
  await expect(login.change('yes',false)).rejects.toThrow();
  expect(writes).toBe(3);
});
