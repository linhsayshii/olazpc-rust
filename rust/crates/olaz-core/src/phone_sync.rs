//! "Đồng bộ tin nhắn": fetches the old messages from the Zalo app on the phone ("transfer-sync-v2").
//!
//! 1. Ask for the phone's conversation list (the user presses "Đồng bộ ngay" on the phone).
//! 2. Ask for the messages, a few dozen conversations per request.
//! 3. Fetch what the servers still have: pending messages, "Cloud của tôi" and the groups.
//!
//! Ported from the Swift `ZaloEngine+Transfer.swift` it replaced; the formats and waiting rules are in `olaz-sync`. It runs off the actor
//! (ADR-033, ADR-040): nothing in [`crate::CoreState`] reads the transfer, which only sends
//! [`Command::PhoneSync`].

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use olaz_api::{ApiError, ZaloApi};
use olaz_net::Transport;
use olaz_store::{SaveOptions, Store};
use olaz_sync::message::{Clock, Placement, build_chat_message};
use olaz_sync::plan::{PARTITIONS_PER_REQUEST, Partition, build_plan};
use olaz_sync::proto::SyncConversation;
use olaz_sync::session::{
    ACK_BUSY, AckFailure, BatchRef, PhoneAnswer, PhoneSync, Progress, ReceivedMessage, Wait,
    WaitOutcome, ack_failure,
};
use olaz_sync::stats::ShapeStats;
use olaz_wire::{ChatMessage, extract_profiles_map, group_conv_id, sanitize_profile_uid};
use serde_json::{Map, Value, json};
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, sleep};

use crate::actor::CoreHandle;
use crate::effect::OpResult;
use crate::input::Command;
use crate::messages::to_db_stored;
use crate::reduce::bootstrap::ALIASES_AUTH_EXPIRED_REASON;
use crate::reduce::classify::MobileSyncEvent;
use crate::reduce::phone_sync::SyncWrite;
use crate::runner::{SharedStoreSlot, WsDriver};

const CMD_REQUEST: u16 = 590;
const CMD_ACK_DELETE: u16 = 591;
/// Reasons of [`CMD_ACK_DELETE`].
const DONE: i64 = 0;
const STOPPED: i64 = 2;

const CONNECT_LIMIT: Duration = Duration::from_secs(8);
const RECONNECT_LIMIT: Duration = Duration::from_secs(45);
const TEMP_KEY_LIMIT: Duration = Duration::from_secs(1);
const REQUEST_ACK_LIMIT: Duration = Duration::from_secs(12);
const DELETE_ACK_LIMIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(80);

const DOWNLOAD_LIMIT: Duration = Duration::from_secs(60);
/// Waits before the second and third try (as zalux-r). Swift tries once and loses the batch.
const DOWNLOAD_RETRIES: [Duration; 2] = [Duration::from_millis(400), Duration::from_millis(1200)];
/// Batches downloaded, opened and stored at the same time.
const PARALLEL_BATCHES: usize = 6;
/// A batch this large on an empty store skips the locked/readable twin lookups.
const BULK_BATCH: usize = 50;
/// Unknown senders looked up per batch.
const PROFILES_PER_BATCH: usize = 150;
const SAVE_LIST_EVERY: Duration = Duration::from_millis(800);
/// Groups whose server history is fetched at the same time, and messages of each.
const PARALLEL_GROUPS: usize = 8;
const HISTORY_COUNT: i64 = 50;

const IDENTITY_KEY: &str = "syncIdentityKey";
const OFFERED_KEY: &str = "didOfferInitialSync";
/// With this many messages at hand, the account does not need the offer.
const ENOUGH_MESSAGES: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransferPhase {
    /// Never started, or cancelled.
    #[default]
    Idle,
    /// The user has to confirm on the phone.
    WaitingForPhone,
    Transferring,
    Finished,
    Failed,
}

/// What the sync card shows (Swift `MessageTransferState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransferState {
    pub phase: TransferPhase,
    /// 0...1 over the whole transfer.
    pub progress: f64,
    /// 1 conversation list, 2 messages from the phone, 3 messages from the servers.
    pub stage: u8,
    /// 0...1 within the stage.
    pub stage_progress: f64,
    pub synced_conversations: usize,
    pub total_conversations: Option<usize>,
    pub received_messages: usize,
    /// The line to show.
    pub message: String,
    /// Official error name of a failed transfer.
    pub error: Option<&'static str>,
}

/// Vietnamese text of a failed transfer (Swift `transferErrorText`, the names this module gives).
#[must_use]
pub fn transfer_error_text(name: &str) -> &'static str {
    match name {
        "REQUEST_SOCKET_CLOSED" => "Không có kết nối mạng. Hãy kiểm tra mạng rồi thử lại.",
        "MOBILE_BUSY" => "Điện thoại đang bận. Hãy thử lại sau ít phút.",
        "USER_REJECT_BACKUP" => "Yêu cầu đồng bộ đã bị từ chối trên điện thoại.",
        "USER_DONT_CONFIRM" => "Điện thoại chưa xác nhận yêu cầu đồng bộ.",
        "DOWNLOAD_TIMEOUT" => "Quá trình đồng bộ bị gián đoạn do quá thời gian chờ.",
        _ => "Đồng bộ không thành công.",
    }
}

/// Why a transfer ended early, as an official error name.
type Stop = &'static str;

/// The message request that is running.
#[derive(Default)]
struct Running {
    sync_id: String,
    progress: Progress,
    label: String,
    /// Messages and conversations of the requests before it.
    messages_before: usize,
    convs_before: HashSet<String>,
}

/// State of one transfer.
#[derive(Default)]
struct Transfer {
    sync: PhoneSync,
    answer: Option<PhoneAnswer>,
    /// Global id → newest message time, from the phone's conversation list.
    phone_ts: HashMap<String, u64>,
    running: Running,
    /// The store had no message before.
    store_was_empty: bool,
    looked_up: HashSet<String>,
    utc_offset_secs: i32,
    /// Messages that arrived but were lost: the transfer ends as failed.
    lost: Option<Stop>,
    list_saved_at: Option<Instant>,
    stats: ShapeStats,
    batches: JoinSet<()>,
}

/// Runs transfers for the signed-in account. One per core; [`Self::cancel`] before signing out.
pub struct PhoneSyncRunner<T: Transport + 'static> {
    api: Arc<ZaloApi<T>>,
    ws: Arc<dyn WsDriver>,
    store: SharedStoreSlot,
    core: Arc<CoreHandle>,
    runtime: Handle,
    /// Writes a line to `engine.log`: counts and shapes only (ADR-008).
    log: Box<dyn Fn(String) + Send + Sync>,
    state: watch::Sender<TransferState>,
    transfer: Mutex<Transfer>,
    task: Mutex<Option<AbortHandle>>,
    slots: Arc<Semaphore>,
}

impl<T: Transport + 'static> PhoneSyncRunner<T> {
    #[must_use]
    pub fn new(
        api: Arc<ZaloApi<T>>,
        ws: Arc<dyn WsDriver>,
        store: SharedStoreSlot,
        core: Arc<CoreHandle>,
        runtime: Handle,
        log: impl Fn(String) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            api,
            ws,
            store,
            core,
            runtime,
            log: Box::new(log),
            state: watch::Sender::default(),
            transfer: Mutex::default(),
            task: Mutex::default(),
            slots: Arc::new(Semaphore::new(PARALLEL_BATCHES)),
        })
    }

    /// The card's state and every change of it.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<TransferState> {
        self.state.subscribe()
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        lock(&self.task).as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Whether to offer the first sync now (Swift `offerFirstLoginTransferIfNeeded`). `true` once per account,
    /// or whenever `force`d by a fresh login.
    pub async fn take_offer(&self, force: bool) -> bool {
        if self.is_running() {
            return false;
        }
        let offered = self
            .with_store(|store| {
                let offered = store.get_preference_string(OFFERED_KEY).ok().flatten();
                let _ = store.set_preference_string(OFFERED_KEY, "1");
                offered.as_deref() == Some("1")
            })
            .await;
        if force {
            return true;
        }
        let windows = self.core.full_snapshot().await.map(|s| s.messages.windows);
        let loaded: usize = windows.iter().flat_map(|w| w.values().map(Vec::len)).sum();
        offered != Some(true) && loaded < ENOUGH_MESSAGES
    }

    /// Starts a transfer, replacing one that runs. `utc_offset_secs`: the local time zone, for the dates inside
    /// info lines.
    pub fn start(self: &Arc<Self>, utc_offset_secs: i32) {
        let mut task = lock(&self.task);
        if let Some(old) = task.take() {
            old.abort();
        }
        {
            // The one-time key of this login stays usable until a request has sent it.
            let mut transfer = self.transfer();
            let mut sync = std::mem::take(&mut transfer.sync);
            sync.finish_all();
            *transfer = Transfer {
                sync,
                utc_offset_secs,
                ..Transfer::default()
            };
        }
        self.state.send_replace(TransferState {
            phase: TransferPhase::Transferring,
            progress: 0.04,
            stage: 1,
            stage_progress: 0.1,
            message: "Đang chuẩn bị danh sách hội thoại…".to_owned(),
            ..TransferState::default()
        });
        let this = Arc::clone(self);
        let run = self.runtime.spawn(async move {
            let result = this.run().await;
            let stats = this.transfer().stats.log_lines();
            for line in stats {
                this.log(line);
            }
            if let Err(name) = result {
                this.log(format!("sync-v2: transfer failed name={name}"));
                this.state.send_modify(|s| {
                    s.phase = TransferPhase::Failed;
                    s.message = transfer_error_text(name).to_owned();
                    s.error = Some(name);
                });
            }
            this.drop_requests().await;
        });
        *task = Some(run.abort_handle());
    }

    /// Stops the transfer and tells the phone. What already arrived stays.
    pub async fn cancel(&self) {
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
        self.state.send_replace(TransferState::default());
        self.drop_requests().await;
    }

    async fn drop_requests(&self) {
        let ids = {
            let mut transfer = self.transfer();
            transfer.batches.abort_all();
            transfer.sync.finish_all()
        };
        for id in ids {
            self.ack_delete(&id, STOPPED).await;
        }
    }

    fn transfer(&self) -> MutexGuard<'_, Transfer> {
        lock(&self.transfer)
    }

    fn log(&self, line: String) {
        (self.log)(line);
    }

    /// Runs `f` on the account's store, off the async threads. `None`: no store.
    async fn with_store<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Store) -> R + Send + 'static,
    ) -> Option<R> {
        let store = lock(&self.store).clone()?;
        let run = self.runtime.spawn_blocking(move || f(&mut lock(&store)));
        run.await.ok()
    }

    async fn write(&self, write: SyncWrite) {
        self.core.request_unit(Command::PhoneSync(write)).await;
    }

    // MARK: - The transfer

    async fn run(self: &Arc<Self>) -> Result<(), Stop> {
        let (identity, had_messages) = self
            .with_store(|store| {
                let identity = store.get_preference_data(IDENTITY_KEY).ok().flatten();
                (identity, store.has_any_messages().unwrap_or(true))
            })
            .await
            .unwrap_or((None, true));
        {
            let mut transfer = self.transfer();
            if let Some(json) = identity {
                transfer.sync.load_identity(&json);
            }
            transfer.store_was_empty = !had_messages;
        }

        // A dead session must not make the phone ask the user.
        if let Err(e) = self.api.fetch_aliases().await
            && e.is_auth_error()
        {
            self.core.send(Command::SessionExpired {
                reason: ALIASES_AUTH_EXPIRED_REASON.to_owned(),
            });
            return Err("SESSION_EXPIRED");
        }
        self.core.request_unit(Command::PerformContactsSync).await;
        let me = self.my_uid();
        if let Ok(own) = self.api.encrypt_global_ids(std::slice::from_ref(&me)).await
            && let Some(id) = own.get(&me)
        {
            self.transfer().sync.set_own_global_id(id);
        }

        if !self.wait_until(CONNECT_LIMIT, || self.ws.is_authed()).await {
            self.log("sync-v2: phone sync skipped reason=ws_not_authed".to_owned());
        }
        let from_phone = self.sync_from_phone().await;
        if let Err(stop @ ("USER_REJECT_BACKUP" | "MOBILE_BUSY" | "USER_DONT_CONFIRM")) = from_phone
        {
            return Err(stop);
        }
        self.sync_from_servers().await;
        // The phone's part stopped early: what arrived stays, but the transfer is not complete.
        from_phone?;
        let lost = self.transfer().lost;
        lost.map_or(Ok(()), Err)?;

        let count = match self.core.full_snapshot().await {
            Some(snapshot) => snapshot.conversations.conversations.len(),
            None => 0,
        };
        let from_phone = self.transfer().running.messages_before;
        self.state.send_modify(|s| {
            s.phase = TransferPhase::Finished;
            s.progress = 1.0;
            s.stage_progress = 1.0;
            s.synced_conversations = count;
            s.total_conversations = Some(count);
            s.message = match from_phone {
                0 => "Đồng bộ hoàn tất.".to_owned(),
                n => format!("Đồng bộ hoàn tất ({n} tin nhắn từ điện thoại)."),
            };
        });
        Ok(())
    }

    async fn sync_from_phone(self: &Arc<Self>) -> Result<(), Stop> {
        if !self.ws.is_authed().await {
            return Err("REQUEST_SOCKET_CLOSED");
        }
        // Right after a login the server still has to send the one-time key.
        self.wait_until(TEMP_KEY_LIMIT, || async {
            self.transfer().sync.has_temp_key()
        })
        .await;

        let answered = self.sync_conversations().await?;
        let plan = self.plan().await;
        let total = plan.len();
        self.log(format!("sync-v2: msg plan_partitions={total}"));
        self.sync_messages(&plan, answered).await
    }

    /// Stage 1. `true`: the phone answered. Without its list, the known conversations are asked for.
    async fn sync_conversations(self: &Arc<Self>) -> Result<bool, Stop> {
        self.state.send_modify(|s| {
            s.phase = TransferPhase::WaitingForPhone;
            s.progress = 0.06;
            s.stage_progress = 0.05;
            s.message = "Mở Zalo trên điện thoại và bấm “Đồng bộ ngay”.".to_owned();
        });
        let device = self.api.client().snapshot().computer_name;
        let request = self.transfer().sync.request_conversations(&device, 0);
        let Ok((sync_id, body)) = request else {
            self.log("sync-v2: conv request register failed".to_owned());
            return Ok(false);
        };
        self.save_identity().await;
        let code = self.send(CMD_REQUEST, body, REQUEST_ACK_LIMIT).await;
        self.log(format!("sync-v2: conv request ack_code={code}"));
        if code != 0 {
            self.transfer().sync.finish(&sync_id);
            return Ok(false);
        }
        self.wait_for_request(&sync_id, false).await?;
        Ok(true)
    }

    /// The conversations to ask for: the listed ones, then the groups and friends without a message yet.
    async fn plan(&self) -> Vec<Partition> {
        let Some(state) = self.core.full_snapshot().await else {
            return Vec::new();
        };
        let listed = state.conversations.conversations.iter();
        let groups = state.contacts.groups.iter().map(|g| (g.id.clone(), true));
        let friends = state.contacts.friends.iter().map(|f| (f.id.clone(), false));
        let threads: Vec<(String, bool)> = listed
            .map(|c| (c.id.clone(), c.is_group))
            .chain(groups)
            .chain(friends)
            .collect();

        let mut users: HashMap<_, _> = state.contacts.friend_global_ids.into_iter().collect();
        let missing: Vec<String> = threads
            .iter()
            .filter(|(id, is_group)| !is_group && !users.contains_key(id))
            .map(|(id, _)| id.clone())
            .collect();
        if let Ok(found) = self.api.encrypt_global_ids(&missing).await
            && !found.is_empty()
        {
            let global_ids = found.iter().map(|(u, g)| (g.clone(), u.clone())).collect();
            self.write(SyncWrite::Identities {
                profiles: Map::new(),
                global_ids,
            })
            .await;
            users.extend(found);
        }
        let phone_ts = self.transfer().phone_ts.clone();
        build_plan(
            &threads,
            &users,
            &group_global_ids(&state.groups.details_json),
            state.session.self_conversation_id.as_deref(),
            &phone_ts,
        )
        .partitions
    }

    /// Stage 2.
    async fn sync_messages(
        self: &Arc<Self>,
        plan: &[Partition],
        mut answered: bool,
    ) -> Result<(), Stop> {
        let device = self.api.client().snapshot().computer_name;
        let (mut size, mut done, mut resends) = (PARTITIONS_PER_REQUEST, 0, 0);
        // Request 0 was the conversation list.
        let (mut ussidx, mut finished) = (1, 0);
        while done < plan.len() {
            if !self
                .wait_until(RECONNECT_LIMIT, || self.ws.is_authed())
                .await
            {
                self.log(format!(
                    "sync-v2: stage2 stop reason=ws_not_authed done={done}/{}",
                    plan.len()
                ));
                return Err("REQUEST_SOCKET_CLOSED");
            }
            let part = &plan[done..plan.len().min(done + size)];
            // Whoever wrote in a group is found when the messages arrive.
            let uid_of = part
                .iter()
                .filter(|p| !p.is_group)
                .map(|p| (p.global_id.clone(), p.conv_id.clone()))
                .collect();
            let request = self
                .transfer()
                .sync
                .request_messages(part, uid_of, &device, ussidx);
            let Ok((sync_id, body)) = request else {
                return Err("REGISTER_FAILED");
            };
            ussidx += 1;
            let label = match finished + (plan.len() - done).div_ceil(size) {
                1 => "Đang nhận dữ liệu tin nhắn từ điện thoại…".to_owned(),
                all => format!("Đang nhận tin nhắn từ điện thoại ({}/{all})…", finished + 1),
            };
            {
                let running = &mut self.transfer().running;
                running.sync_id.clone_from(&sync_id);
                running.label = label;
                running.progress = Progress {
                    total: plan.len(),
                    before: done,
                    current: part.len(),
                };
            }

            let code = self.send(CMD_REQUEST, body, REQUEST_ACK_LIMIT).await;
            self.log(format!(
                "sync-v2: msg request parts={} ack_code={code}",
                part.len()
            ));
            if code != 0 {
                self.transfer().sync.finish(&sync_id);
                let connected = self.ws.is_authed().await;
                match ack_failure(code, connected, size, resends) {
                    AckFailure::Resend => resends += 1,
                    AckFailure::Shrink(smaller) => size = smaller,
                    AckFailure::Fail if !connected => return Err("REQUEST_SOCKET_CLOSED"),
                    AckFailure::Fail if code == ACK_BUSY => return Err("MOBILE_BUSY"),
                    AckFailure::Fail => return Err("NET_ERROR"),
                }
                continue;
            }
            resends = 0;
            done += part.len();
            finished += 1;
            if answered {
                self.show_running();
            }
            self.wait_for_request(&sync_id, answered).await?;
            answered = true;
        }
        Ok(())
    }

    /// Waits until the phone is done with a request and its batches are stored, then ends it on both sides.
    async fn wait_for_request(&self, sync_id: &str, answered: bool) -> Result<(), Stop> {
        let mut wait = Wait::new(Instant::now().into_std(), answered);
        let (outcome, reason) = loop {
            sleep(POLL).await;
            let transfer = self.transfer();
            let snapshot = transfer.sync.snapshot(sync_id);
            if let Some(end) = wait.step(
                transfer.answer,
                snapshot.as_ref(),
                Instant::now().into_std(),
            ) {
                break end;
            }
        };
        // Downloads that are still on their way end by themselves (time limits).
        let snapshot = loop {
            let snapshot = self.transfer().sync.snapshot(sync_id).unwrap_or_default();
            if snapshot.in_flight == 0 {
                break snapshot;
            }
            sleep(POLL).await;
        };
        self.log(format!(
            "sync-v2: request done msgs={} convs={} reason={reason}",
            snapshot.imported,
            snapshot.conv_ids.len()
        ));
        {
            let mut transfer = self.transfer();
            if transfer.running.sync_id == sync_id {
                transfer.running.messages_before += snapshot.imported;
                transfer.running.convs_before.extend(snapshot.conv_ids);
            }
            transfer.sync.finish(sync_id);
        }
        self.ack_delete(sync_id, DONE).await;
        match outcome {
            WaitOutcome::Completed => Ok(()),
            WaitOutcome::Rejected => Err("USER_REJECT_BACKUP"),
            WaitOutcome::Busy => Err("MOBILE_BUSY"),
            WaitOutcome::Unconfirmed => Err("USER_DONT_CONFIRM"),
        }
    }

    /// Stage 3.
    async fn sync_from_servers(&self) {
        let mut received = self.core.drain_chat_polling(5, false).await as usize;
        if let Ok(recent) = self.api.fetch_preload_conversations(&[]).await {
            received += self.apply(recent, None).await;
        }
        let Some(state) = self.core.full_snapshot().await else {
            return;
        };
        let cloud = state.session.self_conversation_id.filter(|c| !c.is_empty());
        let groups: Vec<String> = state.contacts.groups.into_iter().map(|g| g.id).collect();
        if let Some(conv_id) = cloud
            && let Ok(page) = fetch_history(&self.api, &conv_id).await
        {
            received += self.apply(page, Some(conv_id)).await;
        }
        self.state.send_modify(|s| s.received_messages += received);

        let mut done = 0;
        for some in groups.chunks(PARALLEL_GROUPS) {
            let mut pages = JoinSet::new();
            for id in some {
                let (api, id) = (Arc::clone(&self.api), id.clone());
                let fetch = async move { (fetch_history(&api, &id).await, id) };
                pages.spawn_on(fetch, &self.runtime);
            }
            let mut received = 0;
            while let Some(page) = pages.join_next().await {
                if let Ok((Ok(page), id)) = page {
                    received += self.apply(page, Some(id)).await;
                }
            }
            done += some.len();
            let ratio = done as f64 / groups.len() as f64;
            self.state.send_modify(|s| {
                s.phase = TransferPhase::Transferring;
                s.stage = 3;
                s.stage_progress = ratio;
                s.progress = 0.75 + ratio * 0.22;
                s.received_messages += received;
                s.message = format!("Đang tải lịch sử nhóm & Cloud ({done}/{})…", groups.len());
            });
        }
        for command in [
            Command::ResolveMissingNames,
            Command::EnsureKnownContacts,
            Command::PersistConversations,
        ] {
            self.core.request_unit(command).await;
        }
    }

    /// Applies a server page of messages. Returns how many events it had.
    async fn apply(&self, payload: Map<String, Value>, conv_id: Option<String>) -> usize {
        let command = Command::ApplyBatchDirect {
            payload,
            default_cmd: 0,
            is_group_hint: conv_id.as_deref().map(olaz_wire::is_group_id),
            fallback_conv_id: conv_id,
            increment_unread: false,
            notify_incoming: false,
            persist_conversations: true,
            probe_freshness: false,
            now_ms: Some(self.api.client().now_ms()),
        };
        match self.core.request(command).await {
            Some(OpResult::Int(n)) => usize::try_from(n).unwrap_or(0),
            _ => 0,
        }
    }

    // MARK: - What the phone sends

    /// The phone's answers and batches (`Host::mobile_sync`).
    pub fn on_events(self: &Arc<Self>, events: Vec<MobileSyncEvent>) {
        for event in events {
            let answer = match event {
                MobileSyncEvent::TransferAfterLogin { temp_key } => {
                    self.log(format!(
                        "sync-v2: transfer_after_login temp_key_len={}",
                        temp_key.len()
                    ));
                    self.transfer().sync.set_temp_key(&temp_key);
                    continue;
                }
                MobileSyncEvent::WaitingConfirmOnPhone { .. } => {
                    self.update(|s| {
                        s.phase = TransferPhase::WaitingForPhone;
                        s.message = "Mở Zalo trên điện thoại và chọn Đồng bộ ngay.".to_owned();
                    });
                    continue;
                }
                MobileSyncEvent::UploadBatch {
                    sync_id,
                    url,
                    batch_type,
                    idx,
                    is_last,
                } => {
                    let batch = BatchRef {
                        batch_type,
                        idx,
                        is_last,
                    };
                    self.take_batch(sync_id, url, batch);
                    continue;
                }
                MobileSyncEvent::UserConfirmed => PhoneAnswer::Accepted,
                MobileSyncEvent::UserRejected => PhoneAnswer::Rejected,
                MobileSyncEvent::MobileBusy => PhoneAnswer::Busy,
            };
            self.transfer().answer = Some(answer);
            if answer == PhoneAnswer::Accepted {
                self.update(|s| {
                    s.phase = TransferPhase::Transferring;
                    s.stage = 2;
                    s.progress = s.progress.max(0.14);
                    s.message = "Đang nhận dữ liệu tin nhắn từ điện thoại…".to_owned();
                });
            }
        }
    }

    /// Changes the card of a running transfer.
    fn update(&self, f: impl FnOnce(&mut TransferState)) {
        if self.is_running() {
            self.state.send_modify(f);
        }
    }

    fn take_batch(self: &Arc<Self>, sync_id: String, url: String, batch: BatchRef) {
        let mut transfer = self.transfer();
        // Someone else's request, or an old one: touch nothing.
        if !transfer
            .sync
            .batch_started(&sync_id, Instant::now().into_std())
        {
            return;
        }
        let this = Arc::clone(self);
        let work = async move {
            let _slot = this.slots.acquire().await;
            match this.download(&url).await {
                Some(blob) => this.store_batch(&sync_id, batch, blob).await,
                None => {
                    this.transfer().lost = Some("DOWNLOAD_TIMEOUT");
                    this.log("sync-v2: batch download failed".to_owned());
                }
            }
            this.transfer()
                .sync
                .batch_finished(&sync_id, Instant::now().into_std());
        };
        while transfer.batches.try_join_next().is_some() {}
        transfer.batches.spawn_on(work, &self.runtime);
    }

    async fn download(&self, url: &str) -> Option<Vec<u8>> {
        let client = self.api.client();
        for wait in DOWNLOAD_RETRIES {
            if let Ok(blob) = client.download_sync_batch(url, DOWNLOAD_LIMIT).await {
                return Some(blob);
            }
            sleep(wait).await;
        }
        client.download_sync_batch(url, DOWNLOAD_LIMIT).await.ok()
    }

    async fn store_batch(self: &Arc<Self>, sync_id: &str, batch: BatchRef, blob: Vec<u8>) {
        let (this, id, me) = (Arc::clone(self), sync_id.to_owned(), self.my_uid());
        // Decrypting and unpacking thousands of messages is work for a blocking thread.
        let open = self.runtime.spawn_blocking(move || {
            let now = Instant::now().into_std();
            this.transfer().sync.receive(&id, batch, blob, &me, now)
        });
        let Ok(received) = open.await else { return };
        for line in received.log {
            self.log(line);
        }
        if !received.conversations.is_empty() {
            self.store_conversations(received.conversations).await;
        }
        if !received.messages.is_empty() {
            self.store_messages(received.messages).await;
            self.show_running();
        }
    }

    async fn store_conversations(&self, list: Vec<SyncConversation>) {
        for c in &list {
            let mut transfer = self.transfer();
            let newest = transfer.phone_ts.entry(c.global_id.clone()).or_default();
            *newest = (*newest).max(c.last_ts);
        }
        let Some(state) = self.core.full_snapshot().await else {
            return;
        };
        let group_ids = group_global_ids(&state.groups.details_json);
        let conv_of: HashMap<&str, String> = group_ids
            .iter()
            .map(|(id, global_id)| (global_id.as_str(), group_conv_id(id)))
            .collect();
        let people: Vec<String> = list
            .iter()
            .filter(|c| !c.is_group)
            .map(|c| c.global_id.clone())
            .collect();
        let uid_of = self
            .api
            .decrypt_global_ids(&people)
            .await
            .unwrap_or_default();
        let found = list
            .iter()
            .filter_map(|c| {
                let conv_id = match c.is_group {
                    true => conv_of.get(c.global_id.as_str()),
                    false => uid_of.get(&c.global_id),
                };
                Some((
                    conv_id.filter(|id| !id.is_empty())?.clone(),
                    i64::try_from(c.last_ts).ok()?,
                ))
            })
            .collect();
        self.write(SyncWrite::Identities {
            profiles: Map::new(),
            global_ids: uid_of,
        })
        .await;
        self.write(SyncWrite::Conversations(found)).await;
        self.core.request_unit(Command::ResolveMissingNames).await;
    }

    async fn store_messages(self: &Arc<Self>, list: Vec<ReceivedMessage>) {
        let mut global_ids = HashSet::new();
        for item in &list {
            if item.is_group && !item.is_mine {
                global_ids.insert(item.message.sender_id.clone());
            }
            if let Some(meta) = &item.message.meta {
                global_ids.extend(meta.mentions.iter().map(|m| m.uid.clone()));
                global_ids.extend(meta.quote.iter().map(|q| q.owner_id.clone()));
            }
        }
        global_ids.retain(|id| !id.is_empty() && id != "-1");
        let global_ids: Vec<String> = global_ids.into_iter().collect();
        let uid_of = self
            .api
            .decrypt_global_ids(&global_ids)
            .await
            .unwrap_or_default();
        self.look_up(&uid_of).await;

        let this = Arc::clone(self);
        let build = self
            .runtime
            .spawn_blocking(move || this.save(&list, uid_of));
        let Ok(messages) = build.await else { return };
        let persist = {
            let mut transfer = self.transfer();
            let due = transfer
                .list_saved_at
                .is_none_or(|at| at.elapsed() >= SAVE_LIST_EVERY);
            if due {
                transfer.list_saved_at = Some(Instant::now());
            }
            due
        };
        self.write(SyncWrite::Messages { messages, persist }).await;
    }

    /// Fetches the names of senders nobody knows yet, each once.
    async fn look_up(&self, uid_of: &HashMap<String, String>) {
        let known = self.core.identity_snapshot();
        let unknown: Vec<String> = {
            let mut transfer = self.transfer();
            uid_of
                .values()
                .filter_map(|uid| sanitize_profile_uid(uid))
                .filter(|uid| known.lookup_person(uid).is_none())
                .filter(|uid| transfer.looked_up.insert(uid.clone()))
                .take(PROFILES_PER_BATCH)
                .collect()
        };
        if uid_of.is_empty() {
            return;
        }
        let profiles = match self.api.fetch_profiles(&unknown).await {
            Ok(raw) => extract_profiles_map(&raw),
            Err(_) => Map::new(),
        };
        self.write(SyncWrite::Identities {
            profiles,
            global_ids: uid_of.clone(),
        })
        .await;
    }

    /// Builds the messages and writes them to the store. Blocking.
    fn save(&self, list: &[ReceivedMessage], uid_of: HashMap<String, String>) -> Vec<ChatMessage> {
        let people = self.core.identity_snapshot();
        let look_up = |uid: &str| people.lookup_person(uid);
        let account = self.api.client().account();
        let clock = Clock {
            now_ms: self.api.client().now_ms(),
            utc_offset_secs: self.transfer().utc_offset_secs,
        };
        let mut stats = ShapeStats::default();
        let (mut messages, mut rows) = (Vec::new(), Vec::new());
        for item in list {
            // The global id stays when it cannot be resolved: opening the chat tries again.
            let sender_uid = uid_of.get(&item.sender_uid).unwrap_or(&item.sender_uid);
            let sender = match item.is_mine {
                true => None,
                false => look_up(sender_uid),
            };
            let built = build_chat_message(
                &item.message,
                &Placement {
                    conv_id: &item.conv_id,
                    sender_uid,
                    sender_name: sender.as_ref().map_or("", |s| &s.name),
                    sender_avatar: sender.as_ref().map_or("", |s| &s.avatar),
                    is_mine: item.is_mine,
                    my_uid: &people.my_uid,
                    self_conv_id: account.as_ref().map(|a| a.send2me_id.as_str()),
                    uid_of: &uid_of,
                    name_lookup: Some(&look_up),
                    clock,
                },
            );
            let shape = built
                .as_ref()
                .map(|(msg, row)| (row.kind_tag.as_str(), msg.text.as_str()));
            stats.record(&item.message, shape);
            if let Some((msg, row)) = built {
                rows.push(to_db_stored(&row));
                messages.push(msg);
            }
        }

        let bulk = {
            let mut transfer = self.transfer();
            transfer.stats.merge(stats);
            transfer.store_was_empty && rows.len() >= BULK_BATCH
        };
        let options = SaveOptions {
            skip_twin_checks: bulk,
            // The phone sends no reactions; Swift lost the known ones here.
            preserve_existing_reactions: !bulk,
        };
        let store = lock(&self.store).clone();
        let saved = store.map(|store| lock(&store).save_messages_with(&rows, options));
        if let Some(Err(_)) = saved {
            self.transfer().lost = Some("SAVE_FAILED");
            self.log(format!("sync-v2: save failed rows={}", rows.len()));
        }
        messages
    }

    /// Puts the running message request on the card.
    fn show_running(&self) {
        let transfer = self.transfer();
        let running = &transfer.running;
        let Some(now) = transfer.sync.snapshot(&running.sync_id) else {
            return;
        };
        let synced = running.convs_before.union(&now.conv_ids).count();
        self.state.send_modify(|s| {
            let (progress, stage_progress) = running.progress.at(&now, s.progress);
            s.phase = TransferPhase::Transferring;
            s.stage = 2;
            s.progress = progress;
            s.stage_progress = stage_progress;
            s.synced_conversations = synced;
            s.total_conversations = Some(running.progress.total);
            s.received_messages = running.messages_before + now.imported;
            s.message.clone_from(&running.label);
        });
    }

    // MARK: - Small helpers

    fn my_uid(&self) -> String {
        self.api
            .client()
            .account()
            .map(|a| a.user_id)
            .unwrap_or_default()
    }

    async fn save_identity(&self) {
        let json = self.transfer().sync.identity_json();
        if let Some(json) = json {
            self.with_store(move |store| store.set_preference_data(IDENTITY_KEY, &json))
                .await;
        }
    }

    async fn ack_delete(&self, sync_id: &str, reason: i64) {
        if self.ws.is_authed().await {
            let body = json!({"syncId": sync_id, "toDevice": 0, "reason": reason});
            self.send(CMD_ACK_DELETE, body, DELETE_ACK_LIMIT).await;
        }
    }

    /// Sends a request frame. Returns the server's `error_code`, -1 without an answer.
    async fn send(&self, cmd: u16, body: Value, limit: Duration) -> i64 {
        let Value::Object(body) = body else { return -1 };
        let answer = self.ws.send_request(cmd, 0, 1, None, body, limit).await;
        answer
            .and_then(|a| olaz_json::int64(a.get("error_code")))
            .unwrap_or(-1)
    }

    async fn wait_until<F: Future<Output = bool>>(
        &self,
        limit: Duration,
        mut ready: impl FnMut() -> F,
    ) -> bool {
        let start = Instant::now();
        loop {
            if ready().await {
                return true;
            }
            if start.elapsed() >= limit {
                return false;
            }
            sleep(POLL).await;
        }
    }
}

async fn fetch_history<T: Transport>(
    api: &ZaloApi<T>,
    conv_id: &str,
) -> Result<Map<String, Value>, ApiError> {
    // Swift passes `isOld: false`: from the newest message.
    api.fetch_history(conv_id, None, HISTORY_COUNT, Some(false))
        .await
}

fn lock<V>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Bare group id → global id, from the cached group details.
pub(crate) fn group_global_ids<'a>(
    details: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> HashMap<String, String> {
    let global_id = |json: &str| {
        let detail = olaz_json::parse_object_str(json)?;
        Some(olaz_json::string(detail.get("globalId"))).filter(|id| !id.is_empty())
    };
    details
        .into_iter()
        .filter_map(|(id, json)| Some((id.clone(), global_id(json)?)))
        .collect()
}
