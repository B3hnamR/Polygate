import { transform, type ProviderBridge } from '../native-transform';

export type NativeToolPlanJson = {
  enabled: boolean;
  official_to_client: Record<string, { clientName: string; clientTool?: any }>;
  client_to_official: Record<string, { officialName: string; officialTool: any }>;
};

export type NativeClientCall = {
  id: string;
  name: string;
  args: Record<string, any>;
};

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function invalid(): Error {
  return Error('Invalid native Freebuff wire policy result.');
}

function assertPlan(raw: unknown): NativeToolPlanJson {
  if (
    !isPlainObject(raw) ||
    typeof raw.enabled !== 'boolean' ||
    !isPlainObject(raw.official_to_client) ||
    !isPlainObject(raw.client_to_official)
  ) {
    throw invalid();
  }
  return raw as NativeToolPlanJson;
}

export function buildToolPlanNative(clientTools: any[], bridge: ProviderBridge): NativeToolPlanJson {
  return assertPlan(transform({ op: 'build_plan', client_tools: clientTools }, bridge, invalid));
}

export function buildOfficialPromptNative(
  modelLabel: string | undefined,
  dateLabel: string,
  bridge: ProviderBridge,
): string {
  const result = transform(
    { op: 'build_prompt', model_label: modelLabel ?? null, date_label: dateLabel },
    bridge,
    invalid,
  );
  if (!isPlainObject(result) || typeof result.prompt !== 'string') throw invalid();
  return result.prompt;
}

export function prepareWirePayloadNative(
  body: Record<string, any>,
  modelLabel: string | undefined,
  dateLabel: string,
  bridge: ProviderBridge,
): { payload: Record<string, any>; toolPlan: NativeToolPlanJson } {
  const result = transform(
    { op: 'prepare_payload', body, model_label: modelLabel ?? null, date_label: dateLabel },
    bridge,
    invalid,
  );
  if (!isPlainObject(result) || !isPlainObject(result.payload)) throw invalid();
  return { payload: result.payload, toolPlan: assertPlan(result.tool_plan) };
}

export function translateOfficialCallNative(
  officialName: string,
  id: string,
  args: Record<string, any>,
  plan: NativeToolPlanJson,
  bridge: ProviderBridge,
): NativeClientCall[] {
  const result = transform(
    { op: 'translate_call', official_name: officialName, id, args, plan },
    bridge,
    invalid,
  );
  if (
    !isPlainObject(result) ||
    !Array.isArray(result.calls) ||
    result.calls.some(
      (c: unknown) =>
        !isPlainObject(c) ||
        typeof c.id !== 'string' ||
        typeof c.name !== 'string' ||
        !isPlainObject(c.args),
    )
  ) {
    throw invalid();
  }
  return result.calls as NativeClientCall[];
}
