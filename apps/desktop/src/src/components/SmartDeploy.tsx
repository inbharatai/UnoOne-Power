import { Channel, invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import type { ModelInfo } from '../lib/tauri';

type Choice = {
  id: '12b' | 'e4b';
  min_ram: number;
  bytes: number;
  fits: boolean;
  comfortable: boolean;
  present: boolean;
  partial?: number;
};
type Device = { total: number; available: number; free: number; runtime: boolean; choices: Choice[] };
const gib = (n: number) => (n / (2 ** 30)).toFixed(1) + ' GiB';
const size = (n: number) => (n / 1e9).toFixed(2) + ' GB';
const name = (c: Choice) => c.id === '12b' ? 'Gemma 4 12B' : 'Gemma 4 E4B';
const needs = (c: Choice) => c.present ? 0 : c.bytes - (c.partial ?? 0);

export function SmartDeploy({ busy, setBusy, onInstalled, onRefresh, onProviders, runtimeRevision }: {
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onInstalled: (m: ModelInfo, remember: boolean) => Promise<void>;
  onRefresh: () => Promise<void>;
  onProviders: () => void;
  runtimeRevision: string;
}) {
  const [device, setDevice] = useState<Device | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [remember, setRemember] = useState(false);
  const [error, setError] = useState('');
  const [progress, setProgress] = useState<number | null>(null);
  const [notice, setNotice] = useState('');
  const [revision, setRevision] = useState(0);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);
  useEffect(() => {
    let current = true;
    void invoke<Device>('desktop_model_choices').then(d => {
      if (!current) return;
      setDevice(d);
      setSelected([]);
    }).catch(e => { if (current) setError(String(e)); });
    return () => { current = false; };
  }, [revision, runtimeRevision]);

  const options = device?.choices ?? [];
  const eligible = options.filter(c => c.fits && needs(c) + 2**30 <= (device?.free ?? 0));
  const recommended = [...eligible].reverse().find(c => c.comfortable) ?? eligible[0];
  const chosen = options.filter(c => selected.includes(c.id)).sort((a, b) =>
    Number(b === recommended) - Number(a === recommended));
  const download = chosen.reduce((n, c) => n + needs(c), 0);
  const total = chosen.reduce((n, c) => n + c.bytes, 0);
  const enough = device && download + 2**30 <= device.free;
  const install = async () => {
    if (busy || !enough || !chosen.length) return;
    setError('');
    setNotice('');
    setBusy(true);
    setProgress(0);
    try {
      const channel = new Channel<number>();
      channel.onmessage = n => { if (alive.current) setProgress(n); };
      const models = await invoke<ModelInfo[]>('install_desktop_models', {
        ids: chosen.map(c => c.id), progress: channel,
      });
      if (!alive.current) return;
      if (!models[0]?.available) throw new Error('Refresh Models to check the installation.');
      setProgress(null);
      setNotice('Verified and installed ' + chosen.map(name).join(' and ') + '. Check the running model below.');
      await onInstalled(models[0], remember);
    } catch (e) {
      if (alive.current) { setError(String(e)); await onRefresh(); }
    } finally {
      if (alive.current) {
        setProgress(null);
        setRemember(false);
        setRevision(n => n + 1);
      }
      setBusy(false);
    }
  };

  return <section className="model-start smart-deploy" aria-labelledby="smartdeploy-heading">
    <h3 id="smartdeploy-heading">SmartDeploy · Choose your local AI</h3>
    {!device && !error && <p role="status">Checking memory and storage on this PC…</p>}
    {device && <>
      <p>{gib(device.total)} RAM · {gib(device.available)} available now · {gib(device.free)} free on disk
        {' · '}{device.runtime ? 'CPU runtime found' : 'CPU runtime included in setup'}</p>
      <p>Choose one or both. Power starts one model at a time. You can switch below.</p>
      <div className="deploy-options">
        {options.map(c => <label key={c.id}>
          <input type="checkbox" aria-label={name(c)} checked={selected.includes(c.id)}
            disabled={busy || !eligible.includes(c)}
            onChange={e => setSelected(e.target.checked ? [...selected, c.id] : selected.filter(id => id !== c.id))} />
          {' '}<strong>{name(c)}</strong>{c === recommended && ' · Recommended'}
          <p>{c.id === '12b' ? 'Larger model for complex tasks' : 'Lighter model for everyday chat'} · {size(c.bytes)} with vision</p>
          <small>{c.present ? 'Files found · verify to reuse. ' : c.partial ? 'Resume · ' + size(needs(c)) + ' left. ' : ''}
            {!c.fits ? 'Requires at least ' + c.min_ram + ' GiB RAM' :
              !eligible.includes(c) ? 'Free up disk space' : !c.comfortable ? 'Close other apps before loading' : 'Fits this PC’s memory estimate'}</small>
        </label>)}
      </div>
      <p className="deploy-source">Models and vision files come from Hugging Face. Power verifies their SHA-256 and checks the CPU runtime using the original ZIP or a 26 MB GitHub download.</p>
      {chosen.length > 0 && <>
        <label><input type="checkbox" disabled={busy} checked={remember} onChange={e => setRemember(e.target.checked)} />
          {' '}Also start {name(chosen[0])} after vault unlock</label>
        {!enough && <p role="alert">Choose one model or free up more space. Allow 1 GiB beyond the download.</p>}
      </>}
      <div className="deploy-actions">
      {progress === null ?
        <button type="button" className="btn btn-primary" disabled={busy || !chosen.length || !enough} onClick={() => void install()}>
          {chosen.length ? (download ? 'Install ' + size(download) : 'Verify files') + ' and load ' + name(chosen[0]) : 'Choose a model to install'}
        </button> :
        <div role="status">
          <p>Keep Power unlocked. If setup is interrupted, select the same model to resume. Cancel removes the unfinished download.</p>
          <progress max={total || 1} value={progress} /> {progress ? 'Downloading and verifying · ' + size(progress) + ' of ' + size(total) : 'Checking runtime and model files…'}
          <button type="button" className="btn btn-secondary" onClick={() => void invoke('cancel_desktop_setup').catch(e => setError(String(e)))}>Cancel setup</button>
        </div>}
      </div>
    </>}
    <div className="deploy-actions">
    <button type="button" className="btn btn-secondary" disabled={busy}
      onClick={() => { setError(''); setRevision(n => n + 1); }}>Check this PC again</button>
    <button type="button" className="btn btn-secondary" disabled={busy} onClick={onProviders}>Use my own API key</button>
    </div>
    {notice && <p role="status">{notice}</p>}
    {error && <p role="alert">{error}</p>}
  </section>;
}
