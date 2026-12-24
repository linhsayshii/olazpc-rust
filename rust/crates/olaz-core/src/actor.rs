//! Single tokio actor owning [`CoreState`] (D1, ADR-016).
//!
//! The actor loop never awaits I/O or host callbacks inline: it runs `reduce(&mut state, input)`,
//! publishes dirty keys to [`ChangeHub`], and hands effects to [`EffectRunner`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::changes::{ChangeHub, CoreChanges};
use crate::cloud::{CloudActionResult, CloudFetch, CloudPage, MediaResolutionOutcome};
use crate::composer::{ComposerOutcome, MyCardInfo, ReminderComposeInfo};
use crate::conversations::{ConversationActionResult, IdentityTable, PinBoard};
use crate::effect::{Effect, OpResult};
use crate::forward::ForwardOutcome;
use crate::groups::{GroupCreateOutcome, MentionCandidate};
use crate::input::{Command, Input};
use crate::media::{FileResolution, MediaResolution, SharedMediaPage};
use crate::messages::IdentitySnapshot;
use crate::reduce::reduce;
use crate::runner::EffectRunner;
use crate::state::{CoreSnapshot, CoreState, SessionSnapshot};
use crate::stickers::{CardActionOutcome, StickerEntry, StickerSuggestSetting, StickerTab};

enum ActorMsg {
    Input {
        input: Box<Input>,
        ack: Option<oneshot::Sender<u64>>,
    },
    CoalescedIdentities(Arc<Mutex<Option<IdentityTable>>>),
    OpRequest {
        cmd: Box<Command>,
        reply: oneshot::Sender<(OpResult, u64)>,
    },
    DrainChatPolling {
        max_batches: u32,
        notify_incoming: bool,
        reply: oneshot::Sender<u32>,
    },
    Snapshot(oneshot::Sender<SessionSnapshot>),
    FullSnapshot(oneshot::Sender<CoreSnapshot>),
    Settle(oneshot::Sender<u64>),
    Stop,
}

/// Shared tracker counting queued inputs plus active effects so tests can await quiescence
/// without polling or sleeps.
struct ActivityTracker {
    count: AtomicUsize,
    idle_notify: Notify,
}

impl ActivityTracker {
    fn new() -> Self {
        Self {
            count: AtomicUsize::new(0),
            idle_notify: Notify::new(),
        }
    }

    fn increment(&self) {
        self.count.fetch_add(1, Ordering::AcqRel);
    }

    fn decrement(&self) {
        if self.count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.idle_notify.notify_waiters();
        }
    }

    fn current(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    async fn wait_idle(&self) {
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.current() == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// RAII token keeping the actor's in-flight counter elevated until an effect finishes.
pub struct InFlightGuard {
    tracker: Arc<ActivityTracker>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.tracker.decrement();
    }
}

/// Cloneable handle passed to [`EffectRunner`] for feeding effect completions back to the actor.
#[derive(Clone)]
pub struct ActorSink {
    tx: mpsc::UnboundedSender<ActorMsg>,
    tracker: Arc<ActivityTracker>,
}

impl ActorSink {
    /// Creates an in-flight guard covering one queued or spawned effect.
    #[must_use]
    pub fn track(&self) -> InFlightGuard {
        self.tracker.increment();
        InFlightGuard {
            tracker: Arc::clone(&self.tracker),
        }
    }

    /// Posts an [`Input`] back to the actor. Increments the activity counter before enqueueing
    /// so there is never an idle gap between an effect finishing and the actor reducing its input.
    pub fn send(&self, input: Input) {
        self.tracker.increment();
        if self
            .tx
            .send(ActorMsg::Input {
                input: Box::new(input),
                ack: None,
            })
            .is_err()
        {
            self.tracker.decrement();
        }
    }
}

/// Handle for sending commands to the actor and pulling coalesced changes.
pub struct CoreHandle {
    tx: mpsc::UnboundedSender<ActorMsg>,
    changes: Arc<ChangeHub>,
    tracker: Arc<ActivityTracker>,
    state_notify: Arc<Notify>,
    identity_snapshot: Arc<Mutex<Arc<IdentitySnapshot>>>,
    pending_identities: Mutex<Option<Arc<Mutex<Option<IdentityTable>>>>>,
}

impl CoreHandle {
    /// Spawns the core actor on `runtime` with a fresh default [`CoreState`].
    #[must_use]
    pub fn start(runner: Arc<dyn EffectRunner>, runtime: Handle) -> Self {
        Self::start_with_state(CoreState::default(), runner, runtime)
    }

    /// Spawns the core actor on `runtime` with an initial [`CoreState`] (useful for seeded tests).
    #[must_use]
    pub fn start_with_state(
        initial: CoreState,
        runner: Arc<dyn EffectRunner>,
        runtime: Handle,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let changes = Arc::new(ChangeHub::new());
        let tracker = Arc::new(ActivityTracker::new());
        let state_notify = Arc::new(Notify::new());
        let identity_snapshot = Arc::new(Mutex::new(Arc::new(initial.identity_snapshot())));
        let sink = ActorSink {
            tx: tx.clone(),
            tracker: Arc::clone(&tracker),
        };
        runtime.spawn(run_actor(
            initial,
            rx,
            runner,
            sink,
            Arc::clone(&changes),
            Arc::clone(&tracker),
            Arc::clone(&state_notify),
            Arc::clone(&identity_snapshot),
        ));
        Self {
            tx,
            changes,
            tracker,
            state_notify,
            identity_snapshot,
            pending_identities: Mutex::new(None),
        }
    }

    /// Instant non-async clone of the latest [`IdentitySnapshot`] for Frame 1 synchronous WAL decode.
    #[must_use]
    pub fn identity_snapshot(&self) -> Arc<IdentitySnapshot> {
        Arc::clone(
            &self
                .identity_snapshot
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn sync_identity_snapshot_before_send(&self, command: &Command) {
        match command {
            Command::UpdateIdentities(table) => {
                let mut guard = self
                    .identity_snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut next = (**guard).clone();
                next.identities = table.clone();
                next.rebuild_identity_indexes();
                *guard = Arc::new(next);
            }
            Command::SyncConversationsSnapshot(list) => {
                let mut guard = self
                    .identity_snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut next = (**guard).clone();
                next.conversation_fallbacks = IdentitySnapshot::build_conversation_fallbacks(list);
                *guard = Arc::new(next);
            }
            Command::SeedContacts(contacts) => {
                let mut guard = self
                    .identity_snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut next = (**guard).clone();
                let mut merged = contacts.to_identity_table(&crate::groups::GroupsState::default());
                if merged.aliases.is_empty() && !next.identities.aliases.is_empty() {
                    merged.aliases = next.identities.aliases.clone();
                }
                if merged.cached_profiles.is_empty() && !next.identities.cached_profiles.is_empty()
                {
                    merged.cached_profiles = next.identities.cached_profiles.clone();
                }
                if merged.cached_groups.is_empty() && !next.identities.cached_groups.is_empty() {
                    merged.cached_groups = next.identities.cached_groups.clone();
                }
                if merged.activity_ranks.is_empty() && !next.identities.activity_ranks.is_empty() {
                    merged.activity_ranks = next.identities.activity_ranks.clone();
                }
                next.identities = merged;
                next.rebuild_identity_indexes();
                *guard = Arc::new(next);
            }
            Command::SeedGroups(groups) => {
                let mut guard = self
                    .identity_snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut next = (**guard).clone();
                if !groups.cached_groups.is_empty() {
                    next.identities.cached_groups = groups.cached_groups.clone();
                    next.rebuild_identity_indexes();
                    *guard = Arc::new(next);
                }
            }
            Command::ApplyAccountProfile(acc) => {
                let mut guard = self
                    .identity_snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut next = (**guard).clone();
                next.my_uid.clone_from(&acc.user_id);
                next.my_avatar = (!acc.avatar.is_empty()).then(|| acc.avatar.clone());
                *guard = Arc::new(next);
            }
            _ => {}
        }
    }

    /// Seals any active coalescing burst of `Command::UpdateIdentities` and enqueues `msg`
    /// strictly after it so subsequent identity pushes can never overtake intervening commands.
    fn enqueue_non_identity(&self, msg: ActorMsg) -> Result<(), mpsc::error::SendError<ActorMsg>> {
        let mut pending = self
            .pending_identities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *pending = None;
        self.tx.send(msg)
    }

    /// Enqueues a command without blocking.
    ///
    /// Consecutive `Command::UpdateIdentities` calls coalesce in place into a per-burst slot so
    /// the actor mailbox holds at most one pending identity update per consecutive burst, while
    /// any intervening command seals the burst to preserve strict FIFO ordering.
    pub fn send(&self, command: Command) {
        let mut pending = self
            .pending_identities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.sync_identity_snapshot_before_send(&command);
        if let Command::UpdateIdentities(table) = command {
            if let Some(slot) = pending.as_ref() {
                let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.is_some() {
                    *guard = Some(table);
                    return;
                }
            }
            let slot = Arc::new(Mutex::new(Some(table)));
            self.tracker.increment();
            if self
                .tx
                .send(ActorMsg::CoalescedIdentities(Arc::clone(&slot)))
                .is_err()
            {
                *pending = None;
                self.tracker.decrement();
            } else {
                *pending = Some(slot);
            }
            return;
        }
        *pending = None;
        self.tracker.increment();
        if self
            .tx
            .send(ActorMsg::Input {
                input: Box::new(Input::Command(command)),
                ack: None,
            })
            .is_err()
        {
            self.tracker.decrement();
        }
    }

    /// Enqueues a command and awaits the change revision produced by its `reduce` step.
    /// Returns `None` if the actor has already stopped.
    pub async fn send_and_ack(&self, command: Command) -> Option<u64> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.tracker.increment();
        if self
            .enqueue_non_identity(ActorMsg::Input {
                input: Box::new(Input::Command(command)),
                ack: Some(ack_tx),
            })
            .is_err()
        {
            self.tracker.decrement();
            return None;
        }
        ack_rx.await.ok()
    }

    /// Sends a request-reply command and awaits its completion `(OpResult, settled_version)`.
    pub async fn request_with_version(&self, command: Command) -> Option<(OpResult, u64)> {
        let (reply, rx) = oneshot::channel();
        self.tracker.increment();
        if self
            .enqueue_non_identity(ActorMsg::OpRequest {
                cmd: Box::new(command),
                reply,
            })
            .is_err()
        {
            self.tracker.decrement();
            return None;
        }
        rx.await.ok()
    }

    /// Sends a request-reply command and awaits its completion [`OpResult`].
    pub async fn request(&self, command: Command) -> Option<OpResult> {
        self.request_with_version(command).await.map(|(res, _)| res)
    }

    /// U14: Searches in-memory and SQLite messages for `conv_id`, returning `(matches, settled_version)`.
    pub async fn search_messages(
        &self,
        conv_id: String,
        query: String,
        limit: i64,
    ) -> (Vec<olaz_wire::ChatMessage>, u64) {
        match self
            .request_with_version(Command::SearchMessages {
                conv_id,
                query,
                limit,
            })
            .await
        {
            Some((OpResult::SearchMessages(msgs), ver)) => (msgs, ver),
            _ => (Vec::new(), self.current_version()),
        }
    }

    /// U14: Ensures `message` is loaded into `messages.windows[conv_id]`, returning `(loaded, settled_version)`.
    pub async fn ensure_message_loaded(
        &self,
        conv_id: String,
        message: olaz_wire::ChatMessage,
    ) -> (bool, u64) {
        match self
            .request_with_version(Command::EnsureMessageLoaded {
                conv_id,
                message: Box::new(message),
            })
            .await
        {
            Some((OpResult::Bool(loaded), ver)) => (loaded, ver),
            _ => (false, self.current_version()),
        }
    }

    /// U14: Finds and loads the message quoted by `message` in `conv_id`, returning `(id, settled_version)`.
    pub async fn load_quoted_message(
        &self,
        conv_id: String,
        message: olaz_wire::ChatMessage,
    ) -> (Option<String>, u64) {
        match self
            .request_with_version(Command::LoadQuotedMessage {
                conv_id,
                message: Box::new(message),
            })
            .await
        {
            Some((OpResult::OptionalString(id), ver)) => (id, ver),
            _ => (None, self.current_version()),
        }
    }

    /// Awaits a request-reply command that completes with `OpResult::Unit`.
    pub async fn request_unit(&self, command: Command) {
        let _ = self.request(command).await;
    }

    /// Awaits a conversation action returning [`ConversationActionResult`].
    pub async fn request_action(&self, command: Command) -> ConversationActionResult {
        match self.request(command).await {
            Some(OpResult::ActionResult(res)) => res,
            _ => ConversationActionResult::fail(
                "Chưa nhận được phản hồi. Hãy kiểm tra lại trước khi thử lại.",
            ),
        }
    }

    /// Awaits [`Command::RequestPinBoard`].
    pub async fn request_pin_board(&self, id: String) -> Option<PinBoard> {
        match self.request(Command::RequestPinBoard { id }).await {
            Some(OpResult::PinBoard(board)) => board,
            _ => None,
        }
    }

    /// Awaits [`Command::HiddenSearch`].
    pub async fn request_hidden_search(&self, query: String) -> Option<Vec<String>> {
        match self.request(Command::HiddenSearch { query }).await {
            Some(OpResult::HiddenSearch(ids)) => ids,
            _ => None,
        }
    }

    /// Awaits a U8 forward command returning [`ForwardOutcome`].
    pub async fn request_forward_outcome(&self, command: Command) -> ForwardOutcome {
        match self.request(command).await {
            Some(OpResult::Forward(outcome)) => outcome,
            _ => ForwardOutcome::Failed("Có lỗi khi chia sẻ tin nhắn".to_owned()),
        }
    }

    /// Awaits a request-reply command returning `bool` (e.g., `UnlockFromPinSearch`).
    pub async fn request_bool(&self, command: Command) -> bool {
        matches!(self.request(command).await, Some(OpResult::Bool(true)))
    }

    // U12
    /// Awaits [`Command::PollVoters`].
    pub async fn request_poll_voters(&self, id: String) -> Option<crate::polls::PollVoters> {
        match self.request(Command::PollVoters { id }).await {
            Some(OpResult::PollVoters(v)) => v,
            _ => None,
        }
    }

    pub async fn request_opt_i64(&self, command: Command) -> Option<i64> {
        match self.request(command).await {
            Some(OpResult::OptI64(v)) => v,
            _ => None,
        }
    }

    /// Awaits [`Command::RefreshPollPin`].
    pub async fn request_poll_pin_state(
        &self,
        id: String,
        conv_id: String,
    ) -> crate::polls::PollPinState {
        match self.request(Command::RefreshPollPin { id, conv_id }).await {
            Some(OpResult::PollPinState(s)) => s,
            _ => crate::polls::PollPinState::default(),
        }
    }

    /// Awaits [`Command::PinPoll`].
    pub async fn request_poll_pin_outcome(
        &self,
        id: String,
        conv_id: String,
        confirming: Option<String>,
    ) -> crate::polls::PollPinOutcome {
        match self
            .request(Command::PinPoll {
                id,
                conv_id,
                confirming,
            })
            .await
        {
            Some(OpResult::PollPinOutcome(o)) => o,
            _ => crate::polls::PollPinOutcome::Failed(crate::polls::PollActionResult::err(Some(
                "network",
            ))),
        }
    }

    /// Awaits a poll mutation command returning [`crate::polls::PollActionResult`].
    pub async fn request_poll_action(&self, command: Command) -> crate::polls::PollActionResult {
        match self.request(command).await {
            Some(OpResult::PollActionResult(r)) => r,
            _ => crate::polls::PollActionResult::err(Some("network")),
        }
    }

    /// Awaits [`Command::PollCapabilities`].
    pub async fn request_poll_capabilities(
        &self,
        conv_id: String,
    ) -> crate::polls::PollCapabilities {
        match self.request(Command::PollCapabilities { conv_id }).await {
            Some(OpResult::PollCapabilities(c)) => c,
            _ => crate::polls::PollCapabilities::default(),
        }
    }

    /// Awaits [`Command::SaveAlias`] and returns [`crate::messages::SaveAliasOutcome`].
    pub async fn request_save_alias(
        &self,
        uid: String,
        name: String,
    ) -> crate::messages::SaveAliasOutcome {
        match self.request(Command::SaveAlias { uid, name }).await {
            Some(OpResult::SaveAlias(res)) => res,
            _ => crate::messages::SaveAliasOutcome {
                ok: false,
                text: "Không lưu được tên gợi nhớ.".to_owned(),
            },
        }
    }

    // U11: zCloud request-reply helpers
    pub async fn request_cloud_page(&self, command: Command) -> CloudPage {
        match self.request(command).await {
            Some(OpResult::CloudPage(page)) => page,
            _ => CloudPage::default(),
        }
    }

    pub async fn request_cloud_fetch(&self, command: Command) -> CloudFetch {
        match self.request(command).await {
            Some(OpResult::CloudFetch(res)) => res,
            _ => CloudFetch::Failed(crate::cloud::CLOUD_FETCH_FAILED_ERROR.to_owned()),
        }
    }

    pub async fn request_cloud_action(&self, command: Command) -> CloudActionResult {
        match self.request(command).await {
            Some(OpResult::CloudAction(res)) => res,
            _ => CloudActionResult::default(),
        }
    }

    pub async fn request_media_resolution(&self, command: Command) -> MediaResolutionOutcome {
        match self.request(command).await {
            Some(OpResult::MediaResolution(res)) => res,
            _ => MediaResolutionOutcome::Unavailable,
        }
    }

    // U13 typed request helpers
    pub async fn request_sticker_tabs(&self) -> Option<Vec<StickerTab>> {
        match self.request(Command::StickerTabs).await {
            Some(OpResult::StickerTabs(v)) => v,
            _ => None,
        }
    }

    pub async fn request_sticker_entries(&self, command: Command) -> Option<Vec<StickerEntry>> {
        match self.request(command).await {
            Some(OpResult::StickerEntries(v)) => v,
            _ => None,
        }
    }

    pub async fn request_sticker_suggest_setting(
        &self,
        command: Command,
    ) -> Option<StickerSuggestSetting> {
        match self.request(command).await {
            Some(OpResult::StickerSuggestSetting(s)) => s,
            _ => None,
        }
    }

    pub async fn request_card_action(&self, command: Command) -> CardActionOutcome {
        match self.request(command).await {
            Some(OpResult::CardActionOutcome(o)) => o,
            _ => CardActionOutcome::Failed("Không gửi được sticker. Hãy thử lại.".to_owned()),
        }
    }

    pub async fn request_composer_outcome(&self, command: Command) -> ComposerOutcome {
        match self.request(command).await {
            Some(OpResult::ComposerOutcome(o)) => o,
            _ => ComposerOutcome::Failed(crate::composer::COMPOSER_GENERIC_FAILURE.to_owned()),
        }
    }

    pub async fn request_my_card(&self) -> Option<MyCardInfo> {
        match self.request(Command::MyCard).await {
            Some(OpResult::MyCard(c)) => c,
            _ => None,
        }
    }

    pub async fn request_reminder_info(&self, conv_id: String) -> Option<ReminderComposeInfo> {
        match self.request(Command::ReminderComposeInfo { conv_id }).await {
            Some(OpResult::ReminderComposeInfo(r)) => r,
            _ => None,
        }
    }

    // U15 typed request helpers
    pub async fn request_resolve_media(&self, command: Command) -> MediaResolution {
        match self.request(command).await {
            Some(OpResult::MediaResolution(r)) => r,
            _ => MediaResolution::Unavailable,
        }
    }

    pub async fn request_resolve_file(&self, command: Command) -> FileResolution {
        match self.request(command).await {
            Some(OpResult::FileResolution(r)) => r,
            _ => FileResolution::Failed(
                "Không tải được tệp. Kiểm tra kết nối mạng và thử lại.".to_owned(),
            ),
        }
    }

    pub async fn request_shared_media(&self, command: Command) -> Option<SharedMediaPage> {
        match self.request(command).await {
            Some(OpResult::SharedMedia(p)) => p,
            _ => None,
        }
    }

    // U10 groups
    pub async fn request_group_create(&self, command: Command) -> GroupCreateOutcome {
        match self.request(command).await {
            Some(OpResult::GroupCreate(o)) => o,
            _ => GroupCreateOutcome::Failed {
                title: None,
                message: "Tạo nhóm không thành công.".to_owned(),
                closes: false,
            },
        }
    }

    pub async fn request_mention_candidates(&self, command: Command) -> Vec<MentionCandidate> {
        match self.request(command).await {
            Some(OpResult::MentionCandidates(v)) => v,
            _ => Vec::new(),
        }
    }

    pub async fn request_group_pending(
        &self,
        group_id: String,
    ) -> Option<Vec<olaz_api::GroupPendingMember>> {
        match self.request(Command::FetchGroupPending { group_id }).await {
            Some(OpResult::GroupPending(m)) => m,
            _ => None,
        }
    }

    pub async fn request_optional_string(&self, command: Command) -> Option<String> {
        match self.request(command).await {
            Some(OpResult::OptionalString(s)) => s,
            _ => None,
        }
    }

    pub async fn request_group_link(&self, command: Command) -> Option<olaz_api::GroupLink> {
        match self.request(command).await {
            Some(OpResult::GroupLink(l)) => l,
            _ => None,
        }
    }

    /// Drains up to `max_batches` long-poll batches serialized behind any in-flight drain
    /// (ADR-018) and returns the total applied event count (`0` if long-poll or actor is stopped).
    pub async fn drain_chat_polling(&self, max_batches: u32, notify_incoming: bool) -> u32 {
        let (reply, rx) = oneshot::channel();
        self.tracker.increment();
        if self
            .enqueue_non_identity(ActorMsg::DrainChatPolling {
                max_batches,
                notify_incoming,
                reply,
            })
            .is_err()
        {
            self.tracker.decrement();
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    /// Pulls the next batch of dirty domain snapshots (`None` once stopped and drained).
    pub async fn next_changes(&self) -> Option<CoreChanges> {
        self.changes.next_changes().await
    }

    /// Returns the latest monotonic revision published to the change hub.
    #[must_use]
    pub fn current_version(&self) -> u64 {
        self.changes.current_version()
    }

    /// Enqueues a barrier on the actor mailbox and returns the change revision once every input
    /// enqueued before this call has been reduced and published. Returns `None` once stopped.
    pub async fn settle(&self) -> Option<u64> {
        let (tx, rx) = oneshot::channel();
        if self.enqueue_non_identity(ActorMsg::Settle(tx)).is_err() {
            return None;
        }
        rx.await.ok()
    }

    /// [`Self::settle`], or the last published revision once stopped.
    pub async fn settled_version(&self) -> u64 {
        match self.settle().await {
            Some(version) => version,
            None => self.current_version(),
        }
    }

    /// Reads the current [`SessionSnapshot`] directly from the actor (tests / diagnostics).
    pub async fn snapshot(&self) -> Option<SessionSnapshot> {
        let (tx, rx) = oneshot::channel();
        if self.enqueue_non_identity(ActorMsg::Snapshot(tx)).is_err() {
            return None;
        }
        rx.await.ok()
    }

    /// Reads the full [`CoreSnapshot`] across session, conversations, messages, and contacts domains.
    pub async fn full_snapshot(&self) -> Option<CoreSnapshot> {
        let (tx, rx) = oneshot::channel();
        if self
            .enqueue_non_identity(ActorMsg::FullSnapshot(tx))
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Waits until no inputs are queued and no effects are in flight.
    pub async fn wait_idle(&self) {
        self.tracker.wait_idle().await;
    }

    /// Waits until `predicate(&snapshot)` becomes true or the actor becomes idle (returns the
    /// snapshot at whichever occurred first).
    pub async fn wait_until<F>(&self, mut predicate: F) -> Option<SessionSnapshot>
    where
        F: FnMut(&SessionSnapshot) -> bool,
    {
        loop {
            let state_notified = self.state_notify.notified();
            tokio::pin!(state_notified);
            state_notified.as_mut().enable();

            let idle_notified = self.tracker.idle_notify.notified();
            tokio::pin!(idle_notified);
            idle_notified.as_mut().enable();

            let snap = self.snapshot().await?;
            if predicate(&snap) {
                return Some(snap);
            }
            if self.tracker.current() == 0 {
                // Re-check snapshot once after observing idle so we never miss the final reduce.
                let final_snap = self.snapshot().await?;
                return Some(final_snap);
            }

            tokio::select! {
                () = &mut state_notified => {}
                () = &mut idle_notified => {}
            }
        }
    }

    /// Waits until `predicate(&snapshot)` becomes true (or the actor stops), without returning
    /// early when no tracked effects are in flight (needed when waiting for background timers such
    /// as periodic long-poll ticks).
    pub async fn wait_for_predicate<F>(&self, mut predicate: F) -> Option<SessionSnapshot>
    where
        F: FnMut(&SessionSnapshot) -> bool,
    {
        loop {
            let state_notified = self.state_notify.notified();
            tokio::pin!(state_notified);
            state_notified.as_mut().enable();

            let snap = self.snapshot().await?;
            if predicate(&snap) {
                return Some(snap);
            }

            state_notified.await;
        }
    }

    // --- Board pins domain (U7) ---

    pub async fn refresh_board_pins(&self, conv_id: String) -> Option<()> {
        match self.request(Command::RefreshBoardPins { conv_id }).await {
            Some(OpResult::Unit) => Some(()),
            _ => None,
        }
    }

    pub async fn load_pinned_message(&self, conv_id: String, topic_ref: String) -> Option<String> {
        match self
            .request(Command::LoadPinnedMessage { conv_id, topic_ref })
            .await
        {
            Some(OpResult::OptString(val)) => val,
            _ => None,
        }
    }

    /// Stops the actor, aborts in-flight effects, and closes `next_changes()`.
    pub fn stop(&self) {
        let _ = self.enqueue_non_identity(ActorMsg::Stop);
    }

    /// A sink with no actor behind it: the inputs it posts come out of the returned receiver
    /// (unit tests of an effect worker).
    #[cfg(test)]
    pub(crate) fn detached_test_sink() -> (ActorSink, TestInputs) {
        let (tx, rx) = mpsc::unbounded_channel();
        let sink = ActorSink {
            tx,
            tracker: Arc::new(ActivityTracker::new()),
        };
        (sink, TestInputs { rx })
    }

    #[cfg(test)]
    pub(crate) fn test_sink(&self) -> ActorSink {
        ActorSink {
            tx: self.tx.clone(),
            tracker: Arc::clone(&self.tracker),
        }
    }
}

impl Drop for CoreHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Inputs posted to a [`CoreHandle::detached_test_sink`].
#[cfg(test)]
pub(crate) struct TestInputs {
    rx: mpsc::UnboundedReceiver<ActorMsg>,
}

#[cfg(test)]
impl TestInputs {
    fn unwrap_input(msg: ActorMsg) -> Option<Input> {
        match msg {
            ActorMsg::Input { input, .. } => Some(*input),
            _ => None,
        }
    }

    /// Next posted input (`None` once every sink is dropped).
    pub(crate) async fn recv(&mut self) -> Option<Input> {
        loop {
            let msg = self.rx.recv().await?;
            if let Some(input) = Self::unwrap_input(msg) {
                return Some(input);
            }
        }
    }

    /// An input already posted, without waiting.
    pub(crate) fn try_recv(&mut self) -> Option<Input> {
        while let Ok(msg) = self.rx.try_recv() {
            if let Some(input) = Self::unwrap_input(msg) {
                return Some(input);
            }
        }
        None
    }
}

struct ActorWaiters {
    drains: HashMap<u64, oneshot::Sender<u32>>,
    ops: HashMap<u64, oneshot::Sender<(OpResult, u64)>>,
    next_op_id: u64,
}

impl ActorWaiters {
    fn new() -> Self {
        Self {
            drains: HashMap::new(),
            ops: HashMap::new(),
            next_op_id: 0,
        }
    }

    fn alloc_op_id(&mut self) -> u64 {
        self.next_op_id = self.next_op_id.saturating_add(1);
        self.next_op_id
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Actor dispatch helper borrows all actor-local handles directly"
)]
fn dispatch_reduce_output(
    state: &mut CoreState,
    out: crate::reduce::ReduceOutput,
    runner: &Arc<dyn EffectRunner>,
    sink: &ActorSink,
    changes: &Arc<ChangeHub>,
    state_notify: &Arc<Notify>,
    identity_snapshot: &Arc<Mutex<Arc<IdentitySnapshot>>>,
    waiters: &mut ActorWaiters,
) -> u64 {
    let window_ops = state.messages.take_pending_window_ops();
    // Refresh the lock-free IdentitySnapshot whenever session, conversations, contacts, or cached profiles mutated.
    if out.refresh_identity_snapshot
        || out.dirty.contains(&crate::changes::DirtyKey::Session)
        || out.dirty.contains(&crate::changes::DirtyKey::Conversations)
        || out.dirty.contains(&crate::changes::DirtyKey::Contacts)
        || out.dirty.contains(&crate::changes::DirtyKey::Aliases)
        || out
            .dirty
            .contains(&crate::changes::DirtyKey::CachedProfiles)
    {
        let next_snap = Arc::new(state.identity_snapshot());
        *identity_snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = next_snap;
    }

    let version = changes.publish_with_window_ops(&out.dirty, &window_ops, state);
    if !out.effects.is_empty() {
        let mut runner_effects = Vec::with_capacity(out.effects.len());
        let cancels = out
            .effects
            .iter()
            .any(|e| matches!(e, Effect::CancelSessionTasks));
        for effect in out.effects {
            match effect {
                Effect::CompleteDrain {
                    drain_id,
                    total_events,
                } => {
                    if let Some(waiter) = waiters.drains.remove(&drain_id) {
                        let _ = waiter.send(total_events);
                    }
                }
                Effect::CompleteOp {
                    op_id,
                    result,
                    after_store: false,
                } => {
                    if let Some(waiter) = waiters.ops.remove(&op_id) {
                        let _ = waiter.send((result, version));
                    }
                }
                other => runner_effects.push(other),
            }
        }
        if cancels {
            // The tasks that would answer these requests are aborted: without this their callers wait forever.
            waiters.ops.clear();
        }
        if !runner_effects.is_empty() {
            runner.dispatch(runner_effects, sink.clone());
        }
    }
    if !out.dirty.is_empty() || !window_ops.is_empty() {
        state_notify.notify_waiters();
    }
    version
}

#[expect(
    clippy::too_many_arguments,
    reason = "Single spawned actor task receives its owned channels and shared handles"
)]
async fn run_actor(
    mut state: CoreState,
    mut rx: mpsc::UnboundedReceiver<ActorMsg>,
    runner: Arc<dyn EffectRunner>,
    sink: ActorSink,
    changes: Arc<ChangeHub>,
    tracker: Arc<ActivityTracker>,
    state_notify: Arc<Notify>,
    identity_snapshot: Arc<Mutex<Arc<IdentitySnapshot>>>,
) {
    let mut waiters = ActorWaiters::new();
    while let Some(msg) = rx.recv().await {
        match msg {
            ActorMsg::CoalescedIdentities(slot) => {
                let maybe_table = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(table) = maybe_table {
                    let out = reduce(&mut state, Input::Command(Command::UpdateIdentities(table)));
                    let _ = dispatch_reduce_output(
                        &mut state,
                        out,
                        &runner,
                        &sink,
                        &changes,
                        &state_notify,
                        &identity_snapshot,
                        &mut waiters,
                    );
                }
                tracker.decrement();
            }
            ActorMsg::Input { input, ack } => {
                let out = reduce(&mut state, *input);
                let version = dispatch_reduce_output(
                    &mut state,
                    out,
                    &runner,
                    &sink,
                    &changes,
                    &state_notify,
                    &identity_snapshot,
                    &mut waiters,
                );
                if let Some(reply) = ack {
                    let _ = reply.send(version);
                }
                // Decrement AFTER dispatching effects so their InFlightGuards are already active.
                tracker.decrement();
            }
            ActorMsg::OpRequest { cmd, reply } => {
                let op_id = waiters.alloc_op_id();
                waiters.ops.insert(op_id, reply);
                let out = reduce(&mut state, Input::OpRequest { op_id, cmd: *cmd });
                let _ = dispatch_reduce_output(
                    &mut state,
                    out,
                    &runner,
                    &sink,
                    &changes,
                    &state_notify,
                    &identity_snapshot,
                    &mut waiters,
                );
                tracker.decrement();
            }
            ActorMsg::DrainChatPolling {
                max_batches,
                notify_incoming,
                reply,
            } => {
                let drain_id = state.transport.alloc_drain_id();
                waiters.drains.insert(drain_id, reply);
                let out = reduce(
                    &mut state,
                    Input::DrainRequested {
                        drain_id,
                        max_batches,
                        notify_incoming,
                    },
                );
                let _ = dispatch_reduce_output(
                    &mut state,
                    out,
                    &runner,
                    &sink,
                    &changes,
                    &state_notify,
                    &identity_snapshot,
                    &mut waiters,
                );
                tracker.decrement();
            }
            ActorMsg::Snapshot(reply) => {
                let _ = reply.send(state.session.snapshot());
            }
            ActorMsg::FullSnapshot(reply) => {
                let _ = reply.send(state.full_snapshot());
            }
            ActorMsg::Settle(reply) => {
                let _ = reply.send(changes.current_version());
            }
            ActorMsg::Stop => {
                break;
            }
        }
    }
    for (_, waiter) in waiters.drains.drain() {
        let _ = waiter.send(0);
    }
    waiters.ops.clear();
    runner.shutdown();
    changes.close();
    state_notify.notify_waiters();
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "unit tests assert invariants on synthetic fixtures"
)]
mod tests {
    use olaz_net::LoginAccount;

    use super::*;
    use crate::effect::Effect;
    use crate::state::Profile;

    struct NoopRunner;

    impl EffectRunner for NoopRunner {
        fn dispatch(&self, _effects: Vec<Effect>, _sink: ActorSink) {}
        fn shutdown(&self) {}
    }

    #[tokio::test]
    async fn send_and_ack_returns_revision_delivered_by_next_changes() {
        let core = CoreHandle::start(Arc::new(NoopRunner), Handle::current());
        let acc = LoginAccount {
            user_id: "7".to_owned(),
            display_name: "Minh".to_owned(),
            ..LoginAccount::default()
        };
        let rev = core.send_and_ack(Command::ApplyAccountProfile(acc)).await;
        assert_eq!(rev, Some(1));

        let batch = core.next_changes().await;
        assert_eq!(batch.as_ref().map(|b| b.version), Some(1));
        assert_eq!(
            batch.and_then(|b| b.session).and_then(|s| s.profile),
            Some(Profile {
                user_id: "7".to_owned(),
                display_name: "Minh".to_owned(),
                avatar: None,
                phone: None,
            })
        );
        core.stop();
        assert!(core.next_changes().await.is_none());
    }

    #[tokio::test]
    async fn settle_waits_for_earlier_enqueued_inputs() {
        let core = CoreHandle::start(Arc::new(NoopRunner), Handle::current());
        let acc = LoginAccount {
            user_id: "99".to_owned(),
            display_name: "Barrier".to_owned(),
            ..LoginAccount::default()
        };
        core.send(Command::ApplyAccountProfile(acc));
        let rev = core.settle().await;
        assert_eq!(rev, Some(1));

        let batch = core.next_changes().await;
        assert_eq!(batch.as_ref().map(|b| b.version), Some(1));

        core.stop();
        assert_eq!(core.settle().await, None);
    }

    #[tokio::test]
    async fn drain_chat_polling_when_lp_stopped_resolves_immediately_with_zero() {
        let core = CoreHandle::start(Arc::new(NoopRunner), Handle::current());
        assert_eq!(core.drain_chat_polling(4, false).await, 0);
        core.stop();
        assert_eq!(core.drain_chat_polling(4, false).await, 0);
    }

    #[tokio::test]
    async fn log_out_answers_the_requests_whose_tasks_it_aborts() {
        let core = Arc::new(CoreHandle::start(Arc::new(NoopRunner), Handle::current()));
        let pending = {
            let core = Arc::clone(&core);
            tokio::spawn(async move { core.refresh_board_pins("g1".to_owned()).await })
        };
        tokio::task::yield_now().await;
        core.send(Command::LogOut);
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), pending).await;
        assert_eq!(answer.expect("answered").expect("task"), None);
    }

    #[tokio::test]
    async fn update_identities_refreshes_snapshot_synchronously_and_after_settle() {
        let core = CoreHandle::start(Arc::new(NoopRunner), Handle::current());
        let mut table = crate::conversations::IdentityTable::default();
        table.cached_profiles.insert(
            "202".to_owned(),
            crate::conversations::CachedProfile {
                name: "Hùng".to_owned(),
                avatar: "https://cdn.example/hung.jpg".to_owned(),
            },
        );
        core.send(Command::UpdateIdentities(table));

        // Synchronous lookup before yielding to the actor task must already see cached_profiles["202"].
        let immediate = core.identity_snapshot().lookup_person("202");
        assert_eq!(immediate.as_ref().map(|h| h.name.as_str()), Some("Hùng"));
        assert_eq!(
            immediate.as_ref().map(|h| h.avatar.as_str()),
            Some("https://cdn.example/hung.jpg")
        );

        // After actor reduce + settle, authoritative snapshot must also retain it across subsequent updates.
        let _ = core.settle().await;
        let _ = core
            .send_and_ack(Command::ApplyAccountProfile(LoginAccount {
                user_id: "100".to_owned(),
                display_name: "Minh".to_owned(),
                avatar: "https://cdn.example/me.jpg".to_owned(),
                ..LoginAccount::default()
            }))
            .await;
        let post_settle = core.identity_snapshot().lookup_person("202");
        assert_eq!(post_settle.as_ref().map(|h| h.name.as_str()), Some("Hùng"));
        let me = core.identity_snapshot().lookup_person("100");
        assert_eq!(me.as_ref().map(|h| h.name.as_str()), Some("Bạn"));
        core.stop();
    }

    #[tokio::test]
    async fn burst_update_identities_coalesces_to_latest_table() {
        let core = CoreHandle::start(Arc::new(NoopRunner), Handle::current());
        for i in 0..2_000usize {
            let mut tbl = IdentityTable::default();
            tbl.aliases.insert("u1".to_owned(), format!("alias-{i}"));
            core.send(Command::UpdateIdentities(tbl));
        }
        let rev = core.settle().await;
        assert!(rev.is_some());
        core.wait_idle().await;
        let full = core.full_snapshot().await.expect("full snapshot");
        assert_eq!(
            full.contacts.aliases.get("u1").map(String::as_str),
            Some("alias-1999")
        );
        core.stop();
    }

    #[tokio::test]
    async fn loading_group_with_n_polls_coalesces_to_at_most_one_identity_update() {
        let core = CoreHandle::start(Arc::new(NoopRunner), Handle::current());
        let before = core.settle().await.expect("initial settle");
        // Simulate loading a group with 25 polls where each poll mirrors an identity update burst.
        for i in 0..25usize {
            let mut tbl = IdentityTable::default();
            tbl.cached_groups.insert(
                "g500303".to_owned(),
                crate::conversations::CachedGroup {
                    name: format!("Group v{i}"),
                    avatar: String::new(),
                    members: i64::try_from(i + 1).unwrap_or(1),
                },
            );
            core.send(Command::UpdateIdentities(tbl));
        }
        let after = core.settle().await.expect("settled");
        core.wait_idle().await;
        // Coalesced UpdateIdentities must not advance the change hub (no dirty push storm)
        // and must settle to the latest table in a single coalesced pass.
        assert_eq!(after, before);
        let full = core.full_snapshot().await.expect("full snapshot");
        let cached = full
            .groups
            .cached_groups
            .get("g500303")
            .expect("cached group retained in GroupsState");
        assert_eq!(cached.name, "Group v24");
        assert_eq!(cached.members, 25);
        core.stop();
    }

    #[tokio::test]
    async fn update_identities_does_not_overtake_intervening_seed_contacts() {
        let mut initial = CoreState::default();
        initial
            .conversations
            .pinned_ids
            .insert("3000902".to_owned());
        let core = CoreHandle::start_with_state(initial, Arc::new(NoopRunner), Handle::current());

        let old_friend = crate::messages::FriendEntry {
            id: "3000902".to_owned(),
            name: "Friend 902".to_owned(),
            zalo_name: "Friend 902".to_owned(),
            avatar: Some("https://cdn.example.invalid/902_v2.jpg".to_owned()),
            last_active_ms: None,
            online: false,
            section: "F".to_owned(),
            sort_key: "friend 902".to_owned(),
        };

        let mut old_contacts = crate::messages::ContactsState::default();
        old_contacts.friends.push(old_friend);
        old_contacts
            .aliases
            .insert("3000902".to_owned(), "Alias 902".to_owned());

        let old_table = old_contacts.to_identity_table(&crate::groups::GroupsState::default());
        let mut new_table = old_table.clone();
        new_table
            .aliases
            .insert("3000902".to_owned(), "Updated Alias 902".to_owned());

        // Enqueue the exact burst produced by Swift's `contacts.didSet` followed by
        // `cachedAliases.didSet` and `ensureKnownContactsInConversations()` without yielding.
        core.send(Command::UpdateIdentities(old_table));
        core.send(Command::SeedContacts(Box::new(old_contacts)));
        core.send(Command::UpdateIdentities(new_table));
        core.send(Command::EnsureKnownContacts);

        let rev = core.settle().await;
        assert!(rev.is_some());
        core.wait_idle().await;

        let full = core.full_snapshot().await.expect("full snapshot");
        assert_eq!(
            full.contacts.aliases.get("3000902").map(String::as_str),
            Some("Updated Alias 902")
        );
        let conv = full
            .conversations
            .conversations
            .iter()
            .find(|c| c.id == "3000902")
            .expect("known contact conversation created");
        assert_eq!(conv.name, "Updated Alias 902");
        assert_eq!(
            conv.avatar.as_deref(),
            Some("https://cdn.example.invalid/902_v2.jpg")
        );
        core.stop();
    }

    #[tokio::test]
    async fn seed_contacts_and_blocked_users_do_not_echo_stale_contacts_mirror() {
        let mut initial = CoreState::default();
        initial
            .conversations
            .pinned_ids
            .insert("3000902".to_owned());
        let core = CoreHandle::start_with_state(initial, Arc::new(NoopRunner), Handle::current());

        let mut old_contacts = crate::messages::ContactsState::default();
        old_contacts.friends.push(crate::messages::FriendEntry {
            id: "3000902".to_owned(),
            name: "Friend 902".to_owned(),
            zalo_name: "Friend 902".to_owned(),
            avatar: Some("https://cdn.example.invalid/902_v2.jpg".to_owned()),
            last_active_ms: None,
            online: false,
            section: "F".to_owned(),
            sort_key: "friend 902".to_owned(),
        });
        old_contacts
            .aliases
            .insert("3000902".to_owned(), "Alias 902".to_owned());

        let mut new_table = old_contacts.to_identity_table(&crate::groups::GroupsState::default());
        new_table
            .aliases
            .insert("3000902".to_owned(), "Updated Alias 902".to_owned());

        core.send(Command::SeedContacts(Box::new(old_contacts)));
        core.send(Command::SeedBlockedUsers(Some(vec![
            crate::messages::BlockedUserState {
                id: "3000999".to_owned(),
                name: "Blocked".to_owned(),
                avatar: None,
            },
        ])));
        core.send(Command::UpdateIdentities(new_table));
        core.send(Command::EnsureKnownContacts);

        let rev = core.settle().await;
        assert!(rev.is_some());
        core.wait_idle().await;

        let changes = core.next_changes().await.expect("conversation changes");
        assert!(
            changes.contacts.is_none(),
            "SeedContacts / SeedBlockedUsers must not echo stale ContactsState back to Swift mirror"
        );
        let convs = changes.conversations.expect("conversations dirty");
        assert_eq!(convs[0].id, "3000902");
        assert_eq!(convs[0].name, "Updated Alias 902");

        let full = core.full_snapshot().await.expect("full snapshot");
        assert_eq!(
            full.contacts
                .blocked_users
                .as_ref()
                .map(|b| b[0].id.as_str()),
            Some("3000999")
        );
        assert_eq!(
            core.identity_snapshot()
                .lookup_person("3000902")
                .as_ref()
                .map(|h| h.name.as_str()),
            Some("Updated Alias 902")
        );
        core.stop();
    }
}
