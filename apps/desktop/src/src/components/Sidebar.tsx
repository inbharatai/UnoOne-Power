import { UnoWordmark } from './UnoEye';
import React, { useState, useEffect } from 'react';
import { tauriApi, type VaultStatus, type ChatThreadMeta } from '../lib/tauri';

// Owner directive (normal-user simplicity): the Documents section is removed
// from navigation. DocumentsView.tsx stays for its mounted suite; the vault
// remains the single place files are managed. The Personal agent screen is
// removed too: the personal agent speaks inside Chat ("review my email") and
// its ledger/connectors live under Settings (owner directive, 2026-10-13).
export type ViewId = 'guide' | 'chat' | 'datacontrols' | 'memory' | 'vault' | 'model' | 'browser' | 'knowledge' | 'accessibility' | 'settings' | 'hardware' | 'capability';

// Threads + grouped navigation (2026-10-16, owner request): the sidebar reads
// like a chat panel — Chat with "New chat" and the recent-thread list on top,
// and everything less day-to-day folded into collapsible Data / More / System
// groups. Run details stay with their chat turn; the sidebar keeps navigation
// and vault status.
interface SidebarProps {
  currentView: ViewId;
  onNavigate: (view: ViewId) => void;
  onLock: () => void;
  threads?: ChatThreadMeta[];
  activeSessionId?: string | null;
  /** Thread ids with a model run still in flight — their delete is disabled
   * with an honest reason (ChatView reports sessions via 'unoone:agent-activity'). */
  runBlockingThreads?: string[];
  onOpenThread?: (threadId: string) => void;
  onNewChat?: () => void;
  onDeleteThread?: (threadId: string) => void;
}

type NavItem = { id: ViewId; label: string; icon: React.ReactElement };

type GroupKey = 'data' | 'advanced' | 'system';

// Collapsed is the default — ChatGPT-style: what matters is visible, the
// rest is one click away. The choice persists per device; storage being
// unavailable must never break the sidebar (browser-storage gotcha).
const NAV_GROUP_KEY = 'unoone.navGroups';
const THREAD_STRIP_KEY = 'unoone.chatThreadsOpen';
const loadGroupOpen = (): Record<GroupKey, boolean> => {
  try {
    const raw = window.localStorage.getItem(NAV_GROUP_KEY);
    const parsed = raw ? JSON.parse(raw) : null;
    if (parsed && typeof parsed === 'object') {
      return { data: !!parsed.data, advanced: !!parsed.advanced, system: !!parsed.system };
    }
  } catch {
    // no storage / disabled access — defaults below
  }
  return { data: false, advanced: false, system: false };
};

export function Sidebar({
  currentView,
  onNavigate,
  onLock,
  threads,
  activeSessionId,
  runBlockingThreads,
  onOpenThread,
  onNewChat,
  onDeleteThread,
}: SidebarProps) {
  const [vaultStatus, setVaultStatus] = useState<VaultStatus | null>(null);

  useEffect(() => {
    tauriApi.getVaultStatus().then(setVaultStatus).catch(() => {});
  }, []);

  // Poll vault status every 30 seconds to keep the indicator fresh
  useEffect(() => {
    const interval = setInterval(() => {
      tauriApi.getVaultStatus().then(setVaultStatus).catch(() => {});
    }, 30000);
    return () => clearInterval(interval);
  }, []);

  const chatIcon: React.ReactElement = (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
    </svg>
  );

  // Always-visible top entries.
  // Owner directive 2026-11-23 (butter UX): the Recordings and Coding Task
  // tabs are removed completely — the sidebar leads with what owners use.
  const dataIcon: React.ReactElement = (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M4 6h16M4 12h16M4 18h16" />
    </svg>
  );
  const mainItems: NavItem[] = [
    { id: 'guide', label: 'Get started', icon: (
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinejoin="round" aria-hidden="true">
        <circle cx="12" cy="12" r="10" /><path d="M16 8l-2 6-6 2 2-6z" />
      </svg>
    ) },
    { id: 'datacontrols', label: 'Data Controls', icon: dataIcon },
  ];

  const dataItems: NavItem[] = [
    {
      id: 'memory',
      label: 'Memory',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M12 2L2 7l10 5 10-5-10-5z" />
          <path d="M2 17l10 5 10-5" />
          <path d="M2 12l10 5 10-5" />
        </svg>
      ),
    },
    {
      id: 'vault',
      label: 'Vault',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <rect x="3" y="11" width="18" height="11" rx="2" ry="2" />
          <path d="M7 11V7a5 5 0 0 1 10 0v4" />
        </svg>
      ),
    },
    {
      id: 'model',
      label: 'Model',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z" />
          <polyline points="3.27 6.96 12 12.01 20.73 6.96" />
          <line x1="12" y1="22.08" x2="12" y2="12" />
        </svg>
      ),
    },
    {
      id: 'knowledge',
      label: 'Knowledge',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" />
          <path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z" />
        </svg>
      ),
    },
  ];

  const advancedItems: NavItem[] = [
    {
      id: 'accessibility',
      label: 'Accessibility',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="10" />
          <path d="M12 8a2 2 0 1 0 0-4 2 2 0 0 0 0 4z" />
          <path d="M12 8v4" />
          <path d="M9 18l3-6 3 6" />
          <path d="M7 13h10" />
        </svg>
      ),
    },
  ];

  const systemItems: NavItem[] = [
    {
      id: 'capability',
      label: 'Capabilities',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M12 2L2 7l10 5 10-5-10-5z" />
          <path d="M2 17l10 5 10-5" />
          <path d="M2 12l10 5 10-5" />
        </svg>
      ),
    },
    {
      id: 'hardware',
      label: 'Hardware',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <rect x="2" y="3" width="20" height="14" rx="2" ry="2" />
          <line x1="8" y1="21" x2="16" y2="21" />
          <line x1="12" y1="17" x2="12" y2="21" />
        </svg>
      ),
    },
    {
      id: 'settings',
      label: 'Settings',
      icon: (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z" />
        </svg>
      ),
    },
  ];

  // Open/closed state for the collapsible lower groups, persisted per device.
  const [groupOpen, setGroupOpen] = useState<Record<GroupKey, boolean>>(loadGroupOpen);
  const onGroupToggle = (key: GroupKey, open: boolean) => {
    setGroupOpen(prev => {
      if (prev[key] === open) return prev;
      const next = { ...prev, [key]: open };
      try {
        window.localStorage.setItem(NAV_GROUP_KEY, JSON.stringify(next));
      } catch {
        // storage unavailable — the choice just does not persist
      }
      return next;
    });
  };

  // Two-step inline delete (owner request): the first click on a thread's
  // delete control asks inside the row (Delete / Cancel) — never a window,
  // and the thread is not touched until the confirmation click.
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  // Minimize the old chats (owner request, 2026-10-16): one control collapses
  // the whole past-chat strip under Chat; the choice persists per device and
  // storage being unavailable must never break the sidebar.
  const [threadStripOpen, setThreadStripOpen] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(THREAD_STRIP_KEY) !== 'min';
    } catch {
      return true;
    }
  });
  const onThreadStripToggle = () => {
    setThreadStripOpen(prev => {
      const next = !prev;
      try {
        window.localStorage.setItem(THREAD_STRIP_KEY, next ? 'open' : 'min');
      } catch {
        // storage unavailable — the choice just does not persist
      }
      return next;
    });
  };

  const renderNavRow = (item: NavItem) => (
    <button
      type="button"
      aria-current={currentView === item.id ? 'page' : undefined}
      aria-label={item.label}
      title={item.label}
      key={item.id}
      className={`nav-item ${currentView === item.id ? 'active' : ''}`}
      onClick={() => onNavigate(item.id)}
    >
      {item.icon}
      <span>{item.label}</span>
    </button>
  );

  const groups: { key: GroupKey; title: string; items: NavItem[] }[] = [
    { key: 'data', title: 'Data', items: dataItems },
    { key: 'advanced', title: 'More', items: advancedItems },
    { key: 'system', title: 'System', items: systemItems },
  ];

  // The thread list rides only when App hands it in (harnesses mounting
  // Sidebar standalone with the old three props see no list at all).
  const hasThreads = Array.isArray(threads);
  const blocking = new Set(runBlockingThreads ?? []);

  return (
    <div className="sidebar">
      <div className="sidebar-header">
        {/* Shared UnoWordmark keeps the brand identity consistent —
            one eye everywhere: same colors, same geometry, it blinks. The
            glyphs render bright white (owner: 'the colour should be white
            just like in live work not dark'), matching the eye's sclera. */}
        <UnoWordmark size={22} mood="idle" fontColor="#ffffff" />
        <div>
          <span style={{ fontSize: 13, opacity: .7 }}>Power</span>
        </div>
      </div>

      <nav aria-label="Workspace" className="sidebar-nav">
        <div className="nav-section">
          <button type="button" aria-label="Chat" title="Chat" aria-current={currentView === 'chat' ? 'page' : undefined}
            className={`nav-item nav-chat ${currentView === 'chat' ? 'active' : ''}`}
            data-testid="nav-chat"
            onClick={() => onNavigate('chat')}
          >
            {chatIcon}
            <span>Chat</span>
          </button>
          <button type="button" aria-label="New chat" title="New chat"
            className="nav-item nav-sub-item"
            data-testid="chat-new"
            onClick={() => {
              if (onNewChat) onNewChat();
              else onNavigate('chat'); // bare-mount fallback: the same gesture
            }}
          >
            <span className="chat-new-plus">+</span>
            <span>New chat</span>
          </button>

          {hasThreads && threads.length > 0 && (
            <button
              type="button"
              className="chat-threads-toggle"
              data-testid="chat-threads-minimize"
              aria-expanded={threadStripOpen}
              title={threadStripOpen ? 'Minimize the old chats' : 'Show the old chats'}
              onClick={onThreadStripToggle}
            >
              <span>Past chats ({threads.length})</span>
              <span className="chat-threads-chev">{threadStripOpen ? '▾' : '▸'}</span>
            </button>
          )}

          {hasThreads && threadStripOpen && (
            threads.length === 0 ? (
              <div className="chat-thread-empty" data-testid="chat-threads-empty">
                Your chats will appear here.
              </div>
            ) : (
              <div className="chat-thread-strip" data-testid="chat-thread-list">
                {threads.map(thread => {
                  const title = thread.title || 'New chat';
                  const isActive = activeSessionId === thread.id;
                  const isConfirming = confirmDeleteId === thread.id;
                  const runBlocking = blocking.has(thread.id);
                  return isConfirming ? (
                    <div
                      key={thread.id}
                      className="nav-thread confirming"
                      data-testid={`chat-thread-${thread.id}`}
                    >
                      <span className="thread-delete-label">Delete?</span>
                      <button
                        className="thread-delete-confirm"
                        onClick={e => {
                          e.stopPropagation();
                          setConfirmDeleteId(null);
                          if (onDeleteThread) onDeleteThread(thread.id);
                        }}
                      >
                        Delete
                      </button>
                      <button
                        className="thread-delete-cancel"
                        onClick={e => {
                          e.stopPropagation();
                          setConfirmDeleteId(null);
                        }}
                      >
                        Cancel
                      </button>
                    </div>
                  ) : (
                    <div
                      key={thread.id}
                      className={`nav-thread ${isActive ? 'selected' : ''}`}
                      data-testid={`chat-thread-${thread.id}`}
                      title={title}
                      onClick={() => {
                        if (onOpenThread) onOpenThread(thread.id);
                        else onNavigate('chat'); // bare-mount fallback
                      }}
                    >
                      <button type="button" className="thread-title" aria-current={isActive && currentView === 'chat' ? 'true' : undefined}>{title}</button>
                      <button
                        className="thread-delete"
                        data-testid={`chat-thread-delete-${thread.id}`}
                        aria-label={`Delete ${title}`}
                        disabled={runBlocking}
                        title={runBlocking
                          ? 'A reply is still being generated on this chat — delete becomes available once it lands.'
                          : 'Delete this chat'}
                        onClick={e => {
                          e.stopPropagation();
                          setConfirmDeleteId(thread.id);
                        }}
                      >
                        ×
                      </button>
                    </div>
                  );
                })}
              </div>
            )
          )}
        </div>

        <div className="nav-section">
          {mainItems.map(renderNavRow)}
        </div>

        {groups.map(group => (
          <details
            key={group.key}
            className="nav-group"
            data-testid={`nav-group-${group.key}`}
            open={groupOpen[group.key] || undefined}
            onToggle={e => onGroupToggle(group.key, (e.target as HTMLDetailsElement).open)}
          >
            <summary>
              {group.title}
              <span className="nav-hint">{group.key === 'data' ? 'Model, vault, memory & knowledge' : group.key === 'advanced' ? 'Accessibility' : 'Settings & hardware'}</span>
            </summary>
            {/* Children render regardless of open state: tests and keyboard
                users can always reach every view; open state is display only. */}
            {group.items.map(renderNavRow)}
          </details>
        ))}
      </nav>

      <div className="vault-status-bar">
        <div className="vault-status-indicator">
          <div className={`vault-dot ${vaultStatus?.is_unlocked ? '' : vaultStatus?.is_connected ? 'locked' : 'disconnected'}`} />
          <span>
            {!vaultStatus ? 'Storage status unavailable' : vaultStatus.is_unlocked ? `Vault: ${vaultStatus.profile_name || 'Unlocked'}` :
             vaultStatus?.is_connected ? 'Vault: Locked' : 'No storage'}
          </span>
        </div>
        <button className="btn btn-ghost btn-sm" onClick={onLock} style={{ marginLeft: 'auto' }}>
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <rect x="3" y="11" width="18" height="11" rx="2" ry="2" />
            <path d="M7 11V7a5 5 0 0 1 10 0v4" />
          </svg>
          Lock
        </button>
      </div>
    </div>
  );
}
