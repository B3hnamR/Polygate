import { useEffect, useState } from 'react';
import { api } from './api';
import { ApplyTag, Button, Field, Select, Toggle } from './ui';
import { DEFAULT_GLM54_REASONING, DISCUSS_BEFORE_DIVERGING, EXECUTION_PACING, type Glm54ReasoningPolicy } from '../backend/zai-reasoning';

export function ZaiReasoningSettings() {
  const [policy, setPolicy] = useState<Glm54ReasoningPolicy>({ ...DEFAULT_GLM54_REASONING });
  const [timeout, setTimeout] = useState('120000');
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);

  async function load() {
    setError('');
    try {
      const data = await api('/admin/zai');
      setPolicy({ ...DEFAULT_GLM54_REASONING, ...data.settings?.glm54Reasoning });
      setTimeout(String(data.settings?.upstreamReadTimeoutMs ?? 120000));
      setLoaded(true);
    } catch (error: any) { setError(error.message); }
  }
  useEffect(() => { void load(); }, []);
  function update(change: Partial<Glm54ReasoningPolicy>) { setPolicy({ ...policy, ...change }); setSaved(false); }
  async function save(event: React.FormEvent) {
    event.preventDefault();
    const upstreamReadTimeoutMs = Number(timeout);
    if (!Number.isSafeInteger(upstreamReadTimeoutMs) || upstreamReadTimeoutMs < 1 || upstreamReadTimeoutMs > 600000) { setError('Read timeout must be a whole number between 1 and 600000 milliseconds.'); return; }
    setBusy(true); setError(''); setSaved(false);
    try { await api('/admin/zai/settings', { glm54Reasoning: policy, upstreamReadTimeoutMs }); setSaved(true); }
    catch (error: any) { setError(error.message); }
    finally { setBusy(false); }
  }

  return <form onSubmit={event => void save(event)}>
    {error && <p className="dialog-note error" role="alert">{error}</p>}
    {!loaded && <Button onClick={() => void load()}>Reload settings</Button>}
    <fieldset disabled={!loaded || busy}>
      <section className="section-block">
        <h2>GLM-5.4 reasoning</h2>
        <p className="subtle">These controls affect GLM-5.4 only. Reasoning stays enabled. Both guidance switches are independent and default to off.</p>
        <Toggle checked={!!policy.enabled} onChange={enabled => update({ enabled })} label="Enable reasoning controls" detail="Apply the effort ceiling and thinking-history policy below. Disabled client reasoning maps to Low while these controls are enabled." />
        <Field label="Maximum reasoning effort" hint="Caps client requests without raising lower effort. Unspecified requests use High, limited by this ceiling.">
          <Select value={policy.maxEffort} disabled={!policy.enabled} onChange={maxEffort => update({ maxEffort: maxEffort as 'low' | 'high' | 'max' })}><option value="low">Low</option><option value="high">High</option><option value="max">Max</option></Select>
        </Field>
        <Field label="Thinking history" hint="Follow client keeps the caller's explicit value or the provider default. Clearing may reduce continuity and cache reuse.">
          <Select value={policy.thinkingHistory} disabled={!policy.enabled} onChange={thinkingHistory => update({ thinkingHistory: thinkingHistory as 'follow_client' | 'clear' | 'preserve' })}><option value="follow_client">Follow client</option><option value="clear">Clear previous thinking</option><option value="preserve">Preserve previous thinking</option></Select>
        </Field>
      </section>
      <section className="section-block">
        <h2>Optional guidance</h2>
        <Toggle checked={!!policy.discussBeforeDiverging} onChange={discussBeforeDiverging => update({ discussBeforeDiverging })} label="Discuss before diverging" detail="Adds guidance to resolve scope or architecture ambiguity before choosing a different approach. Advisory, not an enforced workflow." />
        <details><summary>Preview discussion guidance</summary><pre style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{DISCUSS_BEFORE_DIVERGING}</pre></details>
        <Toggle checked={!!policy.executionPacing} onChange={executionPacing => update({ executionPacing })} label="Execution pacing" detail="Encourages acting once evidence is sufficient and reusing settled facts. No hard timer, tool limit, or guaranteed speedup." />
        <details><summary>Preview execution pacing guidance</summary><pre style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{EXECUTION_PACING}</pre></details>
      </section>
      <section className="section-block">
        <h2>Upstream reads</h2>
        <Field label="Idle read timeout (milliseconds)" hint="Default: 120000 (120 seconds). Resets for each upstream read; it does not limit the total answer duration. The gateway's own request timeout remains separate.">
          <input type="number" inputMode="numeric" min="1" max="600000" step="1" value={timeout} onChange={event => { setTimeout(event.target.value); setSaved(false); }} required />
        </Field>
      </section>
      <div className="row-actions"><Button variant="primary" type="submit">{busy ? 'Saving...' : 'Save inference settings'}</Button><ApplyTag when="save" />{saved && <span role="status">Settings saved. Applies to new requests.</span>}</div>
    </fieldset>
  </form>;
}
