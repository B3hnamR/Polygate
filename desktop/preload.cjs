const { contextBridge, ipcRenderer } = require('electron');
// Narrow capabilities only: no filesystem paths, URLs, or general IPC are accepted from the page.
contextBridge.exposeInMainWorld('polygateUpdates', {
  getState: () => ipcRenderer.invoke('polygate:updates:state'),
  check: () => ipcRenderer.invoke('polygate:updates:check'),
  install: () => ipcRenderer.invoke('polygate:updates:install'),
  cancel: () => ipcRenderer.invoke('polygate:updates:cancel'),
  onState: callback => {
    const listener = (_event, state) => callback(state);
    ipcRenderer.on('polygate:updates:changed', listener);
    return () => ipcRenderer.removeListener('polygate:updates:changed', listener);
  },
});
contextBridge.exposeInMainWorld('polygateDesktop', {
  getPrefs: () => ipcRenderer.invoke('polygate:desktop:prefs'),
  setStartup: (enabled, minimized) => ipcRenderer.invoke('polygate:desktop:startup', {enabled, minimized}),
  setCloseToTray: value => ipcRenderer.invoke('polygate:desktop:close-to-tray', value === true),
  // The compact portrait view: a small window to keep beside other work.
  // Settings > Appearance: the title bar follows the chosen mode, and the window opens in the theme's background next time.
  setAppearance: value => ipcRenderer.invoke('polygate:desktop:appearance', { mode: String(value?.mode || ''), background: String(value?.background || '') }),
  getView: () => ipcRenderer.invoke('polygate:desktop:view'),
  setCompact: value => ipcRenderer.invoke('polygate:desktop:set-compact', value === true),
  setPinned: value => ipcRenderer.invoke('polygate:desktop:set-pinned', value === true),
  // The agent's working folder, chosen in Windows' folder dialog ('' when cancelled).
  pickFolder: () => ipcRenderer.invoke('polygate:desktop:pick-folder'),
  onView: callback => {
    const listener = (_event, state) => callback(state);
    ipcRenderer.on('polygate:desktop:view', listener);
    return () => ipcRenderer.removeListener('polygate:desktop:view', listener);
  },
});
