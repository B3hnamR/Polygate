import { useEffect, useRef, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { api } from '../../api';
import { ApplyTag, Button, Field, Select, Toggle } from '../../ui';
import { DEFAULT_GLM54_REASONING, DISCUSS_BEFORE_DIVERGING, EXECUTION_PACING, type Glm54ReasoningPolicy } from '../../../backend/providers/zai/reasoning';

type PoolPrefs = {
  maxInFlightPerAccount: string;
  maxAttempts: string;
  cooldownSec: string;
  blockedModelCooldownSec: string;
  balancePollSec: string;
  allowTokenRefresh: boolean;
  pacing: { enabled: boolean; minGapMs: string; maxGapMs: string };
};

const DEFAULT_POOL_PREFS: PoolPrefs = {
  maxInFlightPerAccount: '4',
  maxAttempts: '3',
  cooldownSec: '30',
  blockedModelCooldownSec: '900',
  balancePollSec: '60',
  allowTokenRefresh: true,
  pacing: { enabled: true, minGapMs: '150', maxGapMs: '400' },
};

export function ZaiReasoningSettings() {
  const [policy, setPolicy] = useState<Glm54ReasoningPolicy>({ ...DEFAULT_GLM54_REASONING });
  const policyRef = useRef<Glm54ReasoningPolicy>(policy);
  const policySeq = useRef(0);
  const [pool, setPool] = useState<PoolPrefs>({ ...DEFAULT_POOL_PREFS, pacing: { ...DEFAULT_POOL_PREFS.pacing } });
  const [timeout, setTimeout] = useState('120000');
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [policySaving, setPolicySaving] = useState(false);
  const [policySaved, setPolicySaved] = useState(false);
  const [poolDirty, setPoolDirty] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);

  async function load() {
    setError('');
    try {
      const data = await api('/admin/zai');
      const s = data.settings || {};
      const nextPolicy = { ...DEFAULT_GLM54_REASONING, ...s.glm54Reasoning };
      policyRef.current = nextPolicy;
      setPolicy(nextPolicy);
      setTimeout(String(s.upstreamReadTimeoutMs ?? 120000));
      setPool({
        maxInFlightPerAccount: String(s.maxInFlightPerAccount ?? DEFAULT_POOL_PREFS.maxInFlightPerAccount),
        maxAttempts: String(s.maxAttempts ?? DEFAULT_POOL_PREFS.maxAttempts),
        cooldownSec: String(s.cooldownSec ?? DEFAULT_POOL_PREFS.cooldownSec),
        blockedModelCooldownSec: String(s.blockedModelCooldownSec ?? DEFAULT_POOL_PREFS.blockedModelCooldownSec),
        balancePollSec: String(s.balancePollSec ?? DEFAULT_POOL_PREFS.balancePollSec),
        allowTokenRefresh: s.allowTokenRefresh ?? DEFAULT_POOL_PREFS.allowTokenRefresh,
        pacing: {
          enabled: s.pacing?.enabled ?? DEFAULT_POOL_PREFS.pacing.enabled,
          minGapMs: String(s.pacing?.minGapMs ?? DEFAULT_POOL_PREFS.pacing.minGapMs),
          maxGapMs: String(s.pacing?.maxGapMs ?? DEFAULT_POOL_PREFS.pacing.maxGapMs),
        },
      });
      setPoolDirty(false);
      setLoaded(true);
    } catch (error: any) { setError(error.message); }
  }
  useEffect(() => { void load(); }, []);
  async function update(change: Partial<Glm54ReasoningPolicy>) {
    const next: Glm54ReasoningPolicy = { ...policyRef.current, ...change };
    policyRef.current = next;
    setPolicy(next);
    setError('');
    setPolicySaved(false);
    const seq = ++policySeq.current;
    setPolicySaving(true);
    try {
      const res = await api('/admin/zai/settings', { glm54Reasoning: next });
      if (seq === policySeq.current) {
        if (res?.settings?.glm54Reasoning) {
          const synced = { ...DEFAULT_GLM54_REASONING, ...res.settings.glm54Reasoning };
          policyRef.current = synced;
          setPolicy(synced);
        }
        setPolicySaved(true);
      }
    } catch (err: any) {
      if (seq === policySeq.current) {
        setError(err?.message || 'Could not save GLM-5.4 reasoning settings.');
        void load();
      }
    } finally {
      if (seq === policySeq.current) setPolicySaving(false);
    }
  }
  function updatePool(change: Partial<PoolPrefs>) { setPool({ ...pool, ...change }); setPoolDirty(true); setSaved(false); }
  async function save(event: React.FormEvent) {
    event.preventDefault();
    const upstreamReadTimeoutMs = Number(timeout);
    if (!Number.isSafeInteger(upstreamReadTimeoutMs) || upstreamReadTimeoutMs < 1 || upstreamReadTimeoutMs > 600000) {
      setError('Read timeout must be a whole number between 1 and 600000 milliseconds.');
      return;
    }
    const parseNum = (raw: string, fallback: number) => {
      const t = String(raw).trim();
      if (t === '') return fallback;
      const v = Number(t);
      return Number.isFinite(v) ? v : fallback;
    };
    const minGapMs = parseNum(pool.pacing.minGapMs, Number(DEFAULT_POOL_PREFS.pacing.minGapMs));
    const maxGapMs = parseNum(pool.pacing.maxGapMs, Number(DEFAULT_POOL_PREFS.pacing.maxGapMs));
    if (pool.pacing.enabled && (!Number.isFinite(minGapMs) || !Number.isFinite(maxGapMs) || minGapMs < 0 || maxGapMs < 0 || minGapMs > maxGapMs)) {
      setError('Minimum pacing gap cannot be greater than maximum pacing gap.');
      return;
    }
    setBusy(true); setError(''); setSaved(false);
    try {
      const res = await api('/admin/zai/settings', {
        glm54Reasoning: policy,
        upstreamReadTimeoutMs,
        maxInFlightPerAccount: parseNum(pool.maxInFlightPerAccount, Number(DEFAULT_POOL_PREFS.maxInFlightPerAccount)),
        maxAttempts: parseNum(pool.maxAttempts, Number(DEFAULT_POOL_PREFS.maxAttempts)),
        cooldownSec: parseNum(pool.cooldownSec, Number(DEFAULT_POOL_PREFS.cooldownSec)),
        blockedModelCooldownSec: parseNum(pool.blockedModelCooldownSec, Number(DEFAULT_POOL_PREFS.blockedModelCooldownSec)),
        balancePollSec: parseNum(pool.balancePollSec, Number(DEFAULT_POOL_PREFS.balancePollSec)),
        allowTokenRefresh: !!pool.allowTokenRefresh,
        pacing: {
          enabled: !!pool.pacing.enabled,
          minGapMs,
          maxGapMs,
        },
      });
      if (res?.settings) {
        const s = res.settings;
        const nextPolicy = { ...DEFAULT_GLM54_REASONING, ...s.glm54Reasoning };
        policyRef.current = nextPolicy;
        setPolicy(nextPolicy);
        setTimeout(String(s.upstreamReadTimeoutMs ?? upstreamReadTimeoutMs));
        setPool({
          maxInFlightPerAccount: String(s.maxInFlightPerAccount ?? DEFAULT_POOL_PREFS.maxInFlightPerAccount),
          maxAttempts: String(s.maxAttempts ?? DEFAULT_POOL_PREFS.maxAttempts),
          cooldownSec: String(s.cooldownSec ?? DEFAULT_POOL_PREFS.cooldownSec),
          blockedModelCooldownSec: String(s.blockedModelCooldownSec ?? DEFAULT_POOL_PREFS.blockedModelCooldownSec),
          balancePollSec: String(s.balancePollSec ?? DEFAULT_POOL_PREFS.balancePollSec),
          allowTokenRefresh: s.allowTokenRefresh ?? DEFAULT_POOL_PREFS.allowTokenRefresh,
          pacing: {
            enabled: s.pacing?.enabled ?? DEFAULT_POOL_PREFS.pacing.enabled,
            minGapMs: String(s.pacing?.minGapMs ?? DEFAULT_POOL_PREFS.pacing.minGapMs),
            maxGapMs: String(s.pacing?.maxGapMs ?? DEFAULT_POOL_PREFS.pacing.maxGapMs),
          },
        });
      }
      setPoolDirty(false);
      setSaved(true);
    } catch (error: any) { setError(error.message); }
    finally { setBusy(false); }
  }

  return <form onSubmit={event => void save(event)}>
    {error && <p className="dialog-note error" role="alert">{error}</p>}
    {!loaded && !error && <div className="loading"><Loader2 className="spin" /> Loading Z.ai inference settings…</div>}
    {!loaded && error && <Button onClick={() => void load()}>Reload settings</Button>}
    <fieldset className="plain-fieldset" disabled={!loaded || busy}>
      <section className="section-block form-section">
        <div className="section-top">
          <h2>GLM-5.4 reasoning <ApplyTag when="now" /></h2>
          {(policySaving || policySaved) && <span className="subtle" role="status">{policySaving ? 'Saving…' : 'Saved'}</span>}
        </div>
        <p className="subtle">These controls affect GLM-5.4 only. Reasoning stays enabled. Both guidance switches are independent and default to off.</p>
        <Toggle checked={!!policy.enabled} onChange={enabled => void update({ enabled })} label="Enable reasoning controls" detail="Apply the effort ceiling and thinking-history policy below. Disabled client reasoning maps to Low while these controls are enabled." />
        <div className="form-grid" style={{ marginTop: 14 }}>
          <Field label="Maximum reasoning effort" hint="Caps client requests without raising lower effort. Unspecified requests use High, limited by this ceiling.">
            <Select value={policy.maxEffort} disabled={!policy.enabled} onChange={maxEffort => void update({ maxEffort: maxEffort as 'low' | 'high' | 'max' })}><option value="low">Low</option><option value="high">High</option><option value="max">Max</option></Select>
          </Field>
          <Field label="Thinking history" hint="Follow client keeps the caller's explicit value or the provider default. Clearing may reduce continuity and cache reuse.">
            <Select value={policy.thinkingHistory} disabled={!policy.enabled} onChange={thinkingHistory => void update({ thinkingHistory: thinkingHistory as 'follow_client' | 'clear' | 'preserve' })}><option value="follow_client">Follow client</option><option value="clear">Clear previous thinking</option><option value="preserve">Preserve previous thinking</option></Select>
          </Field>
        </div>
      </section>
      <section className="section-block form-section">
        <div className="section-top">
          <h2>Optional guidance <ApplyTag when="now" /></h2>
        </div>
        <Toggle checked={!!policy.discussBeforeDiverging} onChange={discussBeforeDiverging => void update({ discussBeforeDiverging })} label="Discuss before diverging" detail="Adds guidance to resolve scope or architecture ambiguity before choosing a different approach. Advisory, not an enforced workflow." />
        <details className="disclosure zai-preview"><summary>Preview discussion guidance</summary><pre className="code-block">{DISCUSS_BEFORE_DIVERGING}</pre></details>
        <Toggle checked={!!policy.executionPacing} onChange={executionPacing => void update({ executionPacing })} label="Execution pacing" detail="Encourages acting once evidence is sufficient and reusing settled facts. No hard timer, tool limit, or guaranteed speedup." />
        <details className="disclosure zai-preview"><summary>Preview execution pacing guidance</summary><pre className="code-block">{EXECUTION_PACING}</pre></details>
      </section>
      <section className="section-block form-section">
        <h2>Pool rotation &amp; pacing <ApplyTag when="save" /></h2>
        <p className="subtle">Controls how pooled Z.ai requests space sends, rotate accounts on errors, and refresh credentials.</p>
        <div className="form-grid three">
          <Field label="Max concurrent per account" hint="0 = unlimited (default 4)">
            <input type="number" required min={0} max={64} step={1} value={pool.maxInFlightPerAccount} onChange={e => updatePool({ maxInFlightPerAccount: e.target.value })} />
          </Field>
          <Field label="Accounts tried per request" hint="Failover limit across pool (1–20)">
            <input type="number" required min={1} max={20} step={1} value={pool.maxAttempts} onChange={e => updatePool({ maxAttempts: e.target.value })} />
          </Field>
          <Field label="Error cooldown (sec)" hint="Rest after transient error (0–3600)">
            <input type="number" required min={0} max={3600} step={1} value={pool.cooldownSec} onChange={e => updatePool({ cooldownSec: e.target.value })} />
          </Field>
          <Field label="Blocked model cooldown (sec)" hint="Pause for 405/3012 model park (10–86400)">
            <input type="number" required min={10} max={86400} step={1} value={pool.blockedModelCooldownSec} onChange={e => updatePool({ blockedModelCooldownSec: e.target.value })} />
          </Field>
          <Field label="Quota poll interval (sec)" hint="Background balance refresh (10–3600)">
            <input type="number" required min={10} max={3600} step={1} value={pool.balancePollSec} onChange={e => updatePool({ balancePollSec: e.target.value })} />
          </Field>
          <Field label="Min / Max pacing gap (ms)" hint="Random spacing window between pooled sends">
            <div className="inline-form">
              <input type="number" required={!!pool.pacing.enabled} min={0} max={10000} step={1} aria-label="Minimum pacing gap ms" value={pool.pacing.minGapMs} disabled={!pool.pacing.enabled} onChange={e => updatePool({ pacing: { ...pool.pacing, minGapMs: e.target.value } })} />
              <input type="number" required={!!pool.pacing.enabled} min={0} max={10000} step={1} aria-label="Maximum pacing gap ms" value={pool.pacing.maxGapMs} disabled={!pool.pacing.enabled} onChange={e => updatePool({ pacing: { ...pool.pacing, maxGapMs: e.target.value } })} />
            </div>
          </Field>
        </div>
        <Toggle checked={!!pool.pacing.enabled} onChange={enabled => updatePool({ pacing: { ...pool.pacing, enabled } })} label="Space out pooled requests" detail="Reserves separate send times outside the shared lock so bursts stay spaced." />
        <Toggle checked={!!pool.allowTokenRefresh} onChange={allowTokenRefresh => updatePool({ allowTokenRefresh })} label="Renew tokens automatically" detail="Refreshes WorkOS grants in the background before expiry and on 401." />
      </section>
      <section className="section-block form-section">
        <h2>Upstream reads <ApplyTag when="save" /></h2>
        <Field label="Idle read timeout (milliseconds)" hint="Default: 120000 (120 seconds). Resets for each upstream read; it does not limit the total answer duration. The gateway's own request timeout remains separate.">
          <input type="number" inputMode="numeric" min="1" max="600000" step="1" value={timeout} onChange={event => { setTimeout(event.target.value); setPoolDirty(true); setSaved(false); }} required />
        </Field>
      </section>
      <div className="form-actions left">{poolDirty && <span className="apply-tag dirty" role="status">Unsaved changes</span>}<Button variant="primary" type="submit">{busy ? 'Saving...' : 'Save inference settings'}</Button><ApplyTag when="save" />{saved && <span className="green" role="status">Settings saved. Applies to new requests.</span>}</div>
    </fieldset>
  </form>;
}
