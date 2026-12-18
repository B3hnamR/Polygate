import { useState } from 'react';
import {
  AlertCircle,
  Copy,
  ExternalLink,
  Image,
  Loader2,
  Play,
  RefreshCw,
  Search,
  Sparkles,
} from 'lucide-react';
import { BASE, api } from '../../api';
import { Badge, Button, Empty, Field, Select, when } from '../../ui';
import type { FreebuffDataResponse } from './accounts';
import type { Notice } from '../../panels';

type ToolName =
  | 'web-search'
  | 'web-fetch'
  | 'docs-search'
  | 'generate-image'
  | 'title'
  | 'quick-status'
  | 'streak'
  | 'cloud-turns'
  | 'me';

const TOOL_LABELS: Array<{ id: ToolName; label: string; hint: string }> = [
  { id: 'web-search', label: 'Web Search', hint: 'POST /api/v1/web-search (1-shot query)' },
  { id: 'web-fetch', label: 'Web Fetch', hint: 'POST /api/v1/web-fetch (extract readable page content)' },
  { id: 'docs-search', label: 'Docs Search', hint: 'POST /api/v1/docs-search (Context7 documentation lookup)' },
  { id: 'generate-image', label: 'Generate Image', hint: 'POST /api/v1/generate-image (polls job automatically)' },
  { id: 'title', label: 'Chat Title', hint: 'POST /api/v1/freebuff/title (free service-account titler)' },
  { id: 'quick-status', label: 'Quick Status', hint: 'POST /api/v1/cloud/quick-status (1-line turn preview)' },
  { id: 'streak', label: 'Streak Check', hint: 'GET /api/v1/freebuff/streak' },
  { id: 'cloud-turns', label: 'Cloud Turns Eligibility', hint: 'POST /api/v1/freebuff/cloud-turns' },
  { id: 'me', label: 'Account Profile', hint: 'GET /api/v1/me?fields=id,email,discord_id' },
];

export function FreebuffToolsTab({
  data,
  onData,
  notice,
}: {
  data: FreebuffDataResponse;
  onData: (next: FreebuffDataResponse) => void;
  notice: Notice;
}) {
  const patAccounts = data.accounts.filter(a => a.kind === 'bearer');
  const [accountId, setAccountId] = useState(patAccounts[0]?.id || '');
  const [tool, setTool] = useState<ToolName>('web-search');

  const [query, setQuery] = useState('');
  const [fetchUrl, setFetchUrl] = useState('');
  const [libraryTitle, setLibraryTitle] = useState('');
  const [topic, setTopic] = useState('');
  const [imagePrompt, setImagePrompt] = useState('');
  const [aspectRatio, setAspectRatio] = useState('1:1');
  const [titlePrompt, setTitlePrompt] = useState('');
  const [quickModel, setQuickModel] = useState('deepseek/deepseek-v4-flash');

  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [toolResult, setToolResult] = useState<any>(null);

  const [proposalInput, setProposalInput] = useState('');
  const [proposalMode, setProposalMode] = useState<'workspace' | 'repo'>('repo');
  const [proposalResult, setProposalResult] = useState<any>(null);

  const chosenAccountId = patAccounts.some(a => a.id === accountId)
    ? accountId
    : patAccounts[0]?.id || '';

  const toolMeta = TOOL_LABELS.find(t => t.id === tool)!;

  const missingRequiredInput =
    (tool === 'web-search' && !query.trim()) ||
    (tool === 'web-fetch' && !fetchUrl.trim()) ||
    (tool === 'docs-search' && !libraryTitle.trim()) ||
    (tool === 'generate-image' && !imagePrompt.trim()) ||
    ((tool === 'title' || tool === 'quick-status') && !titlePrompt.trim());

  async function runTool(e: React.FormEvent) {
    e.preventDefault();
    if (missingRequiredInput) return;
    setBusy('tool');
    setError('');
    try {
      let input: Record<string, any> = {};
      if (tool === 'web-search') input = { query };
      else if (tool === 'web-fetch') input = { url: fetchUrl };
      else if (tool === 'docs-search') input = { libraryTitle, ...(topic ? { topic } : {}) };
      else if (tool === 'generate-image') input = { prompt: imagePrompt, aspectRatio };
      else if (tool === 'title') input = { prompt: titlePrompt };
      else if (tool === 'quick-status') input = { prompt: titlePrompt, model: quickModel };

      const res = await api('/admin/freebuff/tools/run', {
        id: chosenAccountId || undefined,
        tool,
        input,
      });
      if (res?.accounts) onData(res as FreebuffDataResponse);
      setToolResult(res?.result ?? res);
      notice(`Executed ${toolMeta.label}`);
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function fetchPolicy() {
    setBusy('policy');
    setError('');
    try {
      const res = await api('/admin/freebuff/ads/policy', { id: chosenAccountId || undefined });
      if (res?.accounts) onData(res as FreebuffDataResponse);
      notice('Fetched /api/v1/ads/policy');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function refreshAd() {
    if (!chosenAccountId) return;
    setBusy('ad');
    setError('');
    try {
      const res = await api('/admin/freebuff/ad-refresh', { id: chosenAccountId });
      if (res?.accounts) onData(res as FreebuffDataResponse);
      notice(res?.ok ? 'Ad impression confirmed' : 'No ad returned by auction');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  async function lookupProposals(e: React.FormEvent) {
    e.preventDefault();
    if (!proposalInput.trim()) return;
    setBusy('proposals');
    setError('');
    try {
      const res = await api('/admin/freebuff/proposals', {
        id: chosenAccountId || undefined,
        [proposalMode]: proposalInput.trim(),
      });
      if (res?.accounts) onData(res as FreebuffDataResponse);
      setProposalResult(res?.result ?? res);
      notice('Checked sponsored proposals');
    } catch (err: any) {
      setError(err.message || String(err));
    } finally {
      setBusy('');
    }
  }

  const origin = `${location.origin}${BASE}`;
  const gatewayEndpoints = [
    `${origin}/v1/freebuff/tools/web-search`,
    `${origin}/v1/freebuff/tools/web-fetch`,
    `${origin}/v1/freebuff/tools/docs-search`,
    `${origin}/v1/freebuff/tools/generate-image`,
    `${origin}/v1/freebuff/title`,
    `${origin}/v1/freebuff/quick-status`,
  ];

  return (
    <div className="zai-box">
      {error && (
        <div className="dialog-note error" role="alert" style={{ marginBottom: 14 }}>
          <AlertCircle size={15} />
          <p>{error}</p>
        </div>
      )}

      {patAccounts.length === 0 ? (
        <Empty icon={Sparkles} title="No Bearer PAT account available">
          Sign in with Freebuff or add a Bearer PAT in the Accounts tab to run Freebuff hosted tools and query ad policy or proposals.
        </Empty>
      ) : (
        <>
          <form onSubmit={e => void runTool(e)} style={{ marginBottom: 18 }}>
            <section className="section-block form-section">
              <div className="section-top" style={{ padding: 0, marginBottom: 12 }}>
                <h2>Hosted Tools &amp; Helpers Playground</h2>
                <Badge state="available">{tool}</Badge>
              </div>
              <p className="subtle">{toolMeta.hint}</p>

              <div className="form-grid" style={{ marginTop: 12 }}>
                <Field label="Bearer PAT Account">
                  <Select value={chosenAccountId} onChange={setAccountId}>
                    {patAccounts.map(a => (
                      <option key={a.id} value={a.id}>
                        {a.name} ({a.email || a.tokenHint})
                      </option>
                    ))}
                  </Select>
                </Field>
                <Field label="Tool / Endpoint">
                  <Select
                    value={tool}
                    onChange={v => {
                      setTool(v as ToolName);
                      setToolResult(null);
                    }}
                  >
                    {TOOL_LABELS.map(t => (
                      <option key={t.id} value={t.id}>
                        {t.label}
                      </option>
                    ))}
                  </Select>
                </Field>
              </div>

              {tool === 'web-search' && (
                <Field label="Search Query">
                  <input
                    required
                    value={query}
                    onChange={e => setQuery(e.target.value)}
                    placeholder="latest TypeScript Bun 1.4 release notes"
                  />
                </Field>
              )}

              {tool === 'web-fetch' && (
                <Field label="URL to Fetch">
                  <input
                    type="url"
                    required
                    value={fetchUrl}
                    onChange={e => setFetchUrl(e.target.value)}
                    placeholder="https://freebuff.com/docs"
                  />
                </Field>
              )}

              {tool === 'docs-search' && (
                <div className="form-grid">
                  <Field label="Library Name / Title">
                    <input
                      required
                      value={libraryTitle}
                      onChange={e => setLibraryTitle(e.target.value)}
                      placeholder="react / zod / hono"
                    />
                  </Field>
                  <Field label="Topic (optional)">
                    <input
                      value={topic}
                      onChange={e => setTopic(e.target.value)}
                      placeholder="hooks, streaming, validation"
                    />
                  </Field>
                </div>
              )}

              {tool === 'generate-image' && (
                <div className="form-grid">
                  <Field label="Image Prompt">
                    <input
                      required
                      value={imagePrompt}
                      onChange={e => setImagePrompt(e.target.value)}
                      placeholder="Clean isometric diagram of a cloud gateway"
                    />
                  </Field>
                  <Field label="Aspect Ratio">
                    <Select value={aspectRatio} onChange={setAspectRatio}>
                      <option value="1:1">1:1 (Square)</option>
                      <option value="16:9">16:9 (Landscape)</option>
                      <option value="9:16">9:16 (Portrait)</option>
                    </Select>
                  </Field>
                </div>
              )}

              {(tool === 'title' || tool === 'quick-status') && (
                <div className="form-grid">
                  <Field label="User Prompt">
                    <input
                      required
                      value={titlePrompt}
                      onChange={e => setTitlePrompt(e.target.value)}
                      placeholder="Refactor authentication middleware to support key rotation"
                    />
                  </Field>
                  {tool === 'quick-status' && (
                    <Field label="Model">
                      <input value={quickModel} onChange={e => setQuickModel(e.target.value)} />
                    </Field>
                  )}
                </div>
              )}

              <div className="form-actions left" style={{ marginTop: 12 }}>
                <Button variant="primary" type="submit" disabled={!!busy || missingRequiredInput}>
                  {busy === 'tool' ? <Loader2 size={14} className="spin" /> : <Play size={14} />} Run{' '}
                  {toolMeta.label}
                </Button>
              </div>

              {toolResult !== null && (
                <div style={{ marginTop: 14 }}>
                  <div className="fb-chip-row" style={{ justifyContent: 'space-between', marginBottom: 6 }}>
                    <strong style={{ fontSize: 'var(--fs-sm)' }}>Result</strong>
                    <Button
                      onClick={() => {
                        void navigator.clipboard.writeText(JSON.stringify(toolResult, null, 2)).then(
                          () => notice('Result copied'),
                          () => notice('Clipboard unavailable', 'error'),
                        );
                      }}
                    >
                      <Copy size={13} /> Copy JSON
                    </Button>
                  </div>
                  {typeof toolResult?.url === 'string' && toolResult.url && (
                    <div className="fb-chip-row" style={{ marginBottom: 8 }}>
                      <a
                        className="button"
                        href={toolResult.url}
                        target="_blank"
                        rel="noreferrer noopener"
                      >
                        <Image size={14} /> <ExternalLink size={14} /> Open Generated Image
                      </a>
                      {toolResult.url.startsWith('data:') && (
                        <img
                          src={toolResult.url}
                          alt="Generated preview"
                          style={{ maxWidth: 260, borderRadius: 6, border: '1px solid var(--line)' }}
                        />
                      )}
                    </div>
                  )}
                  <pre className="fb-tool-output">
                    {typeof toolResult === 'string' ? toolResult : JSON.stringify(toolResult, null, 2)}
                  </pre>
                </div>
              )}
            </section>
          </form>

          <section className="section-block form-section" style={{ marginBottom: 18 }}>
            <div className="section-top" style={{ padding: 0, marginBottom: 12 }}>
              <h2>Ads Policy &amp; Sponsored Proposals</h2>
              <Badge state={data.ads.lastError ? 'unavailable' : 'neutral'}>
                {data.ads.impressionsConfirmed} confirmed
              </Badge>
            </div>
            <div className="pool-kpi-grid cols-3" style={{ marginBottom: 12 }}>
              <div className="pool-kpi">
                <span className="pool-kpi-label">Ad Requests</span>
                <strong className="pool-kpi-value">{data.ads.requests}</strong>
              </div>
              <div className="pool-kpi">
                <span className="pool-kpi-label">Impressions Confirmed</span>
                <strong className="pool-kpi-value good">{data.ads.impressionsConfirmed}</strong>
              </div>
              <div className="pool-kpi">
                <span className="pool-kpi-label">Cached Policy</span>
                <strong className="pool-kpi-value compact">
                  {data.ads.lastPolicyAt ? when(data.ads.lastPolicyAt) : 'Not fetched'}
                </strong>
              </div>
            </div>

            {data.ads.lastError && (
              <div className="dialog-note error" style={{ marginBottom: 12 }}>
                <AlertCircle size={15} />
                <p>{data.ads.lastError}</p>
              </div>
            )}

            <div className="fb-chip-row" style={{ marginBottom: 14 }}>
              <Button disabled={!!busy} onClick={() => void fetchPolicy()}>
                {busy === 'policy' ? <Loader2 size={14} className="spin" /> : <RefreshCw size={14} />} Fetch Policy
              </Button>
              <Button disabled={!!busy || !chosenAccountId} onClick={() => void refreshAd()}>
                {busy === 'ad' ? <Loader2 size={14} className="spin" /> : <Sparkles size={14} />} Refresh Ad
              </Button>
            </div>

            {data.ads.policy && (
              <pre className="fb-tool-output" style={{ marginBottom: 14 }}>
                {JSON.stringify(data.ads.policy, null, 2)}
              </pre>
            )}

            <form onSubmit={e => void lookupProposals(e)}>
              <div className="form-grid">
                <Field label="Proposal Scope">
                  <Select value={proposalMode} onChange={v => setProposalMode(v as 'workspace' | 'repo')}>
                    <option value="repo">Repository Key / URL</option>
                    <option value="workspace">Workspace ID</option>
                  </Select>
                </Field>
                <Field label={proposalMode === 'repo' ? 'Repository Identifier' : 'Workspace ID'}>
                  <input
                    value={proposalInput}
                    onChange={e => setProposalInput(e.target.value)}
                    placeholder={proposalMode === 'repo' ? 'github.com/owner/repo' : 'workspace-id'}
                  />
                </Field>
              </div>
              <div className="form-actions left">
                <Button disabled={!!busy || !proposalInput.trim()} type="submit">
                  {busy === 'proposals' ? <Loader2 size={14} className="spin" /> : <Search size={14} />} Check Proposals
                </Button>
              </div>
            </form>
            {proposalResult !== null && (
              <pre className="fb-tool-output" style={{ marginTop: 12 }}>
                {JSON.stringify(proposalResult, null, 2)}
              </pre>
            )}
          </section>

          <section className="section-block form-section">
            <h2>Gateway API Endpoints</h2>
            <p className="subtle">
              Call these routes through PolyGate with any client API key (uses an enabled Freebuff Bearer PAT from your pool):
            </p>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              {gatewayEndpoints.map(ep => (
                <button
                  key={ep}
                  type="button"
                  className="copy-value"
                  onClick={() => {
                    void navigator.clipboard.writeText(ep).then(
                      () => notice('Copied endpoint URL'),
                      () => notice('Clipboard unavailable', 'error'),
                    );
                  }}
                >
                  <code>POST {ep}</code>
                  <Copy size={14} />
                </button>
              ))}
            </div>
          </section>
        </>
      )}
    </div>
  );
}
