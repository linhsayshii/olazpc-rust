//! `CoreEngine` commands for "Đồng bộ tin nhắn" (`olaz_core::phone_sync`, ADR-040). The card's state comes back
//! through [`CoreHost::phone_sync_changed`], the log lines through [`CoreHost::engine_log`].

use std::sync::{Arc, OnceLock, Weak};

use olaz_core::phone_sync::{PhoneSyncRunner, TransferPhase, TransferState};
use olaz_core::{CoreHandle, SessionEffectRunner};
use olaz_net::ReqwestTransport;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::core::{CoreEngine, CoreHost};
use crate::error::CoreError;
use crate::runtime::run;

/// Filled once the core exists; weak, or the core would keep itself alive.
pub(crate) type PhoneSyncSlot = Arc<OnceLock<Weak<PhoneSyncRunner<ReqwestTransport>>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PhoneSyncPhaseRecord {
    Idle,
    WaitingForPhone,
    Transferring,
    Finished,
    Failed,
}

/// What the sync card shows (`olaz_core::phone_sync::TransferState`).
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PhoneSyncStateRecord {
    pub phase: PhoneSyncPhaseRecord,
    /// 0...1 over the whole transfer.
    pub progress: f64,
    /// 1 conversation list, 2 messages from the phone, 3 messages from the servers.
    pub stage: u8,
    /// 0...1 within the stage.
    pub stage_progress: f64,
    pub synced_conversations: u64,
    pub total_conversations: Option<u64>,
    pub received_messages: u64,
    /// The line to show.
    pub message: String,
    /// Official error name of a failed transfer.
    pub error_name: Option<String>,
}

impl From<TransferState> for PhoneSyncStateRecord {
    fn from(s: TransferState) -> Self {
        Self {
            phase: match s.phase {
                TransferPhase::Idle => PhoneSyncPhaseRecord::Idle,
                TransferPhase::WaitingForPhone => PhoneSyncPhaseRecord::WaitingForPhone,
                TransferPhase::Transferring => PhoneSyncPhaseRecord::Transferring,
                TransferPhase::Finished => PhoneSyncPhaseRecord::Finished,
                TransferPhase::Failed => PhoneSyncPhaseRecord::Failed,
            },
            progress: s.progress,
            stage: s.stage,
            stage_progress: s.stage_progress,
            synced_conversations: s.synced_conversations as u64,
            total_conversations: s.total_conversations.map(|n| n as u64),
            received_messages: s.received_messages as u64,
            message: s.message,
            error_name: s.error.map(str::to_owned),
        }
    }
}

/// The core's phone sync, with a task that hands its state and log lines to `host` until it is dropped.
pub(crate) fn runner(
    effects: &SessionEffectRunner<ReqwestTransport>,
    core: &Arc<CoreHandle>,
    host: Arc<dyn CoreHost>,
    runtime: Handle,
) -> Arc<PhoneSyncRunner<ReqwestTransport>> {
    let (log, mut lines) = mpsc::unbounded_channel();
    let sync = PhoneSyncRunner::new(
        Arc::clone(effects.api()),
        Arc::clone(effects.ws_driver()),
        effects.shared_store_slot(),
        Arc::clone(core),
        runtime.clone(),
        move |line| {
            let _ = log.send(line);
        },
    );
    let mut states = sync.watch();
    runtime.spawn(async move {
        loop {
            tokio::select! {
                biased;
                Some(line) = lines.recv() => host.engine_log(line).await,
                Ok(()) = states.changed() => {
                    let state = states.borrow_and_update().clone();
                    host.phone_sync_changed(state.into()).await;
                }
                else => break,
            }
        }
    });
    sync
}

#[uniffi::export]
impl CoreEngine {
    /// Starts a sync from the phone, replacing one that runs. `utc_offset_secs` is the local time zone, for the
    /// dates inside info lines.
    pub fn start_phone_sync(&self, utc_offset_secs: i32) {
        self.phone_sync.start(utc_offset_secs);
    }

    /// Stops the sync and tells the phone. What already arrived stays.
    pub async fn cancel_phone_sync(&self) -> Result<(), CoreError> {
        let sync = Arc::clone(&self.phone_sync);
        run(async move { sync.cancel().await }).await
    }
}
