---
name: desktop-automation
description: Operate requested Windows apps through the current desktop tools and verify each important action.
triggers:
  - "open *"
  - solitaire
  - use computer control
  - control windows desktop
  - open desktop app
  - open solitaire
  - open task manager
  - move the cursor
  - click and type
---

# Windows desktop automation

1. Use only the current `computer.act` capabilities and exact app/window identities returned by the harness. Prefer stable `window_id` over fuzzy titles.
2. Restore/focus the requested window, inspect its current state, and use the visible pointer/input tools. Do not assume a launch succeeded because a process started.
3. After a consequential action, re-read the target window and verify the requested state. If vision fails, use available text/UIA/OCR evidence or report the blocker; do not repeat a blind action.
4. Do not type secrets, bypass login/security, or confirm destructive/external actions without explicit user direction.
5. Report which app/window was acted on and what was actually verified.
