// Register the downloaded portable launcher, never an extracted version directory.
function windowsLogin(app, path, confirm) {
  const options = minimized => ({path, args: [minimized ? '--login-minimized' : '--windows-login']});
  function read() {
    if (!path) return {available:false, enabled:false, minimized:false};
    const hidden = app.getLoginItemSettings(options(true));
    const item = hidden.openAtLogin ? hidden : app.getLoginItemSettings(options(false));
    return {available:true, enabled:item.openAtLogin && item.executableWillLaunchAtLogin,
      minimized:hidden.openAtLogin && hidden.executableWillLaunchAtLogin};
  }
  async function change(enabled, minimized) {
    if (!path || typeof enabled !== 'boolean' || typeof minimized !== 'boolean') throw new Error('Invalid startup preference');
    const before = read();
    if (enabled && !before.enabled && !await confirm()) return before;
    app.setLoginItemSettings({...options(enabled && minimized), openAtLogin:enabled});
    const result = read();
    if (result.enabled !== enabled || result.minimized !== (enabled && minimized)) throw new Error('Check Windows startup settings.');
    return result;
  }
  return {read, change};
}
module.exports = {windowsLogin};
