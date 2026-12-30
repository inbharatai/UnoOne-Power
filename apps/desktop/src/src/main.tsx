import {watchAppearance} from './lib/appearance';
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App'
import { AssistantPopup } from './components/AssistantPopup'

// The assistant's floating alert popup (brief §3) runs the same bundle but
// renders ONLY the popup at `index.html#assistant-popup` — a small frameless
// window created by lib/assistantPopup.ts (frontend-created, defect #40).
const isAssistantPopup = window.location.hash === '#assistant-popup'

watchAppearance();
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    {isAssistantPopup ? <AssistantPopup /> : <App />}
  </StrictMode>,
)