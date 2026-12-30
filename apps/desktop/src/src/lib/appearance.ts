// Host-local chrome preferences only. No user text, Vault data or provider settings.
export const choices={theme:['dark','light','system'],language:['auto','en','hi','bn','ta','te','kn','ml']} as const;
type Choice=keyof typeof choices;
const memory=new Map<Choice,string>();
export function preference(k:Choice){
  let value=memory.get(k);
  try { value ??= localStorage.getItem('unoone.ui.'+k) ?? undefined; } catch { /* session only */ }
  return choices[k].find(v=>v===value) ?? choices[k][0];
}
export function applyTheme(){
  const mode=preference('theme');
  const light=mode==='light'||(mode==='system'&&!!window.matchMedia?.('(prefers-color-scheme: light)').matches);
  document.documentElement.dataset.theme=light?'light':'dark';
}
export function changePreference(k:Choice,value:string){
  if (!choices[k].some(v=>v===value)) return false;
  memory.set(k,value);
  if(k==='theme')applyTheme();
  try {localStorage.setItem('unoone.ui.'+k,value);return true;} catch {return false;}
}
export function watchAppearance(){
  applyTheme();
  window.matchMedia?.('(prefers-color-scheme: light)').addEventListener?.('change',applyTheme);
  window.addEventListener('storage',event=>{
    for(const k of ['language','theme'] as const)if(event.key===null||event.key==='unoone.ui.'+k)memory.delete(k);
    applyTheme();
  });
}
