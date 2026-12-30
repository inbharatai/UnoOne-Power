#![allow(dead_code)]
//! Blocking worker only. No IPC registration or change to ordinary Chat routing.
use super::*;
use crate::smartbridge_engine::{
    sb22_native::{self, Run},
    sb23_host::{Grant, Host},
};
use inbharat_harness_core::{ModelProvider, RunOutcome, Session};

// Keep the registered worker and originating chat alive until real delivery.
// An outcome alone is neither delivery nor a verified completion.
pub(crate) struct PendingReturn {
    pub(crate) outcome: RunOutcome,
    pub(crate) host: Arc<Host>,
}
impl PendingReturn {
    pub(super) fn acknowledge(
        self,
        conversation: &str,
        run: u64,
        actual_text: &str,
    ) -> Result<(), String> {
        self.host
            .acknowledge_delivery(conversation, run, actual_text)
            .map_err(|_| "SB23 delivery unconfirmed".into())
    }
    pub(super) fn usage_totals(&self) -> (Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
        self.host.usage_totals()
    }
    pub(super) fn cloud_rounds(&self) -> usize {
        self.host.cloud_rounds()
    }
}

// Ephemeral frontend-delivery handshake. The durable authority remains the
// Host ledger; this receipt only proves the exact returned output reached the
// originating conversation before the lineage is retired.
struct PendingEntry {
    conversation: String,
    run: u64,
    epoch: u64,
    output_digest: String,
    cancelled: bool,
    provider_attempt: String,
    expires: std::time::Instant,
    pending: PendingReturn,
}
static PENDING_RETURNS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, PendingEntry>>> =
    std::sync::OnceLock::new();
fn pending_returns() -> &'static std::sync::Mutex<std::collections::HashMap<String, PendingEntry>> {
    PENDING_RETURNS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}
// Drop stale worker leases before a new worker tries to acquire the same
// conversation. A stale receipt can never retire a durable lineage.
fn release_stale_returns(thread:&str,run:u64,epoch:u64) -> Result<(),String> {
    let now=std::time::Instant::now();
    let mut map=pending_returns().lock().map_err(|_|"Return receipt unavailable")?;
    map.retain(|_,e| !e.cancelled && e.expires>now && e.epoch==epoch
        && (e.conversation!=thread || e.run>=run));
    Ok(())
}
pub(crate) fn register_pending_return(
    conversation: &str,
    run: u64,
    epoch: u64,
    cancelled: bool,
    provider_attempt: String,
    pending: PendingReturn,
) -> Result<String, String> {
    let output_digest = crate::smartbridge_store::digest(pending.outcome.output.as_bytes());
    let token = uuid::Uuid::new_v4().to_string();
    let mut map = pending_returns()
        .lock()
        .map_err(|_| "Return receipt unavailable".to_owned())?;
    let now = std::time::Instant::now();
    map.retain(|_, entry| !entry.cancelled && now < entry.expires && entry.epoch==epoch);
    if map.len() >= 64 {
        return Err("Return receipt capacity reached".into());
    }
    map.insert(
        token.clone(),
        PendingEntry {
            conversation: conversation.to_owned(),
            run,
            epoch,
            output_digest,
            cancelled,
            provider_attempt,
            expires: now + std::time::Duration::from_secs(120),
            pending,
        },
    );
    Ok(token)
}
#[cfg(test)]
pub(crate) fn acknowledge_pending_return(
    token: &str,
    conversation: &str,
    epoch: u64,
    actual_text: &str,
) -> Result<(), String> {
    acknowledge_return_while(token,conversation,epoch,actual_text,None)
}
pub(super) fn acknowledge_return_while(
    token: &str, conversation: &str, epoch: u64, actual_text: &str, current: Option<&dyn Fn(u64)->bool>
) -> Result<(), String> {
    let mut map = pending_returns().lock().map_err(|_| "Return receipt unavailable".to_owned())?;
    map.retain(|_, entry| !entry.cancelled && std::time::Instant::now()<entry.expires);
    let valid = {
        let entry = map.get(token).ok_or("SB24 return receipt unavailable")?;
        !entry.cancelled
            && entry.conversation == conversation
            && entry.epoch == epoch
            && entry.output_digest == crate::smartbridge_store::digest(actual_text.as_bytes())
    };
    if !valid {
        return Err("SB24 return receipt mismatch".into());
    }
    let entry = map.get(token).ok_or("SB24 return receipt unavailable")?;
    let host = &entry.pending.host;
    let result = if let Some(check) = current {
        host.acknowledge_while(conversation,entry.run,actual_text,
            || std::time::Instant::now()<entry.expires && check(entry.run))
    } else {
        host.acknowledge_delivery(conversation,entry.run,actual_text)
    };
    result.map_err(|_| "SB23 delivery unconfirmed")?;
    map.remove(token);
    Ok(())
}

impl HarnessRunRegistry {
    pub(super) fn finish_for_delivery(&self, thread:&str, id:u64, epoch:u64) {
        if let Ok(mut state)=self.state.lock() {
            if let Some((run,token,registration))=state.runs.get(thread) {
                if *run!=id {return;}
                let valid=!token.is_cancelled() && *registration==Some((true,epoch));
                state.runs.remove(thread);
                if valid {
                    let now=std::time::Instant::now();
                    state.delivery.retain(|_,(_,_,expiry)|now<*expiry);
                    state.delivery.insert(thread.into(),(id,epoch,now+std::time::Duration::from_secs(120)));
                }
            }
        }
    }
    pub(super) fn can_deliver(&self,thread:&str,id:u64,epoch:u64)->bool {
        self.state.lock().is_ok_and(|state|state.delivery.get(thread)
            .is_some_and(|(run,e,expiry)| *run==id && *e==epoch && std::time::Instant::now()<*expiry))
    }
    fn sb23_token(&self, conversation: &str, run: u64, epoch: u64) -> Option<CancellationToken> {
        let state = self.state.lock().ok()?;
        let (id, token, registration) = state.runs.get(conversation)?;
        (*id == run && run != 0 && *registration == Some((true, epoch)) && !token.is_cancelled())
            .then(|| token.clone())
    }
}
impl DesktopExecution<'_> {
    /// Caller must supply the approved native decision and a qualified profile;
    /// never construct a Grant from the model, a UI DTO or an unreviewed listing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sb23_workspace_stage(
        &self,
        app: &tauri::AppHandle,
        browser: &Arc<BrowserStateHolder>,
        safety: &Arc<Mutex<DesktopSafetyGuard>>,
        approved: Run,
        grant: Grant,
        deadline: tokio::time::Instant,
        session: &mut Session,
        prompt: &str,
        raw: &str,
        opts: &RunOptions,
        lane: WorkspaceSelection,
        spill: usize,
        local: Option<(Arc<dyn ModelProvider>, String)>,
    ) -> Result<PendingReturn, String> {
        let stop = "No matching registered and admitted SB23 workspace run";
        if self.personal
            || self.public_search
            || self.trusted_process
            || self.job.is_some()
            || self.folders.is_none()
            || lane.browser_workspace_lane
            || lane.interactive_tool_lane
            || lane.external_browser_launch
            || lane.web_search_tool_lane
            || lane.workspace_wasi_lane
            || lane.wasi_execution_only_lane
            || lane.local_desktop_game_lane
            || opts.plan_gate_anchor.is_some()
            || opts.plan_approval.is_some()
            || opts.plan_step_observer.is_some()
            || opts.require_surface_progress
            || opts.explicit_level != Some(ExecutionLevel::L2)
            || opts.capabilities.names() != self.capabilities.names()
            || !Arc::ptr_eq(self.vault, &app.state::<DesktopVaultState>().vault)
        {
            return Err(stop.into());
        }
        let conversation = approved.conversation.clone();
        let epoch = approved.epoch;
        let run = approved.run;
        let cancel = app
            .state::<HarnessRunRegistry>()
            .sb23_token(&conversation, run, epoch)
            .ok_or(stop)?;
        let current_app = app.clone();
        let current_conversation = conversation.clone();
        let current = move || {
            let state = current_app.state::<DesktopVaultState>();
            state.is_unlocked_mirror()
                && state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst) == epoch
                && current_app
                    .state::<HarnessRunRegistry>()
                    .sb23_token(&current_conversation, run, epoch)
                    .is_some()
        };
        let limit = grant.limit;
        let workspace_digest = self.folders.ok_or(stop)?.sb23_digest()?;
        let host = Host::begin(
            self.vault.clone(),
            approved.clone(),
            grant,
            deadline,
            current,
            &workspace_digest,
        )
        .map_err(|_| stop)?;
        let execution = DesktopExecution {
            root: self.root,
            folders: self.folders,
            lease: self.lease,
            inventory: self.inventory,
            vault: self.vault,
            trail: self.trail,
            receipts: self.receipts,
            job: self.job,
            capabilities: self.capabilities,
            personal: self.personal,
            public_search: self.public_search,
            trusted_process: self.trusted_process,
            sb23_worker: Some(host.worker()),
        };
        let builder = execution.register_workspace_with_worker(
            self.builder()?,
            app,
            browser,
            safety,
            &conversation,
            spill,
            lane,
            host.worker(),
        )?;
        let outcome = sb22_native::run_admitted(
            self.vault.clone(),
            approved,
            host.clone(),
            builder,
            local,
            session,
            prompt,
            raw,
            opts,
            &cancel,
            limit,
        )
        .map_err(|e| e.to_string())?;
        Ok(PendingReturn { outcome, host })
    }

    /// Ordinary Chat entry point. It reuses the same Host ledger, Stage and
    /// Harness run as the reviewed workspace stage, but allows the browser,
    /// web, desktop and coding lanes that ordinary Chat exposes. The existing
    /// Harness permission, confirmation, sandbox and verification pipeline
    /// remains authoritative for every proposed call.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sb23_ordinary_stage(
        &self,
        app: &tauri::AppHandle,
        browser: &Arc<BrowserStateHolder>,
        safety: &Arc<Mutex<DesktopSafetyGuard>>,
        approved: Run,
        grant: Grant,
        deadline: tokio::time::Instant,
        session: &mut Session,
        prompt: &str,
        raw: &str,
        opts: &RunOptions,
        lane: WorkspaceSelection,
        spill: usize,
        local: Option<(Arc<dyn ModelProvider>, String)>,
        progress: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
        token_emitter: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    ) -> Result<PendingReturn, String> {
        let stop = "No matching registered and admitted ordinary Chat run";
        if self.personal
            || self.public_search
            || self.job.is_some()
            || self.folders.is_none()
            || lane.workspace_wasi_lane
            || lane.wasi_execution_only_lane
            || opts.plan_gate_anchor.is_some()
            || opts.plan_approval.is_some()
            || opts.plan_step_observer.is_some()
            || opts.require_surface_progress
            || opts.explicit_level != Some(ExecutionLevel::L2)
            || opts.capabilities.names() != self.capabilities.names()
            || !Arc::ptr_eq(self.vault, &app.state::<DesktopVaultState>().vault)
        {
            return Err(stop.into());
        }
        let conversation = approved.conversation.clone();
        let epoch = approved.epoch;
        let run = approved.run;
        let cancel = app
            .state::<HarnessRunRegistry>()
            .sb23_token(&conversation, run, epoch)
            .ok_or(stop)?;
        let current_app = app.clone();
        let current_conversation = conversation.clone();
        let current = move || {
            let state = current_app.state::<DesktopVaultState>();
            state.is_unlocked_mirror()
                && state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst) == epoch
                && current_app
                    .state::<HarnessRunRegistry>()
                    .sb23_token(&current_conversation, run, epoch)
                    .is_some()
        };
        let limit = grant.limit;
        let workspace_digest = self.folders.ok_or(stop)?.sb23_digest()?;
        release_stale_returns(&conversation,run,epoch)?;
        let host = Host::begin_with_progress(
            self.vault.clone(),
            approved.clone(),
            grant,
            deadline,
            current,
            &workspace_digest,
            progress,
            Some(app.clone()),
        )
        .map_err(|_| "This chat could not start a new tool run. Check Activity for unfinished work and verify the current provider and folder permissions. Nothing was sent for this step.")?;
        let execution = DesktopExecution {
            root: self.root,
            folders: self.folders,
            lease: self.lease,
            inventory: self.inventory,
            vault: self.vault,
            trail: self.trail,
            receipts: self.receipts,
            job: self.job,
            capabilities: self.capabilities,
            personal: self.personal,
            public_search: self.public_search,
            trusted_process: self.trusted_process,
            sb23_worker: Some(host.worker()),
        };
        let builder = execution.register_workspace_with_worker(
            self.builder()?,
            app,
            browser,
            safety,
            &conversation,
            spill,
            lane,
            host.worker(),
        )?;
        let outcome = sb22_native::run_admitted_with_emitter(
            self.vault.clone(),
            approved,
            host.clone(),
            builder,
            local,
            session,
            prompt,
            raw,
            opts,
            &cancel,
            limit,
            token_emitter,
        )
        .map_err(|e| e.to_string())?;
        Ok(PendingReturn { outcome, host })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delivery_cannot_execute_or_survive_replacement() {
        let registry=HarnessRunRegistry::new();
        let id=registry.state.lock().unwrap().register("conv",CancellationToken::new(),Some((true,5)));
        assert!(registry.sb23_token("conv",id,5).is_some());
        registry.finish_for_delivery("conv",id,5);
        assert!(registry.sb23_token("conv",id,5).is_none());
        assert!(registry.can_deliver("conv",id,5));
        assert!(!registry.can_deliver("other",id,5));
        assert!(!registry.can_deliver("conv",id,6));
        registry.state.lock().unwrap().register("conv",CancellationToken::new(),Some((true,5)));
        assert!(!registry.can_deliver("conv",id,5));
    }
    #[test]
    fn sb23_exact_ticket_epoch_thread_and_stop() {
        let r = HarnessRunRegistry::new();
        let id = r.chat_stop_tickets.issue("main", "thread-A", 17).unwrap();
        let claim = r
            .chat_stop_tickets
            .claim(&id, "main", "thread-A", 17)
            .unwrap();
        let epoch = std::sync::atomic::AtomicU64::new(17);
        let run = r
            .reserve("thread-A", claim.token(), true, 17, &epoch)
            .unwrap()
            .register()
            .unwrap();
        let bound = r.sb23_token("thread-A", run, 17).unwrap();
        assert!(r.sb23_token("thread-B", run, 17).is_none());
        assert!(r.sb23_token("thread-A", run, 18).is_none());
        assert!(r.sb23_token("thread-A", run + 1, 17).is_none());
        assert!(r.chat_stop_tickets.stop(&id, "main", "thread-A", 17));
        assert!(bound.is_cancelled());
        assert!(r.sb23_token("thread-A", run, 17).is_none());
    }
    #[test]
    fn sb23_replacement_and_legacy_cannot_continue_old_stage() {
        let r = HarnessRunRegistry::new();
        let epoch = std::sync::atomic::AtomicU64::new(4);
        let a = r
            .reserve("thread-A", CancellationToken::new(), true, 4, &epoch)
            .unwrap()
            .register()
            .unwrap();
        let old = r.sb23_token("thread-A", a, 4).unwrap();
        let b = r
            .reserve("thread-A", CancellationToken::new(), false, 4, &epoch)
            .unwrap()
            .register()
            .unwrap();
        assert!(old.is_cancelled());
        assert!(r.sb23_token("thread-A", a, 4).is_none());
        assert!(r.sb23_token("thread-A", b, 4).is_none());
    }
}
