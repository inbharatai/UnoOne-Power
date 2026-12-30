export const modes = ['local', 'cloud', 'hybrid'] as const;
export const providers = ['groq', 'openrouter', 'ollama_cloud', 'mistral', 'ollama', 'lmstudio', 'sarvam'] as const;

export type Permission = 'askfirst' | 'auto';
export type Profile = { provider: typeof providers[number]; model: string };
export type Rate = Profile & { configured: boolean; brief_micro: number; standard_micro: number; task_micro: number; expires: number };
type Policy = {
  assist_extended?: boolean;
  assist_workflows?: boolean;
  additional?: Profile[];
  permission?: Permission;
  mode: typeof modes[number];
  provider: typeof providers[number];
  model: string;
  authorized: boolean;
  limit_micro: number;
};
export type DirectLimits = { input_bytes:number; output_tokens:number; manual_input_tokens:number };
export function validLimits(d: DirectLimits) {
  return !!d && micro(d.input_bytes) && d.input_bytes > 0 && d.input_bytes <= 131072
    && micro(d.output_tokens) && d.output_tokens > 0 && d.output_tokens <= 0xffff_ffff
    && micro(d.manual_input_tokens) && d.manual_input_tokens <= 131072; // legacy readback only
}
export type BridgeView = Omit<Policy, 'limit_micro'> & {
  limit_micro?: number; // Compatibility only; never required for BYOK.
  setup_snapshot?: string;
  direct_limits?: DirectLimits | null;
  catalog?: Rate[];
  connected?: Profile['provider'][];
  native_setup?: boolean;
  configured: boolean;
  held_micro?: number;
  spent_micro?: number;
  dispatch_enabled: boolean;
  revision?: number;
  manual_unpriced_authorized?: boolean;
  auto_handoff?: boolean;
  tool_support?: boolean | null;
  manual_input_bytes_limit?: number;
  manual_input_token_limit?: number;
  manual_output_token_limit?: number;
  continuous_byok?: boolean;
  manual_request_limit?: number; // Only pre-upgrade backends advertise a finite grant.
  manual_requests_used?: number;
  manual_input_tokens_used?: number;
  manual_output_tokens_used?: number;
  manual_usage_unknown_requests?: number;
  manual_unsettled?: number;
  manual_uncertain_unacknowledged?: number;
  manual_unsettled_selected?: number;
  manual_uncertain_selected?: number;
};
export type Draft = Omit<Policy, 'limit_micro'> & { limit: string };
type ManualPolicy = {
  action: 'manual_unpriced';
  expected_revision: number;
  provider: Policy['provider'];
  model: string;
  authorized: boolean;
  input_bytes_limit: number;
  input_token_limit: number;
  output_token_limit: number;
  request_limit: number;
  acknowledge_uncertain: boolean;
};
export type Change = (Profile & {action:'use_in_chat';mode:'cloud'|'hybrid';listing_id:string;acknowledge_uncertain:boolean;auto_handoff?:true;tool_support?:boolean}) | { action: 'provider_defaults'; expected_revision:number } | { action:'cloud_limits'; expected_revision:number; limits:DirectLimits } | ({ action: 'configure' } & Policy) | { action: 'revoke'; provider: Policy['provider'] } | { action: 'connect'; provider: Profile['provider']; model?: string } | ManualPolicy;
type Invoke = (command: string, args: { request: Change | { action: 'view' }; expectedSnapshot?: string; reviewTicket?: string }) => Promise<unknown>;

function micro(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function profile(p: Profile) {
  return p && providers.includes(p.provider) && p.provider !== 'ollama' && p.provider !== 'lmstudio' && typeof p.model === 'string' && /^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$/.test(p.model) && !p.model.includes('..') && !p.model.includes('//') && !p.model.endsWith('/');
}
export function connection({ provider, model }: Profile): Change | null {
  const id = model.trim();
  if (!id && providers.includes(provider) && provider !== 'ollama' && provider !== 'lmstudio') {
    return {action:'connect', provider};
  }
  return profile({ provider, model: id }) ? { action: 'connect', provider, model: id } : null;
}
export function same(a: Profile, b: Profile) { return a.provider === b.provider && a.model === b.model; }
export async function readBridge(invoke: Invoke): Promise<BridgeView | null> {
  try {
    const v = await invoke('smartbridge_settings', { request: { action: 'view' } }) as BridgeView;
    if (v && modes.includes(v.mode) && providers.includes(v.provider) && typeof v.model === 'string'
      && (v.direct_limits == null || validLimits(v.direct_limits))
      && (v.permission === undefined || v.permission === 'askfirst' || v.permission === 'auto')
      && (v.spent_micro === undefined || micro(v.spent_micro))
      && (v.assist_workflows === undefined || typeof v.assist_workflows === 'boolean')
      && (v.assist_extended === undefined || typeof v.assist_extended === 'boolean')
      && (v.native_setup === undefined || typeof v.native_setup === 'boolean')
      && (v.continuous_byok === undefined || typeof v.continuous_byok === 'boolean')
      && (v.auto_handoff === undefined || typeof v.auto_handoff === 'boolean')
      && (v.manual_unpriced_authorized === undefined || typeof v.manual_unpriced_authorized === 'boolean')
      && [v.revision, v.manual_input_bytes_limit, v.manual_input_token_limit, v.manual_output_token_limit,
        v.manual_request_limit, v.manual_requests_used, v.manual_input_tokens_used, v.manual_output_tokens_used,
        v.manual_usage_unknown_requests, v.manual_uncertain_unacknowledged, v.manual_unsettled_selected, v.manual_uncertain_selected].every(x => x === undefined || micro(x))
      && (v.additional === undefined || (Array.isArray(v.additional) && v.additional.every(profile)))
      && (v.connected === undefined || (Array.isArray(v.connected) && v.connected.every(p => providers.includes(p))))
      && (v.catalog === undefined || (Array.isArray(v.catalog) && v.catalog.every(r => profile(r) && typeof r.configured === 'boolean' && [r.brief_micro,r.standard_micro,r.task_micro,r.expires].every(micro))))
      && (v.limit_micro === undefined || micro(v.limit_micro)) && (v.held_micro === undefined || micro(v.held_micro))
      && typeof v.authorized === 'boolean'
      && typeof v.configured === 'boolean' && typeof v.dispatch_enabled === 'boolean') return v;
  } catch { /* Older backends do not expose this optional command. */ }
  return null;
}

// One UI predicate shared by the Chat route chip and composer. It is a
// presentation check only. Native admission remains authoritative per turn.
export function bridgeDispatchAvailable(view: BridgeView | null): boolean {
  if (!view || view.mode === 'local' || !view.configured
      || (view.connected !== undefined && !view.connected.includes(view.provider))) return false;
  if (view.provider !== undefined && !['openrouter','ollama_cloud','sarvam'].includes(view.provider)) return false;
  if (view.manual_unpriced_authorized && !view.authorized && !view.dispatch_enabled && (view.permission ?? 'askfirst')==='askfirst') {
    return (view.manual_uncertain_selected ?? view.manual_uncertain_unacknowledged ?? 0) === 0 && (view.manual_unsettled_selected ?? view.manual_unsettled ?? 0) === 0;
  }
  return false; // Legacy dispatch flags cannot authorize a BYOK send.
}

export function editPolicy({ assist_extended, assist_workflows, additional, permission, mode, provider, model, authorized, limit_micro }: BridgeView): Draft {
  return { assist_extended, assist_workflows, additional, permission: permission ?? 'askfirst', mode, provider, model, authorized, limit: String(limit_micro ?? 0) };
}

export function configure({ assist_extended, assist_workflows, additional, permission, mode, provider, model, authorized, limit }: Draft): Change | null {
  const limit_micro = Number(limit);
  if ((permission !== undefined && permission !== 'auto' && permission !== 'askfirst') || limit_micro > 1_000_000_000 || !/^\d+$/.test(limit) || !micro(limit_micro) || (mode !== 'local' && !model.trim())) return null;
  if (mode !== 'local' && !profile({provider,model:model.trim()})) return null;
  const auto = permission === 'auto' && mode !== 'local';
  if (auto && additional && (!Array.isArray(additional) || additional.length > 15 || !additional.every(profile))) return null;
  return { action: 'configure',
    ...(mode==='hybrid' && authorized && assist_workflows===true ? {assist_workflows:true} : {}),
    ...(auto && mode==='hybrid' && assist_extended===true ? {assist_extended:true} : {}),
    ...(auto && additional?.length ? {additional:additional.map(({provider,model})=>({provider,model}))} : {}), ...(auto ? {permission} : {}), mode, provider, model: mode==='local'?'':model.trim(), authorized: mode!=='local' && authorized, limit_micro };
}

// Setup is bound to a single saved revision. Never authorize a different
// selection or a changed allowance returned by a concurrent settings write.
function matchesByok(v: BridgeView | null, before: BridgeView, request: Change) {
  if (!v || !micro(before.revision) || !micro(v.revision) || v.revision !== before.revision + 1
      || (request.action !== 'configure' && request.action !== 'manual_unpriced' && request.action !== 'use_in_chat')
      || !same(v, request) || !v.configured || !v.connected?.includes(request.provider)
      || v.mode !== (request.action === 'manual_unpriced' ? before.mode : request.mode)
      || v.limit_micro !== before.limit_micro
      || v.mode === 'local' || v.permission !== 'askfirst' || v.authorized || v.dispatch_enabled
      || v.assist_extended || v.assist_workflows || v.additional?.length
      || v.continuous_byok !== before.continuous_byok
      || v.manual_request_limit !== before.manual_request_limit) return false;
  if (request.action==='use_in_chat' && before.continuous_byok) {
    if (v.direct_limits?.input_bytes !== before.direct_limits?.input_bytes
        || v.direct_limits?.output_tokens !== before.direct_limits?.output_tokens
        || v.manual_input_bytes_limit !== (before.direct_limits?.input_bytes ?? 131072)
        || (before.direct_limits && v.manual_output_token_limit !== before.direct_limits.output_tokens)
        || !micro(v.manual_output_token_limit) || v.manual_input_token_limit !== 0) return false;
  } else if (v.manual_input_bytes_limit !== before.manual_input_bytes_limit
      || v.manual_input_token_limit !== before.manual_input_token_limit
      || v.manual_output_token_limit !== before.manual_output_token_limit) return false;
  if (request.action === 'use_in_chat') return v.manual_unpriced_authorized === true && (v.manual_uncertain_selected ?? 0) === 0 && (v.manual_unsettled_selected ?? 0) === 0
    && !!v.auto_handoff === !!request.auto_handoff && (!request.auto_handoff || v.mode === 'hybrid')
    && (v.tool_support ?? null) === (request.tool_support ?? null);
  return request.action === 'configure'
    ? !request.authorized && v.manual_unpriced_authorized === false
      && v.manual_uncertain_unacknowledged === before.manual_uncertain_unacknowledged
    : v.manual_unpriced_authorized === request.authorized;
}

export type SelectionProblem = {
  kind: 'refresh'|'reload'|'blocked'|'review';
  text: string;
  review?: { count: number; ticket: string };
};

// Native rejection strings are untrusted. Only display local fixed copy.
// A structured payload or any unrecognized error may follow a committed save.
export function selectionProblem(error: unknown): SelectionProblem {
  const raw = typeof error === 'string' ? error : error instanceof Error ? error.message : '';
  const match = raw.length < 96 && /^SB_REVIEW_REQUIRED:([1-9][0-9]{0,3}):([a-f0-9]{64})$/.exec(raw);
  if (match && match[0] === raw && Number(match[1]) <= 2048) {
    return {kind:'review',text:'Check the earlier requests for this model before continuing.',
      review:{count:Number(match[1]), ticket:match[2]}};
  }
  switch (raw) {
    case 'Model listing changed or expired. Refresh before selection.':
      return {kind:'refresh',text:'The model list changed or expired. Refresh models and check your choice.'};
    case 'Provider or Vault changed. Reload before authorizing.':
    case 'Refresh provider settings':
    case 'Provider or Vault changed; reload settings':
    case 'Vault session changed':
      return {kind:'reload',text:'Settings or the vault session changed. Reload saved settings and check the active model.'};
    case 'Vault locked':
    case 'Unlock UnoOne first':
      return {kind:'reload',text:'Unlock the vault and reload saved settings.'};
    case 'Provider state busy or unavailable; no state change':
      return {kind:'blocked',text:'Provider settings are busy or unavailable. Wait for the current operation to finish.'};
    case 'SB_TARGET_PENDING':
      return {kind:'blocked',text:'A request for this model is unfinished. Check Activity and provider usage before continuing.'};
    case 'SB_REVIEW_CHANGED':
      return {kind:'reload',text:'Request history changed. Reload saved settings and review this model again.'};
    case 'SB_EFFECT_PENDING':
      return {kind:'blocked',text:'An earlier action is unfinished. Check Activity and receipts before switching.'};
    case 'SB_KEY_MISSING':
      return {kind:'reload',text:'This provider has no saved connection. Reload settings and check the connection.'};
    case 'SB_INVALID_TARGET':
    case 'Choose a cloud provider and a valid model ID':
      return {kind:'refresh',text:'Choose an available cloud provider and a model from its current list.'};
    case 'No eligible model profile':
      return {kind:'blocked',text:'The selected model has no eligible profile in this build. Choose another model.'};
    case 'Check the selected model and its configured output restriction':
      return {kind:'blocked',text:'The selected model or output limit conflicts with the build profile. Check the request limits.'};
    case 'SB_READBACK':
      return {kind:'reload',text:'The save returned, but the active selection could not be verified. Reload saved settings before sending.'};
    default:
      return {kind:'reload',text:'The active selection is unknown. Reload saved settings before sending or switching again.'};
  }
}

export async function applyChange(invoke: Invoke, request: Change, before?: BridgeView, reviewTicket?: string) {
  if (request.action==='use_in_chat' && (!before || !request.listing_id || !['openrouter','ollama_cloud','sarvam'].includes(request.provider))) return null;
  if (before && !before.setup_snapshot) return null;
  const result = await invoke('smartbridge_settings', { request,
    ...(request.action === 'use_in_chat' && request.acknowledge_uncertain && reviewTicket ? {reviewTicket} : {}),
    ...(before ? {expectedSnapshot: before.setup_snapshot} : {}) }) as BridgeView | null;
  // Never infer activation, authorization or budget state from an accepted write.
  const saved = await readBridge(invoke);
  if (before && request.action !== 'connect' && (!result?.setup_snapshot || result.setup_snapshot !== saved?.setup_snapshot
      || result.setup_snapshot === before.setup_snapshot || !matchesByok(result, before, request) || !matchesByok(saved, before, request))) return null;
  if (!before && request.action === 'configure') {
    const requestedProfiles = request.additional ?? [];
    if (!saved || !result || !micro(result.revision) || saved.revision !== result.revision
      || !result.setup_snapshot || result.setup_snapshot !== saved.setup_snapshot
      || saved.mode !== request.mode || (saved.limit_micro !== request.limit_micro && !(request.mode === 'local' && saved.limit_micro === undefined))
      || saved.authorized !== request.authorized || saved.manual_unpriced_authorized
      || (saved.permission ?? 'askfirst') !== (request.permission ?? 'askfirst')
      || !!saved.assist_extended !== !!request.assist_extended
      || !!saved.assist_workflows !== !!request.assist_workflows
      || (saved.additional?.length ?? 0) !== requestedProfiles.length
      || requestedProfiles.some((item, i) => !saved.additional?.[i] || !same(item, saved.additional[i]))
      || (request.mode === 'local' ? saved.dispatch_enabled : !same(saved, request))) return null;
  }
  if (request.action==='provider_defaults' && (!saved || !result || result.revision!==request.expected_revision+1
    || result.revision!==saved.revision || !result.setup_snapshot || result.setup_snapshot!==saved.setup_snapshot
    || saved.direct_limits!==null || saved.manual_unpriced_authorized || saved.dispatch_enabled || saved.authorized)) return null;
  if (request.action === 'cloud_limits' && (!saved?.direct_limits || !result || !micro(result.revision)
    || result.revision !== request.expected_revision + 1 || result.revision !== saved.revision
    || saved.authorized || saved.manual_unpriced_authorized || saved.dispatch_enabled
    || saved.direct_limits.input_bytes !== request.limits.input_bytes
    || saved.direct_limits.output_tokens !== request.limits.output_tokens
    || saved.direct_limits.manual_input_tokens !== request.limits.manual_input_tokens)) return null;
  if (request.action === 'connect' && before && (!micro(before.revision) || !result?.setup_snapshot
    || result.revision !== before.revision + 1 || result.setup_snapshot === before.setup_snapshot
    || result.setup_snapshot !== saved?.setup_snapshot)) return null;
  if (request.action === 'connect' && (!saved || !result || !micro(result.revision)
    || saved.revision !== result.revision || saved.provider !== request.provider || saved.model !== (request.model ?? '') || !saved.configured
    || saved.authorized || saved.dispatch_enabled || saved.permission !== 'askfirst'
    || saved.manual_unpriced_authorized || saved.assist_extended || saved.assist_workflows
    || saved.additional?.length)) return null;
  return saved;
}

export function routeStatus({ mode, auto_handoff, manual_unpriced_authorized }: BridgeView) {
  if (mode === 'local') return 'Saved: Local only. Cloud inference is off.';
  if (manual_unpriced_authorized) {
    const status = mode === 'cloud'
      ? 'Cloud only · selected API/model is used for Chat. No local fallback.'
      : auto_handoff ? 'Hybrid · local first. Cloud handoff is on for verified capability or context limits; Harness actions stay on this device.'
      : 'Hybrid · cloud handoff is off. Chat uses the local route.';
    return status;
  }
  return mode === 'cloud'
    ? 'Cloud blocked — no inference. There is no local fallback.'
    : 'Saved: Hybrid · local first. Cloud dispatch is disabled.';
}

export function manualByokPolicy(view: BridgeView, authorize: boolean, acknowledged: boolean): ManualPolicy | null {
  if (view.revision === undefined || view.manual_unpriced_authorized === undefined
      || view.manual_input_bytes_limit === undefined || view.manual_input_token_limit === undefined
      || view.manual_output_token_limit === undefined || (!view.continuous_byok && view.manual_request_limit === undefined)) return null;
  if (authorize && (view.mode === 'local' || !view.configured || !profile(view)
      || ((view.manual_uncertain_selected ?? 0) > 0 && !acknowledged))) return null;
  return {
    action: 'manual_unpriced',
    expected_revision: view.revision,
    provider: view.provider,
    model: view.model,
    authorized: authorize,
    input_bytes_limit: view.manual_input_bytes_limit,
    input_token_limit: view.manual_input_token_limit,
    output_token_limit: view.manual_output_token_limit,
    request_limit: view.manual_request_limit ?? 0,
    acknowledge_uncertain: acknowledged,
  };
}

// Discovery supplies model IDs. The backend's verified catalog supplies pricing.
export type ModelChoice = Profile & { pricing: 'verified' | 'unknown' };

export function modelChoices(
  catalog: Rate[],
  discovered: Record<string, string[] | undefined>,
  nowSeconds = Math.floor(Date.now() / 1000),
  saved?: Profile,
): ModelChoice[] {
  const choices: ModelChoice[] = [];
  for (const row of catalog) {
    if (profile(row) && !choices.some(choice => same(choice, row))) {
      choices.push({ provider: row.provider, model: row.model, pricing: row.expires > nowSeconds ? 'verified' : 'unknown' });
    }
  }
  for (const provider of providers) {
    if (provider === 'ollama' || provider === 'lmstudio') continue;
    for (const model of discovered[provider] ?? []) {
      const candidate = { provider, model };
      if (profile(candidate) && !choices.some(choice => same(choice, candidate))) {
        choices.push({ ...candidate, pricing: 'unknown' });
      }
    }
  }
  if (saved && profile(saved) && !choices.some(choice => same(choice, saved))) {
    choices.push({ provider: saved.provider, model: saved.model, pricing: 'unknown' });
  }
  return choices;
}

export function selectModel(draft: Draft, choice: ModelChoice): Draft {
  return { ...draft, provider: choice.provider, model: choice.model, permission: 'askfirst',
    authorized: false, additional: [], assist_extended: false, assist_workflows: false };
}

// Unknown-rate profiles may be saved for selection, but never inherit authorization,
// Auto, workflow or secondary-provider permissions from a previously selected profile.
export function configureSelection(draft: Draft, hasVerifiedRate: boolean): Change | null {
  if (draft.mode === 'local' || hasVerifiedRate) return configure(draft);
  return configure({ ...draft, permission: 'askfirst', authorized: false, additional: [],
    assist_extended: false, assist_workflows: false });
}
