import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  selectionProblem, validLimits, applyChange, configureSelection, connection as connectionChange, editPolicy, manualByokPolicy, modelChoices, modes, providers, readBridge, routeStatus, same, selectModel,
  type BridgeView, type Change, type Draft,
} from '../lib/smartbridge';

const names = { groq: 'Groq', openrouter: 'OpenRouter', ollama_cloud: 'Ollama Cloud', mistral: 'Mistral', ollama: 'Ollama', lmstudio: 'LM Studio', sarvam: 'Sarvam' };
const cloud = ['openrouter','ollama_cloud','sarvam'] as const;
// Same five-minute bound as native listed_now. Count from request start,
// not response delivery. A suspended tab must also check age on click.
const listLifetime = 300_000;
type Listing = { declared:Set<string>; provisioned:Set<string>; tools:Set<string>; images:Set<string>; partial:boolean; models:string[]; scope:string; listing:string; wall:number; started:number };
function remainingMs(row: Listing) {
  const elapsed = Date.now() - row.wall;
  return elapsed < 0 ? 0 : listLifetime - Math.max(elapsed, performance.now() - row.started);
}
const offered = (p: string) => cloud.some(id=>id===p);
function discoveryError(error: unknown) {
  const msg = error instanceof Error ? error.message : String(error);
  if (/rejected the saved key/i.test(msg)) return 'Key rejected. Check the key and model-list permission.';
  if (/rate.limit/i.test(msg)) return 'Rate limited. Refresh later.';
  if (/timed out/i.test(msg)) return 'Model listing timed out.';
  if (/vault|changed|session/i.test(msg)) return 'Settings changed. Reload before refreshing.';
  if (/unsupported model/i.test(msg)) return 'Unsupported or oversized model list.';
  return 'Could not refresh models. Check the connection.';
}
const tokenCount = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
  ? value.toLocaleString() : 'unavailable';
const invalidateGeneration = (generation: { current: number }) => { generation.current += 1; };

export function SmartBridgePanel({ openSetup = false }: { openSetup?: boolean } = {}) {
  const panel = useRef<HTMLDetailsElement>(null);
  const [saved, setSaved] = useState<BridgeView | null>(null);
  const [autoHandoff, setAutoHandoff] = useState(false);
  const [toolSupport, setToolSupport] = useState(false);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [limits, setLimits] = useState({input_bytes:131072, output_tokens:0, manual_input_tokens:0});
  const [filterText,setFilterText]=useState('');
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [uncertain, setUncertain] = useState(false);
  const [message, setMessage] = useState('');
  const [connectionProvider, setConnectionProvider] = useState<typeof providers[number]>();

  const [review, setReview] = useState<{key:string;count:number;ticket:string;checked:boolean} | null>(null);
  const activating = useRef(false);
  const [checking, setChecking] = useState<Record<string, boolean>>({});
  const generation = useRef(0);
  const displayedMode = useRef<BridgeView['mode'] | null>(null);
  const inFlight = useRef(new Set<string>());
  const [providerResults, setProviderResults] = useState<Record<string, Listing>>({});
  const [providerErrors, setProviderErrors] = useState<Record<string, string>>({});
  const hasSaved = saved !== null;

  useEffect(() => {
    if (!Object.keys(providerResults).length) return;
    const delay = Math.min(...Object.values(providerResults).map(remainingMs));
    const timer = setTimeout(() => {
      setProviderResults(rows => Object.fromEntries(Object.entries(rows).filter(([,r])=>remainingMs(r)>0)));
      setProviderErrors(errors => {
        const next = {...errors};
        for (const [p,r] of Object.entries(providerResults)) {
          if (remainingMs(r)<=0) next[p]='List expired. Refresh to select a model.';
        }
        return next;
      });
    },Math.max(0,Math.ceil(delay)));
    return () => clearTimeout(timer);
  },[providerResults]);

  function forgetList(provider: string) {
    setReview(null);
    setProviderResults(rows=>{const next={...rows};delete next[provider];return next;});
    setProviderErrors(errors=>({...errors,[provider]:''}));
  }
  function display(view: BridgeView) {
    const previousMode = displayedMode.current;
    displayedMode.current = view.mode;
    generation.current++;
    inFlight.current.clear();
    setChecking({}); setProviderResults({}); setProviderErrors({});
    setFilterText('');
    setSaved(view);
    setReview(null);
    setLimits({input_bytes:view.direct_limits?.input_bytes ?? 131072,
      output_tokens:view.direct_limits?.output_tokens ?? 0, manual_input_tokens:0});
    setAutoHandoff(view.mode==='hybrid' && !!view.auto_handoff);
    setToolSupport(view.tool_support === true);
    setDraft(editPolicy(view));
    setConnectionProvider(offered(view.provider) ? view.provider : 'openrouter');
    if (previousMode && previousMode !== view.mode) {
      window.dispatchEvent(new window.CustomEvent('unoone:smartbridge-mode-changed', { detail: { mode: view.mode } }));
    }

  }
  useEffect(() => {
    let active = true;
    void readBridge(invoke).then(view => {
      if (!active) return;
      if (view) display(view);
      setLoading(false);
    });
    return () => { active = false; invalidateGeneration(generation); };
  }, []);

  async function submit(change: Change) {
    if (change.action==='connect' || change.action==='revoke') forgetList(change.provider);
    setBusy(true);
    setMessage('');
    try {
      const view = await applyChange(invoke, change, change.action === 'connect' && saved ? saved : undefined);
      if (!view) throw new Error();
      display(view);
      if (change.action === 'connect') {
        setMessage('Connection saved locally. Inference not authorized.');
        await discover(change.provider, view);
        return;
      }
      setMessage(change.action === 'cloud_limits' ? 'Cloud limits saved. Select a mode and authorize again.'
        : change.action === 'provider_defaults' ? 'Custom limits removed. Select a model and authorize again.'
        : change.action === 'configure' ? 'Policy saved.'
        : change.action === 'manual_unpriced' ? 'API usage permission removed.' : 'Provider connection removed.');
    } catch {
      setUncertain(true);
      setMessage('Change not confirmed. Reopen Model Manager to check the saved policy.');
    } finally { setBusy(false); }
  }

  useEffect(() => {
    if (openSetup && panel.current) {
      panel.current.open = true;
      panel.current.scrollIntoView?.({ block: 'nearest' });
    }
  }, [openSetup, hasSaved]);

  if (!saved || !draft) return (
    <section aria-label="SmartBridge">
      <strong>SmartBridge</strong>
      <p role="status">{loading ? 'Loading provider settings…' : 'Provider settings could not be loaded. Confirm the Vault is unlocked, then reopen Models.'}</p>
    </section>
  );
  const nowSeconds = Math.floor(Date.now() / 1000);
  const currentList = (provider:string) => {
    const row = providerResults[provider];
    return row && row.scope===saved.setup_snapshot && !checking[provider] && !providerErrors[provider]
      && remainingMs(row)>0 ? row : undefined;
  };
  const listed = (row: {provider:string;model:string}) => offered(row.provider)
    && currentList(row.provider)?.models.includes(row.model);
  const connection = connectionProvider ?? saved.provider;
  const result = currentList(connection);
  // Catalog and saved policy are not evidence that the account listed an ID.
  const choices = modelChoices([], {[connection]:result?.models}, nowSeconds);
  const selectedChoice = choices.find(choice => same(choice, draft));
  const connectRequest = connectionChange({ provider: connection, model: '' });
  const connected = saved.connected?.includes(connection) ?? (connection === saved.provider && saved.configured);
  const request = draft.mode==='local' ? configureSelection(draft, false) : null;
  const byokAvailable = saved.manual_unpriced_authorized !== undefined;
  // Saved counts describe the previous selection. Only native can challenge
  // the proposed destination against the current receipt set.
  const reviewKey = JSON.stringify([saved.setup_snapshot, result?.listing,
    draft.provider, draft.model, draft.mode, draft.mode === 'hybrid' && autoHandoff, toolSupport]);
  const targetReview = result && selectedChoice && draft.mode !== 'local' && review?.key === reviewKey ? review : null;
  const chosenKeyReady = saved.connected?.includes(draft.provider) ?? (saved.provider === draft.provider && saved.configured);
  async function refresh() {
    setBusy(true);
    setProviderResults({});
    const view = await readBridge(invoke);
    if (view) {display(view);setMessage('Saved settings reloaded.');}
    else setMessage('Unable to confirm settings. Check vault access.');
    setUncertain(!view);setBusy(false);
  }
  function sync(view: BridgeView, explicitSetup = false) {
    if (view.mode === 'local' && !explicitSetup) return;
    if (uncertain && view === saved) return;
    const p = connectionProvider ?? view.provider;
    if (offered(p) && view.connected?.includes(p) && (!currentList(p) || view.setup_snapshot!==saved?.setup_snapshot)) {
      void discover(p, view);
    }
  }
  async function discover(provider: typeof providers[number], view: BridgeView) {
    if ((!offered(provider) && provider!=='ollama') || inFlight.current.has(provider)) return;
    const ticket=generation.current;
    const wall=Date.now(), started=performance.now();
    inFlight.current.add(provider);
    setChecking(c=>({...c,[provider]:true}));
    forgetList(provider);
    if (view === saved) setMessage('');
    try {
      if (!view.setup_snapshot) throw Error('Settings changed');
      const r = await invoke('smartbridge_discover',{provider,expectedSnapshot:view.setup_snapshot}) as {
        provider:string;reachable:boolean;models:unknown;local_tags:boolean;setup_snapshot:string;listing_id:string;
        declared_text?:unknown; provisioned?:unknown; declared_tools?:unknown; image_output?:unknown; partial?:unknown };
      if (ticket!==generation.current) return;
      if (!r || r.setup_snapshot!==view.setup_snapshot || typeof r.listing_id!=='string' || !r.listing_id) throw Error('Settings changed');
      if (r.provider!==provider || r.reachable!==true || r.local_tags!==(provider==='ollama')
        || !Array.isArray(r.models)) {
        throw Error('Unsupported model list');
      }
      const models = [...new Set((r.models as unknown[]).filter((m): m is string => typeof m==='string'
        && /^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$/.test(m) && !m.includes('..') && !m.includes('//') && !m.endsWith('/')))].slice(0, 500);
      const ids=new Set(models);
      if ((r.partial!==undefined && typeof r.partial!=='boolean') || (r.declared_text!==undefined &&
          (!Array.isArray(r.declared_text) || !r.declared_text.every(id=>typeof id==='string' && ids.has(id))))) throw Error('Unsupported model list');
      // Do not infer access from metadata, including on the older response shape.
      const declared = new Set<string>(provider==='openrouter' && Array.isArray(r.declared_text) ? r.declared_text : []);
      const listedIds = (value: unknown) => new Set(Array.isArray(value)
        ? value.filter((id): id is string => typeof id === 'string' && ids.has(id)) : []);
      setProviderResults(c=>({...c,[provider]:{models,declared,provisioned:listedIds(r.provisioned),
        tools:listedIds(r.declared_tools),images:listedIds(r.image_output),
        partial:r.partial===true,scope:r.setup_snapshot,listing:r.listing_id,wall,started}}));
      if (models.length) {
        setDraft(prev => prev && prev.provider===provider && !prev.model
          ? {...prev, model: models[0], authorized:false, permission:'askfirst', additional:[], assist_extended:false, assist_workflows:false}
          : prev);
      }
    } catch(error) {
      if(ticket===generation.current) setProviderErrors(c=>({...c,[provider]:discoveryError(error)}));
    } finally {
      if(ticket===generation.current) inFlight.current.delete(provider);
      if(ticket===generation.current) setChecking(c=>({...c,[provider]:false}));
    }
  }
  function update(next: Draft) {
    setMessage('');
    setReview(null);
    const changedModel = !draft || !same(next,draft);
    // Preserve the automatic-handoff choice across selection edits; Use in Chat remains explicit authorization for the newly selected provider/model.
    // Never transfer tool permission to a different provider or model.
    if (changedModel || next.mode === 'local' || draft?.mode === 'local') setToolSupport(false);
    setDraft(next);
  }
  async function enableByok() {
    if (!saved || !draft || !selectedChoice || draft.mode === 'local' || !chosenKeyReady) return;
    const receipt=currentList(connection);
    if (!receipt || connection!==draft.provider || !receipt.models.includes(draft.model)) {
      forgetList(connection); setMessage('Refresh the list before selecting a model.'); return;
    }
    if (busy || uncertain || activating.current || (targetReview && !targetReview.checked)) return;
    activating.current = true;
    const activeGeneration = generation.current;
    setBusy(true);
    setMessage('');
    try {
      const result = await applyChange(invoke, {action:'use_in_chat',mode:draft.mode,provider:draft.provider,
        ...(draft.mode==='hybrid' && autoHandoff ? {auto_handoff:true as const} : {}),
        tool_support: toolSupport,
        model:draft.model,listing_id:receipt.listing,acknowledge_uncertain:targetReview?.checked === true},
        saved,targetReview?.checked ? targetReview.ticket : undefined);
      if (activeGeneration !== generation.current) return;
      if (!result?.manual_unpriced_authorized) throw new Error('SB_READBACK');
      display(result);
      setReview(null);
      setMessage('Selected API/model is active in Chat.');
    } catch (e) {
      if (activeGeneration !== generation.current) return;
      const issue = selectionProblem(e);
      setReview(null);
      if (issue.kind === 'review' && issue.review && remainingMs(receipt) > 0) {
        setReview({...issue.review, key:reviewKey, checked:false});
      } else if (issue.kind === 'refresh' || issue.kind === 'review') {
        forgetList(connection);
        setMessage(issue.kind === 'refresh' ? issue.text : 'The model list expired. Refresh models and check your choice.');
        return;
      } else if (issue.kind === 'reload') {
        setProviderResults({});
        setUncertain(true);
      }
      setMessage(issue.text);
    } finally {
      activating.current = false;
      setBusy(false);
    }
  }
  return <details ref={panel} onToggle={event=>{
    if (event.target===event.currentTarget && event.currentTarget.open && !busy) sync(saved);
  }} style={{ marginBottom: 12, border: '1px solid var(--border)', borderRadius: 'var(--radius-md)', fontSize: 13 }}>
    <summary style={{ cursor: 'pointer', padding: '10px 14px' }}>
      <strong>SmartBridge · Connect AI providers</strong>
    </summary>
    <p role="status" style={{ margin: '0 14px 10px' }}>
      {uncertain ? 'Policy and route unconfirmed' : routeStatus(saved)}
    </p>
    {saved && <p role="status" aria-label="Manual cloud token usage" style={{ margin: '0 14px 10px' }}>
      Manual BYOK · reported this authorization period: {tokenCount(saved.manual_input_tokens_used)} input · {tokenCount(saved.manual_output_tokens_used)} output tokens.
      {saved.manual_usage_unknown_requests ? ` Known subtotal only. Usage unavailable for ${tokenCount(saved.manual_usage_unknown_requests)} request(s).` : ''}
    </p>}
    {uncertain && <button type="button" className="btn btn-secondary btn-sm" style={{margin:'0 14px 10px'}} disabled={busy} onClick={()=>void refresh()}>Reload saved settings</button>}
    <fieldset disabled={busy || uncertain} style={{ border: 0, padding: '0 14px 14px', margin: 0, minWidth: 0, display: 'grid', gap: 10 }}>
      <section aria-label="Provider connections and model discovery" style={{display:'grid',gap:8}}>
        {draft.mode==='local' && <details><summary>Ollama · Not connected to Chat</summary>
          <p>Refresh tags to see model names from localhost. These models cannot answer in Chat in this build.</p>
          <button type="button" onClick={()=>void discover('ollama',saved)}>Refresh tags</button>
          {providerErrors.ollama && <div role="alert">{providerErrors.ollama}</div>}
          {providerResults.ollama && <div>Local tags (information only)
            <ul>{providerResults.ollama.models.map(id=><li key={id}>{id}</li>)}</ul>
            {!providerResults.ollama.models.length && 'No local tags listed.'}</div>}
        </details>}
        <strong>1. Connect a provider</strong>
        <label>Provider <select value={connection}
          onChange={event => {
            const provider=event.target.value as typeof providers[number];
            if (!offered(provider) || provider===connection) return;
            setFilterText('');
            setConnectionProvider(provider);
            // A listing is reusable only for the same provider, vault, revision and short native lease.
            const cached = currentList(provider);
            if (!cached && saved.connected?.includes(provider)) void discover(provider, saved);
            update(selectModel(draft,{provider,model:cached?.models[0] ?? '',pricing:'unknown'}));
          }}>
          {cloud.map(provider => <option key={provider} value={provider}>{names[provider]}</option>)}
        </select></label>
        {connection==='ollama_cloud' && <div>Hosted by ollama.com, not your local Ollama. Refresh models checks the catalog only, not key validity or chat access.</div>}
        {!connected && <div>Enter your key only in the Windows prompt. Adding it checks the model list and leaves inference off.</div>}
        {saved.mode==='local' && saved.connected?.some(offered) &&
          <button type="button" onClick={()=>sync(saved,true)}>Check connected cloud models</button>}
        <div style={{display:'flex',gap:8,flexWrap:'wrap'}}>
          {saved.native_setup && <button type="button" className="btn btn-secondary btn-sm" disabled={busy || !connectRequest} onClick={()=>connectRequest && void submit(connectRequest)}>{connected?'Replace key':'Add API key'}</button>}
          {connected && <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={()=>void submit({action:'revoke',provider:connection})}>Remove API key</button>}
          <button type="button" className="btn btn-secondary btn-sm" disabled={busy || !connected || checking[connection]}
            onClick={()=>void discover(connection,saved)}>{checking[connection]?'Checking…':'Refresh models'}</button>
          {!providerErrors[connection] && <div role="status" style={{flexBasis:'100%'}}>
            {checking[connection] ? `Checking the model list from ${names[connection]}…`
              : result ? <>{result.models.length ? `${result.models.length} models listed. Chat access has not been tested.`
                : result.partial ? 'No selectable models in the part of the list received.' : 'No selectable models were returned for Chat.'}
                {result.partial && ' Partial list: some provider models are not shown.'}</>
              : connected ? `API key saved for ${names[connection]}. Select Refresh models to see your choices.`
                : `Add an API key for ${names[connection]} to list models.`}
          </div>}
          {providerErrors[connection] && <div role="alert" style={{flexBasis:'100%'}}>{providerErrors[connection]}</div>}
        </div>
      </section>
      {targetReview && <div role="alert" style={{border:'1px solid var(--uno-warn, #b7791f)', borderRadius:10, padding:'10px 12px', display:'grid', gap:6}}>
        <strong>Review {names[draft.provider]} · {draft.model}</strong>
        <div>Requests with unknown outcomes for this model · {targetReview.count}. Check your provider account for possible charges. Earlier actions will stay recorded.</div>
        <label><input type="checkbox" checked={targetReview.checked}
          onChange={e => setReview({...targetReview,checked:e.target.checked})} /> I checked these requests for this model and understand they may have been billed.</label>
      </div>}
      <section aria-label="Model and mode" style={{display:'grid',gap:8}}>
      <strong>2. Choose a model</strong>
      {choices.length>12 && <input type="search" aria-label="Find a cloud model" placeholder="Filter by model name"
        value={filterText} onChange={event=>setFilterText(event.target.value)} />}
      <label>Cloud model <select value={choices.findIndex(choice=>same(choice,draft))} onChange={e=>{
        const choice=choices[Number(e.target.value)];
        if(choice && choice.provider===connection && listed(choice)) update(selectModel(draft,choice));
      }}>
        <option value={-1} disabled>{choices.length ? 'Choose a listed model' : 'No models available to select'}</option>
        {choices.map((choice,i)=>!same(choice,draft) && !choice.model.toLowerCase().includes(filterText.trim().toLowerCase()) ? null : <option key={choice.provider+':'+choice.model} value={i}>
          {names[choice.provider]} · {choice.model}{result?.provisioned.has(choice.model) ? ' · Provisioned access' : ''}
        </option>)}
      </select></label>
      {result && <div role="status" aria-label="Model capability">
        {selectedChoice && result.declared.has(selectedChoice.model) ? 'Provider metadata lists text input and output. Chat access unverified.'
          : 'Text chat unverified.'}

        {selectedChoice && result.provisioned.has(selectedChoice.model) && <p role="alert">This model requires provisioned access for your organization. A listing alone does not confirm access. If unavailable, choose a standard model.</p>}
        {selectedChoice && result.tools.has(selectedChoice.model) && <p>The provider lists tool calling. Confirm tool use below for this model.</p>}
        {selectedChoice && result.images.has(selectedChoice.model) && <p>Image output listed. Each generation needs a separate review.</p>}
        {' '}Selecting a model sends no prompt. Check the saved model and tool settings before starting work.
      </div>}
      {selectedChoice && <div role="status" aria-label="Selected model context">
        Model context window: not reported in this list. App request limits are separate.
      </div>}
      {saved.manual_unpriced_authorized && offered(saved.provider) && <div>Saved: {names[saved.provider]} · {saved.model}</div>}
      <strong>3. Choose how to run</strong>
      <details><summary>How routing works</summary>Local runs on this device. Hybrid starts locally and can hand off once. Cloud uses your selected provider. Files and tools stay under the device permissions you set.</details>
      <label>Mode <select value={draft.mode} onChange={e => update({ ...draft, mode: e.target.value as Draft['mode'], authorized:false, assist_extended:false,assist_workflows:false,additional:[] })}>
        {modes.map(mode => <option key={mode} value={mode}>{mode==='hybrid'?'Hybrid · local first':mode==='local'?'Local only':'Cloud only'}</option>)}
      </select></label>
      {draft.mode!=='local' && <>
        {draft.mode === 'cloud' && byokAvailable && <div role="status">Current message by default · no local model required. Text and verified tool requests use the selected provider. No local fallback.</div>}
        {!byokAvailable && <div role="status">Provider API access is unavailable in this build.</div>}
        {selectedChoice && byokAvailable && (
          <div>
            <label><input type="checkbox" checked={toolSupport}
              onChange={e=>{setReview(null);setMessage('');setToolSupport(e.target.checked);}} /> Enable tool calls for this model (confirm provider support first)</label>
            {draft.mode==='hybrid' && <label><input type="checkbox" checked={autoHandoff}
              onChange={e=>{setReview(null);setMessage('');setAutoHandoff(e.target.checked);}} /> Automatically hand off to {names[draft.provider]} when the local model reaches a verified capability or context limit</label>}
            {draft.mode==='hybrid' && <div role="status"><strong>Automatic cloud handover: {autoHandoff ? 'ON' : 'OFF'}.</strong> {autoHandoff ? 'Hybrid starts locally and continues once with the selected cloud model only when the local model cannot attempt the task or reaches a verified context limit. Your device runs and verifies Harness actions. No silent provider switching or automatic retry.' : 'Hybrid will stay on the local model. No cloud handoff will occur until you enable this and click Use in Chat.'}</div>}
            <p>Proposed for Chat · {names[draft.provider]} · {draft.model}. Cloud sends the current message to this provider, which bills your API account directly. For tool turns, only the current message and verified tool results needed for the task are sent. A follow-up may offer a separate one-time review of the previous exchange. No other chat history or unrelated vault data is included.</p>
            {saved.continuous_byok && saved.manual_unpriced_authorized && !saved.direct_limits && (saved.manual_input_bytes_limit ?? 131072)<131072 &&
              <div>Previous request settings are active. Choose Use in Chat to refresh them with provider defaults.</div>}
            <button type="button" className="btn btn-primary btn-sm"
              disabled={!chosenKeyReady || !!(targetReview && !targetReview.checked)}
              onClick={() => void enableByok()}>Use in Chat</button>
            <p>Use in Chat authorizes ongoing requests billed by this provider. Tools {toolSupport ? 'enabled' : 'off'}{draft.mode==='hybrid' ? (autoHandoff ? ' · automatic handoff enabled' : ' · automatic handoff off') : ''}.</p>
          </div>
        )}
      </>}
      {draft.mode==='local' && <button type="button" className="btn btn-secondary btn-sm" disabled={!request} onClick={()=>request && void submit(request)}>Use local model only</button>}
      {saved.connected?.filter(p=>!offered(p) && p!=='ollama' && p!=='lmstudio').map(p=><button key={p} type="button"
        onClick={()=>void submit({action:'revoke',provider:p})}>Remove legacy {names[p]} key</button>)}
      {saved.manual_unpriced_authorized && <button type="button" className="btn btn-secondary btn-sm" onClick={() => {
        const change = manualByokPolicy(saved, false, false);
        if (change) void submit(change);
      }}>Turn off API use</button>}
      </section>
      <details>
        <summary>Advanced · app request limits</summary>
        <div style={{display:'grid',gap:10,padding:'10px 0'}}>
        <div>Saving or removing a key reloads saved settings and discards edits. Replacing a key clears authorization and automatic selection. Connection tests list models without sending chat or Vault data.</div>
        {saved.direct_limits !== undefined && saved.revision !== undefined && <details>
          <summary>Direct cloud limits · {saved.direct_limits ? `${saved.direct_limits.output_tokens} output tokens` : 'provider defaults unless restricted by profile'}</summary>
          <p>Optional per-request limits only. Leave unset to let the provider choose output unless a model profile requires a limit. Changes turn off API use until you select a model again.</p>
          <div style={{display:'grid',gap:8}}>
            {([['input_bytes','Current message · UTF-8 bytes',131072],['output_tokens','Requested output tokens',0xffff_ffff]] as const).map(([key,label,max])=>
              <label key={key}>{label}{key==='input_bytes'?` (1–${max})`:null} <input type="number" min={1} max={max} step={1} value={limits[key] || ''} placeholder={key==='output_tokens'?'Provider default':undefined}
                onChange={e=>setLimits({...limits,[key]:Number(e.target.value)})}/></label>)}
            <button type="button" className="btn btn-secondary btn-sm" disabled={!validLimits(limits)}
              onClick={()=>saved.revision !== undefined && void submit({action:'cloud_limits',expected_revision:saved.revision,limits})}>Save cloud limits</button>
            {saved.continuous_byok && saved.direct_limits && <button type="button" onClick={()=>saved.revision!==undefined && void submit({action:'provider_defaults',expected_revision:saved.revision})}>Remove custom limits</button>}
          </div>
        </details>}
        {byokAvailable && <div>For an unknown outcome, check your provider account before enabling API use again.</div>}
        {saved.native_setup===false && <div>New keys require Windows native setup.</div>}
        <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={()=>void refresh()}>Reload settings · discard edits</button>
        </div>
      </details>
    </fieldset>
    <p role={uncertain || targetReview ? 'alert' : 'status'} style={{margin:'0 14px 10px'}}>{busy?'Updating…':message}</p>
  </details>;
}
