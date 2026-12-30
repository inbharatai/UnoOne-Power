import { useEffect, useState } from 'react';
import { tauriApi, type SavedExchange } from '../lib/tauri';

type Props = { onOpenThread?: (id: string) => void; revision?: number };
type VaultHit = Awaited<ReturnType<typeof tauriApi.searchMemories>>[number];

function LocalTime({ value }: { value: string }) {
  const instant = new Date(/^\d+$/.test(value) ? Number(value) * 1000 : value);
  if (!Number.isFinite(instant.valueOf())) return <span>Time unavailable</span>;
  const today = instant.toDateString() === new Date().toDateString();
  return <time dateTime={instant.toISOString()} title={instant.toLocaleString()}>
    {today ? 'Today' : instant.toLocaleDateString(undefined, { dateStyle: 'medium' })}
    {' · '}{instant.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })}
  </time>;
}

function VaultCard({ hit }: { hit: VaultHit }) {
  const skill = hit.memory_type === 'memory' && /^\{\s*"kind"\s*:\s*"imported_skill"/.test(hit.preview);
  const name = skill && /"name"\s*:\s*"([a-zA-Z0-9._-]+)"/.exec(hit.preview)?.[1];
  const procedure = hit.memory_type === 'procedure-outcome';
  return <article className="memory-card">
    <div className="exchange-meta">
      <span>{skill ? 'Installed skill' : procedure ? 'Activity' : hit.memory_type}</span>
      <LocalTime value={hit.created_at} />
    </div>
    <div className="memory-card-title">{skill ? name || 'Skill' : hit.title}</div>
    {!skill && !procedure && <div className="memory-card-preview">{hit.preview}</div>}
  </article>;
}

function Exchange({ turn, onOpenThread }: { turn: SavedExchange } & Props) {
  const [expanded, setExpanded] = useState(false);
  const long = turn.user_message.length > 220 || turn.assistant_message.length > 360 ||
    /\n.*\n/s.test(turn.user_message + turn.assistant_message);
  return <article className="memory-card saved-exchange">
    <div className="exchange-meta">
      <LocalTime value={turn.timestamp} />
      {onOpenThread && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i.test(turn.session_id) &&
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => onOpenThread(turn.session_id)}>Open chat</button>}
    </div>
    <div className={long && !expanded ? 'exchange-short' : ''}>
      <h3>{turn.user_message}</h3>
      <p>{turn.assistant_message}</p>
    </div>
    {long && <button type="button" className="btn btn-secondary btn-sm" aria-expanded={expanded}
      onClick={() => setExpanded(!expanded)}>{expanded ? 'Show less' : 'Read full exchange'}</button>}
  </article>;
}

export function MemoryExplorer({ onOpenThread, revision = 0 }: Props) {
  const [chats, setChats] = useState(true);
  const [input, setInput] = useState('');
  const [query, setQuery] = useState('');
  const [refresh, setRefresh] = useState(0);
  const [turns, setTurns] = useState<SavedExchange[]>([]);
  const [hits, setHits] = useState<VaultHit[]>([]);
  const [more, setMore] = useState(false);
  const [pages, setPages] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const pending = input.trim() !== query;
  const before = pages.at(-1) ?? null;

  useEffect(() => {
    if (!pending) return;
    const id = window.setTimeout(() => { setPages([]); setQuery(input.trim()); }, 300);
    return () => window.clearTimeout(id);
  }, [input, pending]);

  useEffect(() => {
    let current = true;
    if (pending) return;
    async function load() {
      setError('');
      setLoading(true);
      setTurns([]);
      setHits([]);
      setMore(false);
      try {
        if (chats) {
          const page = await tauriApi.browseChats(query, before);
          if (!current) return;
          setTurns(page.turns);
          setMore(page.more && page.turns.length > 0);
        } else {
          const vault = await tauriApi.detectVault();
          if (!current) return;
          const results = await tauriApi.searchMemories({
            query: query || '*', memory_types: [], limit: 50, min_relevance: 0,
          }, vault.detected ? vault.vault_root : '');
          if (current) setHits(results);
        }
      } catch {
        if (current) setError('Could not read this vault. Check that it is unlocked, then refresh.');
      } finally {
        if (current) setLoading(false);
      }
    }
    void load();
    return () => { current = false; };
  }, [chats, query, pending, before, refresh, revision]);

  function select(next: boolean) {
    if (chats === next) return;
    setChats(next);
    setPages([]);
    setInput('');
    setQuery('');
  }
  const placeholder = chats ? 'Search questions and replies' : 'Search memories';
  return <section className="memory-browser" aria-label="Memory">
    <div className="main-header">
      <h2>Memory</h2>
      <button type="button" className="btn btn-secondary btn-sm" onClick={() => {
        setPages([]); setRefresh(n => n + 1);
      }}>Refresh</button>
    </div>
    <div className="memory-controls">
      <div role="group" aria-label="What to search">
        <button type="button" aria-pressed={chats} onClick={() => select(true)}>Conversations</button>
        <button type="button" aria-pressed={!chats} onClick={() => select(false)}>Vault search</button>
      </div>
      <input type="search" placeholder={placeholder} aria-label={placeholder} value={input}
        onChange={e => setInput(e.target.value)} />
      <p>{chats ? 'Saved questions and replies, newest first. Times are local. Cancelled and temporary requests may be missing.'
        : 'Search vault records including saved text, skills and activity. Use Conversations for chat history.'}</p>
    </div>
    <div className="main-body" key={before ?? (chats ? 'chat' : 'vault')} aria-busy={loading || pending}>
      {pending || loading ? <p role="status">Reading saved records…</p> :
        error ? <p role="alert">{error}</p> :
        chats ? <>
          {before && <button className="btn btn-secondary btn-sm" onClick={() => setPages(p => p.slice(0, -1))}>Newer exchanges</button>}
          {turns.length > 0 ? <div className="exchange-list">
            {turns.map(turn => <Exchange key={turn.id} turn={turn} onOpenThread={onOpenThread} />)}
          </div> : <p role="status">{before ? 'No older exchanges. Refresh to return to the latest.' : query ?
              'No saved questions or replies match this search.' : 'No saved conversations in this vault yet.'}</p>}
          {more && <button className="btn btn-secondary" onClick={() =>
            setPages(p => [...p, turns[turns.length - 1].id])}>Older exchanges</button>}
        </> :
        hits.length ? <div className="memory-grid">{hits.map(hit => <VaultCard key={hit.id} hit={hit} />)}</div> :
        <p role="status">{query ? 'No memories match' : 'No memories yet'}</p>}
    </div>
  </section>;
}
