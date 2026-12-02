import type { Snapshot } from './ui';
import { usePoll } from './ui';

type AvailInfo = { ready?: number; total?: number };

export function ProviderPills({
  data,
  activePage,
  onSelect,
}: {
  data: Snapshot | null;
  activePage: string;
  onSelect: (page: 'Providers' | 'Models' | 'Auto Generate' | 'Requests') => void;
}) {
  const { data: zaiAvail } = usePoll<AvailInfo>('/admin/zai/availability', 6000, !!data);
  if (!data) return null;

  const providers = data.settings.providers || [];
  const zaiProvider = providers.find(p => p.kind === 'zai');
  const kiloProvider = providers.find(p => p.kind === 'kilo');
  const customProviders = providers.filter(p => p.enabled && p.kind !== 'free' && p.kind !== 'kilo' && p.kind !== 'zai');

  const zaiModelsCount = zaiProvider ? data.models.filter(m => m.providerId === zaiProvider.id).length : 0;
  const zaiCount = zaiAvail?.ready ?? zaiAvail?.total ?? zaiModelsCount;
  const kiloModelsCount = kiloProvider && kiloProvider.enabled
    ? Math.max(1, data.models.filter(m => m.providerId === kiloProvider.id).length)
    : 0;
  const customCount = customProviders.length;

  const onZai = activePage === 'Providers' || activePage === 'Auto Generate' || activePage === 'Manual signup' || activePage === 'Email setup' || activePage === 'Batch claims';
  const onKilo = activePage === 'Models';

  return (
    <div className="provider-pills" role="group" aria-label="Active upstream pools">
      <button
        type="button"
        className={`provider-pill ${onZai ? 'on' : ''}`}
        title="Open Z.ai Pool accounts & routing"
        onClick={() => onSelect('Providers')}
      >
        <i className={`pill-dot ${zaiProvider?.enabled ? 'emerald' : 'muted'}`} />
        <span>Z.ai Pool</span>
        <span className="pill-count">{zaiCount}</span>
      </button>
      <button
        type="button"
        className={`provider-pill ${onKilo ? 'on' : ''}`}
        title="Open Kilo Free models"
        onClick={() => onSelect('Models')}
      >
        <i className={`pill-dot ${kiloProvider?.enabled ? 'blue' : 'muted'}`} />
        <span>Kilo Free</span>
        <span className="pill-count">{kiloModelsCount}</span>
      </button>
      <button
        type="button"
        className={`provider-pill ${activePage === 'Providers' && customCount > 0 ? 'on' : ''}`}
        title="Open Custom OpenAI / Anthropic compatible providers"
        onClick={() => onSelect('Providers')}
      >
        <i className={`pill-dot ${customCount > 0 ? 'amber' : 'muted'}`} />
        <span>Custom</span>
        <span className="pill-count">{customCount}</span>
      </button>
    </div>
  );
}
