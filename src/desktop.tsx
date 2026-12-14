import { useCallback, useEffect, useState } from 'react';
import { ApplyTag, Button, Toggle } from './ui';

type DesktopPrefs = { closeToTray: boolean; startup?: {available:boolean; enabled:boolean; minimized:boolean} };
export type DesktopView = { compact: boolean; pinned: boolean };
type DesktopBridge = { setStartup(enabled:boolean,minimized:boolean): Promise<DesktopPrefs>; getPrefs(): Promise<DesktopPrefs>; setCloseToTray(value: boolean): Promise<DesktopPrefs>; getView?(): Promise<DesktopView>; setCompact?(value: boolean): Promise<DesktopView>; setPinned?(value: boolean): Promise<DesktopView>; pickFolder?(): Promise<string>; onView?(callback: (view: DesktopView) => void): () => void };
declare global { interface Window { polygateDesktop?: DesktopBridge } }
// Only the Windows app has a window and a tray; in a browser this panel is not shown.
export function DesktopPanel() {
  const bridge = window.polygateDesktop;
  const [prefs, setPrefs] = useState<DesktopPrefs | null>(null);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  const load = useCallback(async () => { if (!bridge) return; setError(''); setLoading(true); try { setPrefs(await bridge.getPrefs()); } catch { setError('Could not read the app preferences.'); } finally { setLoading(false); } }, [bridge]);
  useEffect(() => { void load(); }, [load]);
  if (!bridge) return null;
  const startup = prefs?.startup;
  const setStartup = async (enabled:boolean, minimized:boolean) => {
    setLoading(true);
    setError('');
    try { setPrefs(await bridge.setStartup(enabled,minimized)); }
    catch { setError('Could not update startup. Check Startup apps in Windows Settings.'); }
    finally { setLoading(false); }
  };
  const change = async (value: boolean) => {
    if (!prefs) return;
    setLoading(true); setError(''); setPrefs({ ...prefs, closeToTray: value });
    try { setPrefs(await bridge.setCloseToTray(value)); } catch { setPrefs(prefs); setError('Could not save this preference. Try again.'); } finally { setLoading(false); }
  };
  return <section className="section-block form-section" aria-labelledby="desktop-heading">
    <h2 id="desktop-heading">Desktop app <ApplyTag when="now" /></h2>
    {startup?.available && <>
      <Toggle disabled={loading} checked={startup.enabled} onChange={v=>void setStartup(v,false)}
        label="Start with Windows" detail="Start the gateway when you sign in. Keep the portable EXE in its current folder."/>
      {startup.enabled && <Toggle disabled={loading} checked={startup.minimized} onChange={v=>void setStartup(true,v)}
        label="Start minimized" detail="At sign-in, open in the system tray. Manual launches still show the window."/>}
    </>}
    {prefs ? <Toggle disabled={loading} checked={prefs.closeToTray} onChange={v => void change(v)} label="Keep running in the tray when the window is closed" detail={prefs.closeToTray ? 'Closing the window hides it; your clients keep working. Right-click the tray icon and choose Exit to stop Polygate.' : 'Closing the window stops Polygate and its API.'} /> : loading ? <p className="subtle" role="status">Loading app preferences…</p> : null}
    {error && <p className="update-error" role="alert">{error}</p>}
    {!prefs && error && <Button disabled={loading} onClick={() => void load()}>Try again</Button>}
  </section>;
}
// The compact portrait view exists only in the Windows app (it is a window of its own); in a browser `available` is false.
export function useDesktopView() {
  const bridge = window.polygateDesktop;
  const available = !!(bridge?.getView && bridge.setCompact && bridge.setPinned);
  const [view, setView] = useState<DesktopView>({ compact: false, pinned: true });
  useEffect(() => {
    if (!available) return;
    let alive = true; bridge!.getView!().then(v => { if (alive) setView(v); }).catch(() => {});
    const off = bridge!.onView?.(v => { if (alive) setView(v); });
    // A window shown again after sitting in the tray asks once more, in case the change was made while it was hidden.
    const again = () => { if (!document.hidden) bridge!.getView!().then(v => { if (alive) setView(v); }).catch(() => {}); };
    document.addEventListener('visibilitychange', again); window.addEventListener('focus', again);
    return () => { alive = false; off?.(); document.removeEventListener('visibilitychange', again); window.removeEventListener('focus', again); };
  }, [available, bridge]);
  return { available, compact: available && view.compact, pinned: view.pinned,
    setCompact: (value: boolean) => bridge?.setCompact?.(value).then(setView).catch(() => {}),
    setPinned: (value: boolean) => bridge?.setPinned?.(value).then(setView).catch(() => {}) };
}
