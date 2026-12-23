//! Inputs to the pure reducer: external commands and effect completions.

use crate::pins::{BoardRawTopics, PinnedList, RefreshBoardFollowup, UnpinBoardPurpose};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use olaz_api::{
    AutoDeleteFetchOutcome, BlockedUserEntry, GroupLink, GroupPendingMember,
    HiddenConversationsSnapshot, LinkCard, PollState, SendMessageResult,
};
use olaz_net::{
    LoginAccount, NetError, QrScanResult, QrTicket, ServerSettingsSource, SessionStatus,
};
use olaz_store::{
    MessagesAround, StoredCloudConversationSummary, StoredCloudMediaItem, StoredMessage,
};
use olaz_wire::{ChatMessage, Mention, ParsedWireEvent, TextStyle};
use olaz_ws::CursorMap;
use serde_json::{Map, Value};

use crate::actions::{MessageConfirmState, ReactFailure, RecallFailure};
use crate::cloud::{CloudItemKind, CloudServerSnapshot};
use crate::composer::{ComposerConfirm, ComposerOutcome};
use crate::conversations::{
    BatchApplyDelta, ConversationActionResult, ConversationPreview, ConversationSummary,
    IdentityTable, LocalAccountHydration, MessagePreviewInput,
};
use crate::effect::OpResult;
// U15
use crate::forward::{ComposerSendOutcome, FileResolutionOutcome, MediaResolutionOutcome};
use crate::groups::{
    GroupAdminAction, GroupAvatarUpload, GroupDetailPurpose, GroupsState, MemberProfilesPurpose,
};
use crate::media::{
    FileExistsPurpose, FileFetchOutcome, MediaCacheHit, MediaFetchOutcome, MediaKind,
    OutgoingFileProbe, SharedMediaKind, SharedMediaPage, UploadFileError, UploadedFileResult,
    UploadedPhotoResult, UploadedVideoResult, VideoMetadata,
};
use crate::messages::{BlockedUserState, ContactsState, HistoryFreshness};
use crate::notify::{
    CardActionOutcomeData, FriendRequestOriginKind, MuteInfo, NotifAuthorization, PinReminderRef,
    RawResponderBuckets,
};
use crate::state::{CoreFailKind, FailReason, PersistedTransportState};
use crate::stickers::{StickerEntry, StickerSource, StickerSuggestSetting};
use crate::typed_chat::TypedChatEnvelope;

// U13
/// Failure kind for `Input::SendStickerDone`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StickerSendError {
    /// Pre-send Signal/E2EE failure (no session, empty payload, or scripted `"e2ee_failed"`).
    E2eeFailed,
    /// API / transport failure message (logged under `sendSticker failed: ...`).
    Api(String),
}

// U5-send
/// Quote metadata passed across the `send_e2ee_text` host boundary.
#[derive(Clone, PartialEq, Eq)]
pub struct E2eeQuoteArg {
    pub msg_id: String,
    pub cli_msg_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub text: String,
    pub ts_ms: i64,
    /// `qmsgType` and `qmsgAttach` ([`olaz_wire::quote_body`]).
    pub msg_type: i64,
    pub attach: Option<String>,
    pub ttl_ms: i64,
}

impl fmt::Debug for E2eeQuoteArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("E2eeQuoteArg")
            .field("ts_ms", &self.ts_ms)
            .field("has_text", &!self.text.is_empty())
            .finish()
    }
}

/// Message metadata needed to send a read receipt (`sendSeenAPI`) on `mark_read`: one entry of the
/// official `sendSeen` `msgInfos.data` (`cmi, gmi, si, di, mt, st, at, cmd, ts`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SeenTarget {
    pub conv_id: String,
    pub msg_id: String,
    pub cli_msg_id: String,
    pub sender_id: String,
    /// Server time of the message in ms (`ts`), 0 when unknown (sent as -1).
    pub ts_ms: i64,
    /// Official `msgType` (`mt`), e.g. `webchat`; empty when unknown.
    pub msg_type: String,
    /// My uid: the `di` of an incoming 1-1 message.
    pub my_uid: String,
    /// The message is E2EE (log only; official sends both kinds through `seenv2`).
    pub is_e2ee: bool,
}

impl fmt::Debug for SeenTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeenTarget")
            .field("has_conv_id", &!self.conv_id.is_empty())
            .field("has_msg_id", &!self.msg_id.is_empty())
            .finish()
    }
}

/// Identifies which hidden-PIN flow invoked `syncAndPersistHiddenPin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HiddenPinSyncKind {
    HideNewPin { conv_id: String },
    SetPin { changed: bool },
}

// U4-bootstrap
/// Failure category of `/api/alias/list` during launch bootstrap step 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapAliasesError {
    /// Auth error (code 600 or -102): aborts bootstrap and expires the session.
    Auth,
    /// Non-auth error: logged/ignored and bootstrap proceeds.
    Other,
}

/// Commands sent from Swift (or test scripts) into the actor.
/// Outcome of `Effect::MediaQuerySharedMedia` from the SQLite store (U15).
#[derive(Clone, Debug, PartialEq)]
pub enum SharedMediaLoadOutcome {
    StoreOk(SharedMediaPage),
    StoreError,
    NoStore,
}

#[derive(Clone)]
pub enum Command {
    Start,
    RefreshQr,
    LogOut,
    SessionExpired {
        reason: String,
    },
    ApplyAccountProfile(LoginAccount),
    DrainChatPolling {
        max_batches: u32,
        notify_incoming: bool,
    },

    // --- Launch bootstrap domain (U4-bootstrap) ---
    Bootstrap {
        now_ms: i64,
    },

    // --- Conversations & conversation actions domain (U3) ---
    UpdateIdentities(IdentityTable),
    ApplyBatchDelta(BatchApplyDelta),
    UpdateConversationOnMessage {
        msg: MessagePreviewInput,
        increment_unread: bool,
    },
    EnsureKnownContacts,
    ResolveMissingNames,
    RefreshMentionPreviews,
    SetOpenConversation {
        id: Option<String>,
    },
    PinConversation {
        id: String,
    },
    UnpinConversation {
        id: String,
    },
    RequestPinBoard {
        id: String,
    },
    PinReplacing {
        unpin_ids: Vec<String>,
        pin_id: String,
    },
    MoveConversation {
        id: String,
        to_other: bool,
    },
    RequestDeleteConversation {
        id: String,
    },
    ConfirmDeleteConversation {
        id: String,
    },
    DismissConversationPrompt,
    SetConversationPrompt(Option<crate::conversations::ConversationPrompt>),
    MarkConversationRead {
        id: String,
        seen_target: Option<SeenTarget>,
    },
    MarkConversationUnread {
        id: String,
    },
    HideConversation {
        id: String,
        pin: String,
    },
    HideConversationNewPin {
        id: String,
        pin: String,
    },
    UnhideConversation {
        id: String,
        pin: Option<String>,
    },
    SetHiddenPin {
        pin: String,
        changed: bool,
    },
    ResetHiddenPin,
    SyncHiddenConversations,
    ApplyServerHiddenConversations {
        pin: String,
        thread_ids: Vec<String>,
    },
    HiddenSearch {
        query: String,
    },
    UnlockFromPinSearch {
        id: String,
    },
    UnlockHiddenConversation {
        id: String,
    },
    DropHiddenUnlock,
    RelockHidden,
    HandleConversationActions {
        state: Map<String, Value>,
    },
    HandleConversationExtras {
        state: Map<String, Value>,
    },
    SetConversationFilter {
        filter_type: i32,
        label_ids: Vec<String>,
    },
    SetConversationLabel {
        conversation_id: String,
        label_id: Option<String>,
    },
    CreateConversationLabel {
        name: String,
        color_hex: String,
        conversation_ids: Vec<String>,
        now_ms: i64,
        rand4: String,
    },
    UpdateConversationLabel {
        id: String,
        name: String,
        color_hex: String,
    },
    DeleteConversationLabel {
        id: String,
    },
    ReorderConversationLabels {
        ids: Vec<String>,
    },
    SyncConversationLabels,
    ReportConversationActionResult(ConversationActionResult),
    CheckHiddenPin {
        pin: String,
    },
    SyncConversationsSnapshot(Vec<ConversationSummary>),
    RebuildConversationExtras,
    RepublishConversationActions,
    ResetConversationActions,
    PersistConversations,
    ApplyBootstrapPinArchive {
        pinned_ids: Option<Vec<String>>,
        archived_ids: Option<Vec<String>>,
    },
    RemoveLocalConversation {
        id: String,
    },

    // --- Messages domain (U4) ---
    OpenConversation {
        id: String,
        preloaded: Vec<ChatMessage>,
        skip_local_read: bool,
    },
    CloseConversation,
    LoadOlderMessages {
        id: String,
    },
    ApplyBatchDirect {
        payload: Map<String, Value>,
        default_cmd: u16,
        fallback_conv_id: Option<String>,
        is_group_hint: Option<bool>,
        increment_unread: bool,
        notify_incoming: bool,
        persist_conversations: bool,
        probe_freshness: bool,
        now_ms: Option<i64>,
    },
    ApplyParsedEventsDirect {
        events: Vec<ParsedWireEvent>,
        increment_unread: bool,
        notify_incoming: bool,
        persist_conversations: bool,
    },
    WriteThroughUpsertMessage {
        msg: Box<ChatMessage>,
        replacing_client_id: Option<String>,
    },
    WriteThroughRemoveMessages {
        conv_id: String,
        ids: Vec<String>,
    },
    WriteThroughReplaceWindow {
        conv_id: String,
        messages: Vec<ChatMessage>,
    },
    WriteThroughSetHasMore {
        conv_id: String,
        has_more: bool,
    },
    WriteThroughRemoveWindow {
        conv_id: String,
    },
    /// Phone → computer sync ([`crate::phone_sync`]).
    PhoneSync(crate::reduce::phone_sync::SyncWrite),
    RefreshReactionNames {
        conv_id: Option<String>,
    },
    SeedHistoryFreshness(BTreeMap<String, HistoryFreshness>),
    SeedContacts(Box<ContactsState>),
    /// Seeds initial [`GroupsState`] (`details_json`, `member_cache`, `cached_groups`).
    SeedGroups(Box<GroupsState>),
    // U5
    HandleTyping {
        state: Map<String, Value>,
    },
    NotifyTyping {
        conv_id: String,
        now_ms: i64,
    },
    ResetOutgoingTyping {
        conv_id: String,
    },
    SetSendTypingEnabled {
        enabled: bool,
    },
    // U5-send
    /// Sends a text message (plain API or E2EE host boundary) with optimistic row insertion; with `link` it goes out
    /// as a link message (the card above the message box) and the text may be empty.
    SendText {
        conv_id: String,
        text: String,
        quote_id: Option<String>,
        mentions: Vec<Mention>,
        styles: Vec<TextStyle>,
        urgency: i64,
        client_id: i64,
        now_ms: i64,
        is_e2ee: Option<bool>,
        ttl_ms: Option<i64>,
        link: Option<LinkCard>,
    },
    /// Marks a conversation read using the core-owned message window for `seen_target`.
    MarkRead {
        id: String,
    },
    /// Replaces the set of 1-1 peer UIDs with active E2EE sessions.
    SetE2eeThreads(BTreeSet<String>),
    /// Updates a single conversation's auto-delete TTL in milliseconds (`0` disables).
    SetAutoDeleteTtl {
        conv_id: String,
        ttl_ms: i64,
    },
    // U8
    /// Opens the forward picker for a single message (or shows a blocked card).
    RequestForward {
        message: Box<ChatMessage>,
    },
    /// Opens the forward picker for Swift's current multi-message selection (oldest first).
    ForwardSelection {
        messages: Vec<ChatMessage>,
    },
    /// Dismisses the active forward picker request (e.g. sheet closed by user).
    ClearForwardRequest,
    /// Forwards one message to `targets`.
    Forward {
        message: Box<ChatMessage>,
        targets: Vec<String>,
        now_ms: i64,
    },
    /// Forwards all messages in the active `forward.request` to `targets`.
    ForwardAll {
        targets: Vec<String>,
        /// Text typed in the share dialog ("Nhập tin nhắn..."); empty when none.
        caption: String,
        now_ms: i64,
    },
    // U14
    /// Searches in-memory messages and SQLite history for `conv_id`, newest-first.
    SearchMessages {
        conv_id: String,
        query: String,
        limit: i64,
    },
    /// Ensures an older message is loaded into `messages.windows[conv_id]` from SQLite.
    EnsureMessageLoaded {
        conv_id: String,
        message: Box<ChatMessage>,
    },
    /// Finds and loads the message quoted by `message` in `conv_id`, returning its id.
    LoadQuotedMessage {
        conv_id: String,
        message: Box<ChatMessage>,
    },

    // U6
    React {
        conv_id: String,
        msg_id: String,
        emoji: String,
        remove_all: bool,
        now_ms: i64,
    },
    Recall {
        conv_id: String,
        msg_id: String,
        is_e2ee_thread: Option<bool>,
        now_ms: i64,
    },
    RecallMany {
        conv_id: String,
        msg_ids: Vec<String>,
        confirm: bool,
        now_ms: i64,
    },
    DeleteForMe {
        conv_id: String,
        msg_id: String,
        confirmed: bool,
        now_ms: i64,
    },
    DeleteMany {
        conv_id: String,
        msg_ids: Vec<String>,
        confirm: bool,
        now_ms: i64,
    },
    AnswerMessageConfirm {
        ok: bool,
        now_ms: i64,
    },
    AskMessageConfirm {
        confirm: Box<MessageConfirmState>,
    },
    SetStarred {
        conv_id: String,
        msg_id: String,
        on: bool,
    },
    UndoDelete,
    DismissDeleteUndo,
    LoadAutoDelete,
    SetAutoDelete {
        conv_id: String,
        ttl: i64,
        now_ms: i64,
    },
    PruneExpiredMessages {
        conv_id: String,
        now_ms: i64,
    },
    RecordSeenReactionKeys {
        keys: Vec<String>,
        persist: bool,
    },
    /// Merges a `getStatusMsg` answer: `(uid, seen msg id, received msg id)` per member.
    ApplyMessageStatus {
        conv_id: String,
        entries: Vec<(String, i64, i64)>,
    },
    // U16
    SetNotificationsEnabled {
        enabled: bool,
    },
    SetNotificationSound {
        enabled: bool,
    },
    SetMessagePreview {
        shown: bool,
    },
    SetNotifAuthorization {
        auth: NotifAuthorization,
    },
    MuteConversation {
        conv_id: String,
        duration_secs: i64,
        now_ms: i64,
    },
    UnmuteConversation {
        conv_id: String,
        now_ms: i64,
    },
    IsConversationMuted {
        conv_id: String,
        now_ms: i64,
    },
    HandleNotificationSettingsPayload {
        payload: Map<String, Value>,
    },
    LoadNotificationPreferences,
    NotifyIncomingBatch {
        messages: Vec<ChatMessage>,
        now_ms: i64,
    },
    PerformCardAction {
        conv_id: String,
        msg_id: String,
        action_ref: String,
    },
    SuggestedStickers {
        conv_id: String,
        msg_id: String,
    },
    ContactCardState {
        uid: String,
    },
    ContactProfile {
        uid: String,
    },
    PrepareFriendRequest {
        uid: String,
        conv_id: String,
        via: FriendRequestOriginKind,
    },
    SubmitFriendRequest {
        uid: String,
        message: String,
    },
    GroupInvitePreview {
        url: String,
    },
    JoinGroup {
        url: String,
        preview_group_id: Option<String>,
    },
    ReminderWatch {
        conv_id: String,
        msg_id: String,
        signature: String,
    },
    RespondReminder {
        conv_id: String,
        msg_id: String,
        accept: bool,
    },
    ReminderResponders {
        conv_id: String,
        msg_id: String,
    },
    ResetCardState,
    FireReminderWatchTimer {
        waiter_id: u64,
    },
    SyncPinReminderRefs {
        conv_id: String,
        refs: Vec<PinReminderRef>,
    },

    // --- Board pins domain (U7) ---
    RefreshBoardPins {
        conv_id: String,
    },
    RewatchPins,
    PinMessage {
        conv_id: String,
        msg_id: String,
    },
    Pin {
        conv_id: String,
        msg_id: String,
        replacing: Option<String>,
    },
    RequestUnpin {
        conv_id: String,
        topic_ref: String,
    },
    RequestUnpinMessage {
        conv_id: String,
        msg_id: String,
    },
    Unpin {
        conv_id: String,
        topic_ref: String,
    },
    HandlePinsState {
        state_json: Map<String, Value>,
    },
    HandlePinTopicEvent {
        conv_id: String,
    },
    LoadPinnedMessage {
        conv_id: String,
        topic_ref: String,
    },
    SeedPins {
        lists: BTreeMap<String, PinnedList>,
        raw_topics: BTreeMap<String, BoardRawTopics>,
    },
    // U12
    WatchPoll {
        id: String,
        conv_id: String,
        now_ms: i64,
    },
    RetryPoll {
        id: String,
        conv_id: String,
        now_ms: i64,
    },
    RewatchPolls {
        now_ms: i64,
    },
    RefreshPoll {
        id: String,
        now_ms: i64,
    },
    PollVoters {
        id: String,
    },
    RefreshPollPin {
        id: String,
        conv_id: String,
    },
    PinPoll {
        id: String,
        conv_id: String,
        confirming: Option<String>,
    },
    UnpinPoll {
        id: String,
        conv_id: String,
    },
    PollCapabilities {
        conv_id: String,
    },
    VotePoll {
        id: String,
        conv_id: String,
        draft: crate::polls::PollVoteDraft,
        detail: Option<crate::polls::PollDetail>,
        now_ms: i64,
    },
    LockPoll {
        id: String,
        conv_id: String,
        now_ms: i64,
    },
    SharePoll {
        id: String,
        conv_id: String,
    },
    CreatePoll {
        conv_id: String,
        draft: crate::polls::PollCreateDraft,
        config: crate::polls::PollConfig,
        can_pin: bool,
    },
    NotePollMessages {
        notices: Vec<crate::polls::PollMessageNotice>,
        now_ms: i64,
        host_already_armed: bool,
    },
    FirePollDebounce {
        poll_id: String,
        seq: u64,
        now_ms: i64,
    },
    HandlePollState {
        state: Map<String, Value>,
    },
    ResetPolls {
        sync_epoch: u64,
    },
    SeedPolls {
        polls: Box<crate::polls::PollsState>,
    },
    // --- Contacts, friend requests, phone lookup, block, alias (U9) ---
    RefreshContacts,
    PerformContactsSync,
    AcceptFriendRequest {
        uid: String,
    },
    DeclineFriendRequest {
        uid: String,
    },
    CancelFriendRequest {
        uid: String,
    },
    SendFriendRequest {
        uid: String,
        message: String,
    },
    FindFriendByPhone {
        phone: String,
    },
    ResetFriendSearch,
    HandleContactsState {
        state_json: String,
    },
    /// "Xóa bạn".
    RemoveFriend {
        uid: String,
    },
    LoadBlockedUsers,
    SetBlocked {
        uid: String,
        blocked: bool,
        name: String,
    },
    SaveAlias {
        uid: String,
        name: String,
    },
    SeedBlockedUsers(Option<Vec<BlockedUserState>>),
    // U11: zCloud
    RefreshCloud,
    /// Starts the zCloud backfill of "Cloud của tôi" unless one is running. Sent after `RefreshCloud` on launch
    /// and on the zCloud tab (`start_cloud_backfill`), so a refresh alone keeps its own requests.
    StartCloudBackfill,
    CloudList {
        conv_id: Option<String>,
        kind: Option<CloudItemKind>,
        sort_by_size: bool,
        ascending: bool,
        offset: i64,
        limit: i64,
    },
    CloudThumbnail {
        key: String,
    },
    CloudFetch {
        key: String,
    },
    CloudDelete {
        keys: Vec<String>,
    },
    CloudSetOffload {
        enabled: bool,
    },
    ResetCloud,

    // --- Stickers & composer side actions (U13) ---
    /// Fetch picker tabs (prepends recent tab `-2` when `recentStickers` is non-empty).
    StickerTabs,
    /// Fetch stickers in a tab (`-2` = recent, `0` = built-in Củ hành, `> 0` = server category).
    StickersInTab {
        id: i64,
    },
    /// Search stickers by keyword (max 40).
    SearchStickers {
        text: String,
    },
    /// Fetch typing sticker suggestions for `conv_id` and `text` (max 30; empty on E2EE/disabled).
    TypingStickerSuggestions {
        conv_id: String,
        text: String,
        is_e2ee: Option<bool>,
    },
    /// Send a sticker through the U5 send pipeline.
    SendSticker {
        conv_id: String,
        sticker: StickerEntry,
        source: StickerSource,
        client_id: i64,
        now_ms: i64,
        is_e2ee: Option<bool>,
    },
    /// Read persisted `stickerSuggest` preference without mutating in-memory `suggest_setting`.
    StickerSetting,
    /// Persist `stickerSuggest` preference and update in-memory `suggest_setting`.
    SetStickerSuggest {
        enabled: bool,
    },
    /// Test/seed helper: seed in-memory `suggest_setting` directly.
    SeedStickerSuggestSetting(Option<StickerSuggestSetting>),
    /// Clear sticker cache and in-memory suggest setting.
    ResetStickers,
    /// Read own contact card from current profile.
    MyCard,
    /// Send own contact card (plain or E2EE 1-1 via shared contact-card helper).
    SendMyCard {
        conv_id: String,
        with_phone: bool,
        client_id: Option<i64>,
        now_ms: i64,
        is_e2ee: Option<bool>,
    },
    /// Send the card of another person, e.g. a friend (plain or E2EE 1-1, like `SendMyCard`).
    SendContactCard {
        conv_id: String,
        contact_uid: String,
        name: String,
        avatar: Option<String>,
        client_id: Option<i64>,
        now_ms: i64,
        is_e2ee: Option<bool>,
    },
    /// Query reminder compose capabilities & limits for `conv_id`.
    ReminderComposeInfo {
        conv_id: String,
    },
    /// Create a reminder (enforces official title length limits before HTTP).
    CreateReminder {
        conv_id: String,
        title: String,
        start_ms: i64,
        repeat_mode: i64,
        pin: bool,
    },
    /// Answer the active composer confirm (`ok` is ignored on dismiss; queues 300 ms promotion).
    AnswerComposerConfirm {
        confirm_id: String,
        ok: bool,
    },
    /// Cancel any pending confirm promotion timer and clear active + queued confirms.
    DropComposerConfirms,
    /// Seed active + queued composer confirms.
    SeedComposerConfirms {
        active: Option<ComposerConfirm>,
        queued: Vec<ComposerConfirm>,
    },
    /// Report a composer outcome (`Failed` / `Pending` emit `HostCall::ShowCard`).
    ComposerReport {
        conv_id: String,
        outcome: ComposerOutcome,
    },
    /// Reset composer state (drops confirms and fails in-flight contact-card sends).
    ResetComposer,
    // U15
    /// Send one or more photos/videos/files via `ZaloEngine.sendMedia`.
    SendMedia {
        conv_id: String,
        paths: Vec<String>,
        /// The photo description ("Mô tả", official `desc`) every photo of this send carries; empty for none.
        caption: String,
        now_ms: i64,
    },
    /// Send one or more file attachments via `ZaloEngine.sendFiles`.
    SendFiles {
        conv_id: String,
        paths: Vec<String>,
        now_ms: i64,
    },
    /// ADR-035 "Gửi lại" on a cancelled file upload: drops its "Đã hủy" row and sends the file again.
    ResendCancelledUpload {
        conv_id: String,
        cli_id: String,
        now_ms: i64,
    },
    /// Shows and stores an encrypted GIF the host has sent: its echo cannot be read on this device.
    RecordSentGif {
        conv_id: String,
        msg_id: String,
        cli_id: String,
        url: String,
        now_ms: i64,
    },
    /// Resolve a message's photo, video, or video thumbnail (`ZaloEngine.resolveMedia`).
    ResolveMedia {
        conv_id: String,
        msg_id: String,
        kind: MediaKind,
        force: bool,
        now_ms: i64,
        /// Nonzero host token that `CancelMediaResolve` names; `0` means not cancellable.
        request_token: u64,
    },
    /// The caller of the `ResolveMedia` with this `request_token` went away (row left the
    /// screen): its waiter completes `Unavailable` and a still-queued flight with no other
    /// waiter is dropped (the old Swift `MediaResolver` behavior).
    CancelMediaResolve {
        request_token: u64,
    },
    /// Resolve and stage a file attachment (`ZaloEngine.resolveFile`).
    ResolveFile {
        conv_id: String,
        msg_id: String,
        name: String,
        url: Option<String>,
        force: bool,
        request_token: u64,
    },
    /// Query one page of shared media (`ZaloEngine.sharedMedia`).
    SharedMedia {
        conv_id: String,
        kind: SharedMediaKind,
        after_cursor: Option<String>,
        limit: usize,
    },
    /// Record a downloaded file path in `MediaState::downloaded_file_paths`.
    RememberDownloadedFile {
        key: String,
        path: String,
    },
    /// Remove a remembered downloaded file path.
    ForgetDownloadedFile {
        key: String,
    },
    /// Verify on disk whether a remembered downloaded file still exists (forgets if missing).
    CheckRememberedDownloadedFile {
        key: String,
    },
    /// Seed `downloaded_file_paths` map (pre-boot sync / tests).
    SeedDownloadedFilePaths(BTreeMap<String, String>),
    /// Seed cloud plan file-size limit before `cloud.snapshot.plan` is loaded.
    SeedMediaCloudFileLimit(Option<i64>),
    /// Reset media resolver, flights, and downloaded file paths.
    ResetMedia,

    // U10 groups
    CreateGroup {
        name: String,
        members: Vec<String>,
        avatar: Option<GroupAvatarUpload>,
        /// "Tạo cộng đồng": `groupType` 2.
        community: bool,
        now_ms: i64,
    },
    RenameGroup {
        group_id: String,
        name: String,
        now_ms: i64,
    },
    InviteGroupMembers {
        group_id: String,
        member_ids: Vec<String>,
        now_ms: i64,
    },
    KickGroupMember {
        group_id: String,
        member_id: String,
        now_ms: i64,
    },
    LeaveGroup {
        group_id: String,
        silent: bool,
        /// "Giải tán nhóm" (owner): `/api/group/disperse` instead of leaving.
        disperse: bool,
    },
    RefreshGroupMetadata {
        group_id: String,
        now_ms: i64,
    },
    MentionCandidates {
        group_id: String,
        query: String,
        excluding: Vec<String>,
    },
    LoadGroupMembers {
        group_id: String,
        now_ms: i64,
    },
    SetGroupAdmin {
        group_id: String,
        uid: String,
        admin: bool,
        now_ms: i64,
    },
    ChangeGroupOwner {
        group_id: String,
        uid: String,
        now_ms: i64,
    },
    BlockGroupMember {
        group_id: String,
        uid: String,
        now_ms: i64,
    },
    FetchGroupPending {
        group_id: String,
    },
    ReviewGroupPending {
        group_id: String,
        uids: Vec<String>,
        approve: bool,
        now_ms: i64,
    },
    /// One "Quản lý nhóm" switch (`setting` key such as `joinAppr`, `blockName`, `lockSendMsg`).
    SetGroupSetting {
        group_id: String,
        key: String,
        on: bool,
        now_ms: i64,
    },
    UnblockGroupMember {
        group_id: String,
        uid: String,
        now_ms: i64,
    },
    UpgradeGroupToCommunity {
        group_id: String,
        now_ms: i64,
    },
    FetchGroupLink {
        group_id: String,
    },
    SetGroupLink {
        group_id: String,
        renew: bool,
    },
    HandleGroupEventNotice {
        act: String,
        data: Map<String, Value>,
        ts: i64,
        now_ms: i64,
    },
    ClearGroupNavigationRequest,
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start => f.write_str("Start"),
            Self::RefreshQr => f.write_str("RefreshQr"),
            Self::LogOut => f.write_str("LogOut"),
            Self::SessionExpired { reason } => f
                .debug_struct("SessionExpired")
                .field("reason_len", &reason.len())
                .finish(),
            Self::ApplyAccountProfile(acc) => f
                .debug_struct("ApplyAccountProfile")
                .field("has_uid", &!acc.user_id.is_empty())
                .finish(),
            Self::DrainChatPolling {
                max_batches,
                notify_incoming,
            } => f
                .debug_struct("DrainChatPolling")
                .field("max_batches", max_batches)
                .field("notify_incoming", notify_incoming)
                .finish(),
            // U4-bootstrap
            Self::Bootstrap { now_ms } => {
                f.debug_struct("Bootstrap").field("now_ms", now_ms).finish()
            }
            Self::UpdateIdentities(tbl) => f.debug_tuple("UpdateIdentities").field(tbl).finish(),
            Self::ApplyBatchDelta(d) => f.debug_tuple("ApplyBatchDelta").field(d).finish(),
            Self::UpdateConversationOnMessage {
                msg,
                increment_unread,
            } => f
                .debug_struct("UpdateConversationOnMessage")
                .field("msg", msg)
                .field("increment_unread", increment_unread)
                .finish(),
            Self::EnsureKnownContacts => f.write_str("EnsureKnownContacts"),
            Self::ResolveMissingNames => f.write_str("ResolveMissingNames"),
            Self::RefreshMentionPreviews => f.write_str("RefreshMentionPreviews"),
            Self::SetOpenConversation { id } => f
                .debug_struct("SetOpenConversation")
                .field("has_id", &id.is_some())
                .finish(),
            Self::PinConversation { .. } => f.write_str("PinConversation"),
            Self::UnpinConversation { .. } => f.write_str("UnpinConversation"),
            Self::RequestPinBoard { .. } => f.write_str("RequestPinBoard"),
            Self::PinReplacing { unpin_ids, .. } => f
                .debug_struct("PinReplacing")
                .field("unpin_count", &unpin_ids.len())
                .finish(),
            Self::MoveConversation { to_other, .. } => f
                .debug_struct("MoveConversation")
                .field("to_other", to_other)
                .finish(),
            Self::RequestDeleteConversation { .. } => f.write_str("RequestDeleteConversation"),
            Self::ConfirmDeleteConversation { .. } => f.write_str("ConfirmDeleteConversation"),
            Self::DismissConversationPrompt => f.write_str("DismissConversationPrompt"),
            Self::SetConversationPrompt(p) => {
                f.debug_tuple("SetConversationPrompt").field(p).finish()
            }
            Self::MarkConversationRead { seen_target, .. } => f
                .debug_struct("MarkConversationRead")
                .field("has_seen", &seen_target.is_some())
                .finish(),
            Self::MarkConversationUnread { .. } => f.write_str("MarkConversationUnread"),
            Self::HideConversation { .. } => f.write_str("HideConversation"),
            Self::HideConversationNewPin { .. } => f.write_str("HideConversationNewPin"),
            Self::UnhideConversation { pin, .. } => f
                .debug_struct("UnhideConversation")
                .field("has_pin", &pin.is_some())
                .finish(),
            Self::SetHiddenPin { changed, .. } => f
                .debug_struct("SetHiddenPin")
                .field("changed", changed)
                .finish(),
            Self::ResetHiddenPin => f.write_str("ResetHiddenPin"),
            Self::SyncHiddenConversations => f.write_str("SyncHiddenConversations"),
            Self::ApplyServerHiddenConversations { pin, thread_ids } => f
                .debug_struct("ApplyServerHiddenConversations")
                .field("has_pin", &!pin.is_empty())
                .field("thread_count", &thread_ids.len())
                .finish(),
            Self::HiddenSearch { query } => f
                .debug_struct("HiddenSearch")
                .field("query_len", &query.len())
                .finish(),
            Self::UnlockFromPinSearch { .. } => f.write_str("UnlockFromPinSearch"),
            Self::UnlockHiddenConversation { .. } => f.write_str("UnlockHiddenConversation"),
            Self::DropHiddenUnlock => f.write_str("DropHiddenUnlock"),
            Self::RelockHidden => f.write_str("RelockHidden"),
            Self::HandleConversationActions { state } => f
                .debug_struct("HandleConversationActions")
                .field("keys", &state.len())
                .finish(),
            Self::HandleConversationExtras { state } => f
                .debug_struct("HandleConversationExtras")
                .field("keys", &state.len())
                .finish(),
            Self::SetConversationFilter {
                filter_type,
                label_ids,
            } => f
                .debug_struct("SetConversationFilter")
                .field("filter_type", filter_type)
                .field("label_count", &label_ids.len())
                .finish(),
            Self::SetConversationLabel { label_id, .. } => f
                .debug_struct("SetConversationLabel")
                .field("has_label", &label_id.is_some())
                .finish(),
            Self::CreateConversationLabel {
                conversation_ids, ..
            } => f
                .debug_struct("CreateConversationLabel")
                .field("conv_count", &conversation_ids.len())
                .finish(),
            Self::UpdateConversationLabel { .. } => f.write_str("UpdateConversationLabel"),
            Self::DeleteConversationLabel { .. } => f.write_str("DeleteConversationLabel"),
            Self::ReorderConversationLabels { ids } => f
                .debug_struct("ReorderConversationLabels")
                .field("count", &ids.len())
                .finish(),
            Self::SyncConversationLabels => f.write_str("SyncConversationLabels"),
            Self::ReportConversationActionResult(r) => f
                .debug_tuple("ReportConversationActionResult")
                .field(r)
                .finish(),
            Self::CheckHiddenPin { .. } => f.write_str("CheckHiddenPin"),
            Self::SyncConversationsSnapshot(list) => f
                .debug_struct("SyncConversationsSnapshot")
                .field("count", &list.len())
                .finish(),
            Self::RebuildConversationExtras => f.write_str("RebuildConversationExtras"),
            Self::RepublishConversationActions => f.write_str("RepublishConversationActions"),
            Self::ResetConversationActions => f.write_str("ResetConversationActions"),
            Self::PersistConversations => f.write_str("PersistConversations"),
            Self::ApplyBootstrapPinArchive {
                pinned_ids,
                archived_ids,
            } => f
                .debug_struct("ApplyBootstrapPinArchive")
                .field("pinned_count", &pinned_ids.as_ref().map(Vec::len))
                .field("archived_count", &archived_ids.as_ref().map(Vec::len))
                .finish(),
            Self::RemoveLocalConversation { .. } => f.write_str("RemoveLocalConversation"),
            Self::OpenConversation { preloaded, .. } => f
                .debug_struct("OpenConversation")
                .field("preloaded", &preloaded.len())
                .finish(),
            Self::CloseConversation => f.write_str("CloseConversation"),
            Self::LoadOlderMessages { .. } => f.write_str("LoadOlderMessages"),
            Self::ApplyBatchDirect { default_cmd, .. } => f
                .debug_struct("ApplyBatchDirect")
                .field("default_cmd", default_cmd)
                .finish(),
            Self::ApplyParsedEventsDirect { events, .. } => f
                .debug_struct("ApplyParsedEventsDirect")
                .field("count", &events.len())
                .finish(),
            Self::WriteThroughUpsertMessage { .. } => f.write_str("WriteThroughUpsertMessage"),
            Self::WriteThroughRemoveMessages { ids, .. } => f
                .debug_struct("WriteThroughRemoveMessages")
                .field("count", &ids.len())
                .finish(),
            Self::WriteThroughReplaceWindow { messages, .. } => f
                .debug_struct("WriteThroughReplaceWindow")
                .field("count", &messages.len())
                .finish(),
            Self::WriteThroughSetHasMore { has_more, .. } => f
                .debug_struct("WriteThroughSetHasMore")
                .field("has_more", has_more)
                .finish(),
            Self::WriteThroughRemoveWindow { .. } => f.write_str("WriteThroughRemoveWindow"),
            Self::PhoneSync(write) => f.debug_tuple("PhoneSync").field(write).finish(),
            Self::RefreshReactionNames { .. } => f.write_str("RefreshReactionNames"),
            Self::SeedHistoryFreshness(m) => f
                .debug_struct("SeedHistoryFreshness")
                .field("count", &m.len())
                .finish(),
            Self::SeedContacts(c) => f.debug_tuple("SeedContacts").field(c).finish(),
            Self::SeedGroups(g) => f.debug_tuple("SeedGroups").field(g).finish(),
            // U5
            Self::HandleTyping { state } => f
                .debug_struct("HandleTyping")
                .field("keys", &state.len())
                .finish(),
            Self::NotifyTyping { now_ms, .. } => f
                .debug_struct("NotifyTyping")
                .field("now_ms", now_ms)
                .finish(),
            Self::ResetOutgoingTyping { .. } => f.write_str("ResetOutgoingTyping"),
            Self::SetSendTypingEnabled { enabled } => f
                .debug_struct("SetSendTypingEnabled")
                .field("enabled", enabled)
                .finish(),
            // U5-send
            Self::SendText {
                quote_id,
                mentions,
                styles,
                urgency,
                now_ms,
                is_e2ee,
                ttl_ms,
                link,
                ..
            } => f
                .debug_struct("SendText")
                .field("has_quote", &quote_id.is_some())
                .field("mentions_count", &mentions.len())
                .field("styles_count", &styles.len())
                .field("urgency", urgency)
                .field("now_ms", now_ms)
                .field("is_e2ee_override", is_e2ee)
                .field("ttl_ms_override", ttl_ms)
                .field("has_link", &link.is_some())
                .finish(),
            Self::MarkRead { .. } => f.write_str("MarkRead"),
            Self::SetE2eeThreads(threads) => f
                .debug_struct("SetE2eeThreads")
                .field("count", &threads.len())
                .finish(),
            Self::SetAutoDeleteTtl { ttl_ms, .. } => f
                .debug_struct("SetAutoDeleteTtl")
                .field("ttl_ms", ttl_ms)
                .finish(),
            // U14
            Self::SearchMessages { query, limit, .. } => f
                .debug_struct("SearchMessages")
                .field("query_len", &query.len())
                .field("limit", limit)
                .finish(),
            Self::EnsureMessageLoaded { .. } => f.write_str("EnsureMessageLoaded"),
            Self::LoadQuotedMessage { .. } => f.write_str("LoadQuotedMessage"),
            // U8
            Self::RequestForward { .. } => f.write_str("RequestForward"),
            Self::ForwardSelection { messages } => f
                .debug_struct("ForwardSelection")
                .field("count", &messages.len())
                .finish(),
            Self::ClearForwardRequest => f.write_str("ClearForwardRequest"),
            Self::Forward { targets, .. } => f
                .debug_struct("Forward")
                .field("targets_count", &targets.len())
                .finish(),
            Self::ForwardAll { targets, .. } => f
                .debug_struct("ForwardAll")
                .field("targets_count", &targets.len())
                .finish(),
            // U6
            Self::React {
                remove_all, now_ms, ..
            } => f
                .debug_struct("React")
                .field("remove_all", remove_all)
                .field("now_ms", now_ms)
                .finish(),
            Self::Recall {
                is_e2ee_thread,
                now_ms,
                ..
            } => f
                .debug_struct("Recall")
                .field("is_e2ee_thread", is_e2ee_thread)
                .field("now_ms", now_ms)
                .finish(),
            Self::RecallMany {
                msg_ids,
                confirm,
                now_ms,
                ..
            } => f
                .debug_struct("RecallMany")
                .field("count", &msg_ids.len())
                .field("confirm", confirm)
                .field("now_ms", now_ms)
                .finish(),
            Self::DeleteForMe {
                confirmed, now_ms, ..
            } => f
                .debug_struct("DeleteForMe")
                .field("confirmed", confirmed)
                .field("now_ms", now_ms)
                .finish(),
            Self::DeleteMany {
                msg_ids,
                confirm,
                now_ms,
                ..
            } => f
                .debug_struct("DeleteMany")
                .field("count", &msg_ids.len())
                .field("confirm", confirm)
                .field("now_ms", now_ms)
                .finish(),
            Self::AnswerMessageConfirm { ok, now_ms } => f
                .debug_struct("AnswerMessageConfirm")
                .field("ok", ok)
                .field("now_ms", now_ms)
                .finish(),
            Self::AskMessageConfirm { confirm } => {
                f.debug_tuple("AskMessageConfirm").field(confirm).finish()
            }
            Self::SetStarred { on, .. } => f.debug_struct("SetStarred").field("on", on).finish(),
            Self::UndoDelete => f.write_str("UndoDelete"),
            Self::DismissDeleteUndo => f.write_str("DismissDeleteUndo"),
            Self::LoadAutoDelete => f.write_str("LoadAutoDelete"),
            Self::SetAutoDelete { ttl, now_ms, .. } => f
                .debug_struct("SetAutoDelete")
                .field("ttl", ttl)
                .field("now_ms", now_ms)
                .finish(),
            Self::PruneExpiredMessages { now_ms, .. } => f
                .debug_struct("PruneExpiredMessages")
                .field("now_ms", now_ms)
                .finish(),
            Self::ApplyMessageStatus { entries, .. } => f
                .debug_struct("ApplyMessageStatus")
                .field("count", &entries.len())
                .finish(),
            Self::RecordSeenReactionKeys { keys, persist } => f
                .debug_struct("RecordSeenReactionKeys")
                .field("count", &keys.len())
                .field("persist", persist)
                .finish(),
            // U16
            Self::SetNotificationsEnabled { enabled } => f
                .debug_struct("SetNotificationsEnabled")
                .field("enabled", enabled)
                .finish(),
            Self::SetNotificationSound { enabled } => f
                .debug_struct("SetNotificationSound")
                .field("enabled", enabled)
                .finish(),
            Self::SetMessagePreview { shown } => f
                .debug_struct("SetMessagePreview")
                .field("shown", shown)
                .finish(),
            Self::SetNotifAuthorization { auth } => f
                .debug_struct("SetNotifAuthorization")
                .field("auth", auth)
                .finish(),
            Self::MuteConversation {
                duration_secs,
                now_ms,
                ..
            } => f
                .debug_struct("MuteConversation")
                .field("duration_secs", duration_secs)
                .field("now_ms", now_ms)
                .finish(),
            Self::UnmuteConversation { now_ms, .. } => f
                .debug_struct("UnmuteConversation")
                .field("now_ms", now_ms)
                .finish(),
            Self::IsConversationMuted { now_ms, .. } => f
                .debug_struct("IsConversationMuted")
                .field("now_ms", now_ms)
                .finish(),
            Self::HandleNotificationSettingsPayload { payload } => f
                .debug_struct("HandleNotificationSettingsPayload")
                .field("keys", &payload.len())
                .finish(),
            Self::LoadNotificationPreferences => f.write_str("LoadNotificationPreferences"),
            Self::NotifyIncomingBatch { messages, now_ms } => f
                .debug_struct("NotifyIncomingBatch")
                .field("count", &messages.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::PerformCardAction { .. } => f.write_str("PerformCardAction"),
            Self::SuggestedStickers { .. } => f.write_str("SuggestedStickers"),
            Self::ContactCardState { .. } => f.write_str("ContactCardState"),
            Self::ContactProfile { .. } => f.write_str("ContactProfile"),
            Self::PrepareFriendRequest { via, .. } => f
                .debug_struct("PrepareFriendRequest")
                .field("via", via)
                .finish(),
            Self::SubmitFriendRequest { message, .. } => f
                .debug_struct("SubmitFriendRequest")
                .field("msg_len", &message.len())
                .finish(),
            Self::GroupInvitePreview { .. } => f.write_str("GroupInvitePreview"),
            Self::JoinGroup {
                preview_group_id, ..
            } => f
                .debug_struct("JoinGroup")
                .field("has_preview_gid", &preview_group_id.is_some())
                .finish(),
            Self::ReminderWatch { signature, .. } => f
                .debug_struct("ReminderWatch")
                .field("has_sig", &!signature.is_empty())
                .finish(),
            Self::RespondReminder { accept, .. } => f
                .debug_struct("RespondReminder")
                .field("accept", accept)
                .finish(),
            Self::ReminderResponders { .. } => f.write_str("ReminderResponders"),
            Self::ResetCardState => f.write_str("ResetCardState"),
            Self::FireReminderWatchTimer { waiter_id } => f
                .debug_struct("FireReminderWatchTimer")
                .field("waiter_id", waiter_id)
                .finish(),
            Self::SyncPinReminderRefs { refs, .. } => f
                .debug_struct("SyncPinReminderRefs")
                .field("count", &refs.len())
                .finish(),
            // U7
            Self::RefreshBoardPins { .. } => f.write_str("RefreshBoardPins"),
            Self::RewatchPins => f.write_str("RewatchPins"),
            Self::PinMessage { .. } => f.write_str("PinMessage"),
            Self::Pin { replacing, .. } => f
                .debug_struct("Pin")
                .field("has_replacing", &replacing.is_some())
                .finish(),
            Self::RequestUnpin { .. } => f.write_str("RequestUnpin"),
            Self::RequestUnpinMessage { .. } => f.write_str("RequestUnpinMessage"),
            Self::Unpin { .. } => f.write_str("Unpin"),
            Self::HandlePinsState { state_json } => f
                .debug_struct("HandlePinsState")
                .field("keys", &state_json.len())
                .finish(),
            Self::HandlePinTopicEvent { .. } => f.write_str("HandlePinTopicEvent"),
            Self::LoadPinnedMessage { .. } => f.write_str("LoadPinnedMessage"),
            Self::SeedPins { lists, raw_topics } => f
                .debug_struct("SeedPins")
                .field("lists", &lists.len())
                .field("raw_topics", &raw_topics.len())
                .finish(),
            // U12
            Self::WatchPoll { now_ms, .. } => {
                f.debug_struct("WatchPoll").field("now_ms", now_ms).finish()
            }
            Self::RetryPoll { now_ms, .. } => {
                f.debug_struct("RetryPoll").field("now_ms", now_ms).finish()
            }
            Self::RewatchPolls { now_ms } => f
                .debug_struct("RewatchPolls")
                .field("now_ms", now_ms)
                .finish(),
            Self::RefreshPoll { now_ms, .. } => f
                .debug_struct("RefreshPoll")
                .field("now_ms", now_ms)
                .finish(),
            Self::PollVoters { .. } => f.write_str("PollVoters"),
            Self::RefreshPollPin { .. } => f.write_str("RefreshPollPin"),
            Self::PinPoll { confirming, .. } => f
                .debug_struct("PinPoll")
                .field("has_confirming", &confirming.is_some())
                .finish(),
            Self::UnpinPoll { .. } => f.write_str("UnpinPoll"),
            Self::PollCapabilities { .. } => f.write_str("PollCapabilities"),
            Self::VotePoll { draft, now_ms, .. } => f
                .debug_struct("VotePoll")
                .field("draft", draft)
                .field("now_ms", now_ms)
                .finish(),
            Self::LockPoll { now_ms, .. } => {
                f.debug_struct("LockPoll").field("now_ms", now_ms).finish()
            }
            Self::SharePoll { .. } => f.write_str("SharePoll"),
            Self::CreatePoll {
                draft,
                config,
                can_pin,
                ..
            } => f
                .debug_struct("CreatePoll")
                .field("draft", draft)
                .field("config", config)
                .field("can_pin", can_pin)
                .finish(),
            Self::NotePollMessages {
                notices,
                now_ms,
                host_already_armed,
            } => f
                .debug_struct("NotePollMessages")
                .field("count", &notices.len())
                .field("now_ms", now_ms)
                .field("host_already_armed", host_already_armed)
                .finish(),
            Self::FirePollDebounce { seq, now_ms, .. } => f
                .debug_struct("FirePollDebounce")
                .field("seq", seq)
                .field("now_ms", now_ms)
                .finish(),
            Self::HandlePollState { state } => f
                .debug_struct("HandlePollState")
                .field("keys", &state.len())
                .finish(),
            Self::ResetPolls { sync_epoch } => f
                .debug_struct("ResetPolls")
                .field("sync_epoch", sync_epoch)
                .finish(),
            Self::SeedPolls { polls } => f.debug_tuple("SeedPolls").field(polls).finish(),
            // U9
            Self::RefreshContacts => f.write_str("RefreshContacts"),
            Self::PerformContactsSync => f.write_str("PerformContactsSync"),
            Self::AcceptFriendRequest { .. } => f.write_str("AcceptFriendRequest"),
            Self::DeclineFriendRequest { .. } => f.write_str("DeclineFriendRequest"),
            Self::CancelFriendRequest { .. } => f.write_str("CancelFriendRequest"),
            Self::SendFriendRequest { message, .. } => f
                .debug_struct("SendFriendRequest")
                .field("msg_len", &message.len())
                .finish(),
            Self::FindFriendByPhone { .. } => f.write_str("FindFriendByPhone"),
            Self::ResetFriendSearch => f.write_str("ResetFriendSearch"),
            Self::HandleContactsState { state_json } => f
                .debug_struct("HandleContactsState")
                .field("bytes", &state_json.len())
                .finish(),
            Self::RemoveFriend { .. } => f.write_str("RemoveFriend"),
            Self::LoadBlockedUsers => f.write_str("LoadBlockedUsers"),
            Self::SetBlocked { blocked, .. } => f
                .debug_struct("SetBlocked")
                .field("blocked", blocked)
                .finish(),
            Self::SaveAlias { name, .. } => f
                .debug_struct("SaveAlias")
                .field("has_name", &!name.trim().is_empty())
                .finish(),
            Self::SeedBlockedUsers(users) => f
                .debug_struct("SeedBlockedUsers")
                .field("count", &users.as_ref().map(Vec::len))
                .finish(),
            Self::RefreshCloud => f.write_str("RefreshCloud"),
            Self::StartCloudBackfill => f.write_str("StartCloudBackfill"),
            Self::CloudList {
                kind,
                sort_by_size,
                ascending,
                offset,
                limit,
                ..
            } => f
                .debug_struct("CloudList")
                .field("kind", kind)
                .field("sort_by_size", sort_by_size)
                .field("ascending", ascending)
                .field("offset", offset)
                .field("limit", limit)
                .finish(),
            Self::CloudThumbnail { .. } => f.write_str("CloudThumbnail"),
            Self::CloudFetch { .. } => f.write_str("CloudFetch"),
            Self::CloudDelete { keys } => f
                .debug_struct("CloudDelete")
                .field("count", &keys.len())
                .finish(),
            Self::CloudSetOffload { enabled } => f
                .debug_struct("CloudSetOffload")
                .field("enabled", enabled)
                .finish(),
            Self::ResetCloud => f.write_str("ResetCloud"),
            // U13
            Self::StickerTabs => f.write_str("StickerTabs"),
            Self::StickersInTab { id } => f.debug_struct("StickersInTab").field("id", id).finish(),
            Self::SearchStickers { text } => f
                .debug_struct("SearchStickers")
                .field("len", &text.len())
                .finish(),
            Self::TypingStickerSuggestions { text, is_e2ee, .. } => f
                .debug_struct("TypingStickerSuggestions")
                .field("len", &text.len())
                .field("is_e2ee", is_e2ee)
                .finish(),
            Self::SendSticker {
                sticker,
                source,
                is_e2ee,
                ..
            } => f
                .debug_struct("SendSticker")
                .field("sticker", sticker)
                .field("source", source)
                .field("is_e2ee", is_e2ee)
                .finish(),
            Self::StickerSetting => f.write_str("StickerSetting"),
            Self::SetStickerSuggest { enabled } => f
                .debug_struct("SetStickerSuggest")
                .field("enabled", enabled)
                .finish(),
            Self::SeedStickerSuggestSetting(s) => {
                f.debug_tuple("SeedStickerSuggestSetting").field(s).finish()
            }
            Self::ResetStickers => f.write_str("ResetStickers"),
            Self::MyCard => f.write_str("MyCard"),
            Self::SendMyCard {
                with_phone,
                is_e2ee,
                ..
            } => f
                .debug_struct("SendMyCard")
                .field("with_phone", with_phone)
                .field("is_e2ee", is_e2ee)
                .finish(),
            Self::SendContactCard { is_e2ee, .. } => f
                .debug_struct("SendContactCard")
                .field("is_e2ee", is_e2ee)
                .finish(),
            Self::ReminderComposeInfo { .. } => f.write_str("ReminderComposeInfo"),
            Self::CreateReminder {
                repeat_mode, pin, ..
            } => f
                .debug_struct("CreateReminder")
                .field("repeat_mode", repeat_mode)
                .field("pin", pin)
                .finish(),
            Self::AnswerComposerConfirm { ok, .. } => f
                .debug_struct("AnswerComposerConfirm")
                .field("ok", ok)
                .finish(),
            Self::DropComposerConfirms => f.write_str("DropComposerConfirms"),
            Self::SeedComposerConfirms { active, queued } => f
                .debug_struct("SeedComposerConfirms")
                .field("has_active", &active.is_some())
                .field("queued_count", &queued.len())
                .finish(),
            Self::ComposerReport { outcome, .. } => f
                .debug_struct("ComposerReport")
                .field("outcome", outcome)
                .finish(),
            Self::ResetComposer => f.write_str("ResetComposer"),
            // U15
            Self::SendMedia { paths, .. } => f
                .debug_struct("SendMedia")
                .field("paths", &paths.len())
                .finish(),
            Self::SendFiles { paths, .. } => f
                .debug_struct("SendFiles")
                .field("paths", &paths.len())
                .finish(),
            Self::ResendCancelledUpload { .. } => f.write_str("ResendCancelledUpload"),
            Self::RecordSentGif { .. } => f.write_str("RecordSentGif"),
            Self::ResolveMedia { kind, force, .. } => f
                .debug_struct("ResolveMedia")
                .field("kind", kind)
                .field("force", force)
                .finish(),
            Self::CancelMediaResolve { request_token } => f
                .debug_struct("CancelMediaResolve")
                .field("request_token", request_token)
                .finish(),
            Self::ResolveFile { force, .. } => {
                f.debug_struct("ResolveFile").field("force", force).finish()
            }
            Self::SharedMedia { kind, limit, .. } => f
                .debug_struct("SharedMedia")
                .field("kind", kind)
                .field("limit", limit)
                .finish(),
            Self::RememberDownloadedFile { .. } => f.write_str("RememberDownloadedFile"),
            Self::ForgetDownloadedFile { .. } => f.write_str("ForgetDownloadedFile"),
            Self::CheckRememberedDownloadedFile { .. } => {
                f.write_str("CheckRememberedDownloadedFile")
            }
            Self::SeedDownloadedFilePaths(m) => f
                .debug_struct("SeedDownloadedFilePaths")
                .field("count", &m.len())
                .finish(),
            Self::SeedMediaCloudFileLimit(l) => {
                f.debug_tuple("SeedMediaCloudFileLimit").field(l).finish()
            }
            Self::ResetMedia => f.write_str("ResetMedia"),
            // U10 groups
            Self::CreateGroup {
                members, avatar, ..
            } => f
                .debug_struct("CreateGroup")
                .field("members_count", &members.len())
                .field("has_avatar", &avatar.is_some())
                .finish(),
            Self::RenameGroup { .. } => f.write_str("RenameGroup"),
            Self::InviteGroupMembers { member_ids, .. } => f
                .debug_struct("InviteGroupMembers")
                .field("members_count", &member_ids.len())
                .finish(),
            Self::KickGroupMember { .. } => f.write_str("KickGroupMember"),
            Self::LeaveGroup {
                silent, disperse, ..
            } => f
                .debug_struct("LeaveGroup")
                .field("silent", silent)
                .field("disperse", disperse)
                .finish(),
            Self::RefreshGroupMetadata { .. } => f.write_str("RefreshGroupMetadata"),
            Self::MentionCandidates { excluding, .. } => f
                .debug_struct("MentionCandidates")
                .field("excluding_count", &excluding.len())
                .finish(),
            Self::LoadGroupMembers { .. } => f.write_str("LoadGroupMembers"),
            Self::SetGroupAdmin { admin, .. } => f
                .debug_struct("SetGroupAdmin")
                .field("admin", admin)
                .finish(),
            Self::ChangeGroupOwner { .. } => f.write_str("ChangeGroupOwner"),
            Self::BlockGroupMember { .. } => f.write_str("BlockGroupMember"),
            Self::FetchGroupPending { .. } => f.write_str("FetchGroupPending"),
            Self::ReviewGroupPending { uids, approve, .. } => f
                .debug_struct("ReviewGroupPending")
                .field("uids_count", &uids.len())
                .field("approve", approve)
                .finish(),
            Self::SetGroupSetting { key, on, .. } => f
                .debug_struct("SetGroupSetting")
                .field("key", key)
                .field("on", on)
                .finish(),
            Self::UnblockGroupMember { .. } => f.write_str("UnblockGroupMember"),
            Self::UpgradeGroupToCommunity { .. } => f.write_str("UpgradeGroupToCommunity"),
            Self::FetchGroupLink { .. } => f.write_str("FetchGroupLink"),
            Self::SetGroupLink { renew, .. } => f
                .debug_struct("SetGroupLink")
                .field("renew", renew)
                .finish(),
            Self::HandleGroupEventNotice { act, ts, .. } => f
                .debug_struct("HandleGroupEventNotice")
                .field("act", act)
                .field("ts", ts)
                .finish(),
            Self::ClearGroupNavigationRequest => f.write_str("ClearGroupNavigationRequest"),
        }
    }
}

/// Identifies which flow awaits `HostCall::PrepareStore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreToken {
    Boot(u64),
    Qr(u64),
}

/// Legacy WKWebView / HTTPCookieStorage credentials returned by `Host::load_legacy_cookie`.
#[derive(Clone, PartialEq, Eq)]
pub struct LegacyCookie {
    pub zpw_sek: String,
    pub imei: Option<String>,
}

impl fmt::Debug for LegacyCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LegacyCookie")
            .field("has_sek", &!self.zpw_sek.is_empty())
            .field("has_imei", &self.imei.is_some())
            .finish()
    }
}

/// Result of `complete_login` in the effect runner.
#[derive(Clone)]
pub struct CompletedLogin {
    pub account: LoginAccount,
    pub ws_endpoints: Vec<String>,
    pub profile_synced: bool,
}

impl fmt::Debug for CompletedLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompletedLogin")
            .field("has_uid", &!self.account.user_id.is_empty())
            .field("ws_count", &self.ws_endpoints.len())
            .field("profile_synced", &self.profile_synced)
            .finish()
    }
}

/// Result of one `fetch_chat_from_polling` HTTP call.
#[derive(Clone)]
pub struct PollBatchOutcome {
    pub payload: Map<String, Value>,
    pub next_state: PollState,
    pub more: bool,
}

impl fmt::Debug for PollBatchOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PollBatchOutcome")
            .field("payload_keys", &self.payload.len())
            .field("more", &self.more)
            .finish()
    }
}

/// Failure category of one `fetch_chat_from_polling` HTTP call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollBatchError {
    /// Auth error (code 600 or -102): expires the session.
    Auth,
    /// Transient network / server / parse error: ends this tick and retries on the next tick.
    Other,
}

/// Typed failure produced by QR login effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionFailure {
    Cancelled,
    QrTimeout,
    Failed(FailReason),
}

impl From<NetError> for SessionFailure {
    fn from(err: NetError) -> Self {
        match err {
            NetError::Cancelled => Self::Cancelled,
            NetError::QrTimeout => Self::QrTimeout,
            NetError::QrFailed(msg) => Self::Failed(FailReason::Text(msg)),
            NetError::InvalidUrl(raw) => {
                Self::Failed(FailReason::Text(format!("URL không hợp lệ: {raw}")))
            }
            NetError::Session(s) => Self::Failed(FailReason::Core(CoreFailKind::Session {
                code: s.code,
                message: s.message,
                url: s.url,
            })),
            NetError::Http { status, .. } => {
                Self::Failed(FailReason::Core(CoreFailKind::Http { status }))
            }
            NetError::InvalidJson => Self::Failed(FailReason::Core(CoreFailKind::InvalidJson)),
            NetError::NotAuthenticated => {
                Self::Failed(FailReason::Core(CoreFailKind::NotAuthenticated))
            }
            NetError::Network { kind, .. } => {
                Self::Failed(FailReason::Core(CoreFailKind::Network(kind)))
            }
            NetError::Crypto(c) => {
                Self::Failed(FailReason::Core(CoreFailKind::Crypto(c.to_string())))
            }
        }
    }
}

/// Every event entering `reduce(&mut CoreState, Input)`.
#[derive(Clone)]
pub enum Input {
    Command(Command),
    /// Request-reply wrapper for any U3 command whose caller awaits completion.
    OpRequest {
        op_id: u64,
        cmd: Command,
    },
    SavedSessionLoaded {
        boot_gen: u64,
        restored: bool,
        account: Option<LoginAccount>,
        ws_endpoints: Vec<String>,
    },
    LegacyCookieResult {
        boot_gen: u64,
        account: Option<LoginAccount>,
        ws_endpoints: Vec<String>,
        profile_synced: bool,
    },
    PrepareStoreDone {
        token: StoreToken,
        transport_state: PersistedTransportState,
        local_hydration: Option<Box<LocalAccountHydration>>,
    },
    SessionStatusResult {
        boot_gen: u64,
        status: SessionStatus,
        updated_from_login_info: bool,
        ws_endpoints: Vec<String>,
    },
    SyncProfileMeDone {
        boot_gen: u64,
        profile_synced: bool,
        account: Option<LoginAccount>,
        ws_endpoints: Vec<String>,
    },
    QrRequested {
        qr_gen: u64,
        result: Result<QrTicket, SessionFailure>,
    },
    QrRotated {
        qr_gen: u64,
        ticket: QrTicket,
    },
    QrScanned {
        qr_gen: u64,
        result: Result<QrScanResult, SessionFailure>,
    },
    QrConfirmed {
        qr_gen: u64,
        result: Result<(), SessionFailure>,
    },
    LoginCompleted {
        qr_gen: u64,
        result: Result<CompletedLogin, SessionFailure>,
    },
    ServerSettingsReceived {
        source: ServerSettingsSource,
        payload: Map<String, Value>,
    },

    // --- Transport domain (U2) ---
    WsEvent {
        ws_gen: u64,
        cmd: u16,
        payload: Map<String, Value>,
        now_unix_secs: i64,
    },
    WsTypedChat {
        ws_gen: u64,
        cmd: u16,
        envelope: TypedChatEnvelope,
    },
    WsAuthChanged {
        ws_gen: u64,
        authed: bool,
    },
    WsCursorsChanged {
        ws_gen: u64,
        cursors: CursorMap,
    },
    LpTick {
        lp_gen: u64,
    },
    DrainRequested {
        drain_id: u64,
        max_batches: u32,
        notify_incoming: bool,
    },
    PollBatchFetched {
        lp_gen: u64,
        drain_id: u64,
        result: Result<PollBatchOutcome, PollBatchError>,
        now_unix_secs: i64,
    },
    PollBatchApplied {
        lp_gen: u64,
        drain_id: u64,
        delta: BatchApplyDelta,
    },
    /// Completion of a WS `ApplyBatch` or `ApplyParsedEvents` host call carrying Swift-computed deltas.
    BatchDeltaApplied {
        delta: BatchApplyDelta,
    },

    // --- Conversations & conversation actions completions (U3) ---
    PinApiDone {
        id: String,
        pinned: bool,
        ok: bool,
        op_id: Option<u64>,
    },
    PinReplacingStepDone {
        op_id: Option<u64>,
        target_id: String,
        pinned: bool,
        unpin_remaining: Vec<String>,
        pin_id: String,
        ok: bool,
    },
    MoveApiDone {
        id: String,
        to_other: bool,
        ok: bool,
        op_id: Option<u64>,
    },
    DeleteApiDone {
        id: String,
        op_id: Option<u64>,
    },
    HiddenPinSyncDone {
        op_id: Option<u64>,
        kind: HiddenPinSyncKind,
        ok: bool,
        md5: Option<String>,
        sha256: String,
    },
    ResetHiddenPinApiDone {
        op_id: Option<u64>,
        ok: bool,
    },
    SyncHiddenFetched {
        op_id: Option<u64>,
        snapshot: Option<HiddenConversationsSnapshot>,
    },
    ResolveNamesChunkDone {
        op_id: Option<u64>,
        remaining_chunks: Vec<Vec<String>>,
        /// Raw `profilesMap` returned by `extract_profiles_map`.
        profiles_map: Map<String, Value>,
        profiles_cache_changed: bool,
    },
    MentionPreviewsLoaded {
        op_id: Option<u64>,
        messages: BTreeMap<String, MessagePreviewInput>,
    },
    SyncLabelsFetched {
        op_id: Option<u64>,
        payload: Option<Map<String, Value>>,
    },
    OpApiDone {
        op_id: u64,
        result: OpResult,
    },
    OpStoreFlushed {
        op_id: u64,
        result: OpResult,
    },

    // --- Launch bootstrap completions (U4-bootstrap) ---
    BootstrapAliasesDone {
        boot_gen: u64,
        result: Result<BTreeMap<String, String>, BootstrapAliasesError>,
    },
    BootstrapFreshnessLoaded {
        boot_gen: u64,
        last_refresh_pref: Option<String>,
    },
    BootstrapPamDone {
        boot_gen: u64,
        pinned_ids: Option<Vec<String>>,
        archived_ids: Option<Vec<String>>,
        mute_rows: Option<Vec<Map<String, Value>>>,
    },
    BootstrapLabelsDone {
        boot_gen: u64,
        payload: Option<Map<String, Value>>,
    },
    BootstrapHiddenDone {
        boot_gen: u64,
        snapshot: Option<HiddenConversationsSnapshot>,
    },
    BootstrapContactsDone {
        boot_gen: u64,
        friends_rows: Option<Vec<Map<String, Value>>>,
        groups_dict: Option<Map<String, Value>>,
        sent_rows: Option<Vec<Map<String, Value>>>,
        received_rows: Option<Vec<Map<String, Value>>>,
    },
    BootstrapPreloadDone {
        boot_gen: u64,
        is_overview: bool,
        payload: Option<Map<String, Value>>,
    },
    FreshnessProbed {
        boot_gen: Option<u64>,
        probes: Vec<(String, bool)>,
    },
    BootstrapSelfCloudDone {
        boot_gen: u64,
        conv_id: String,
        payload: Option<Map<String, Value>>,
    },
    BootstrapGroupWaveDone {
        boot_gen: u64,
        results: Vec<(String, Option<Map<String, Value>>)>,
    },
    BootstrapResolveNamesChunkDone {
        boot_gen: u64,
        remaining_chunks: Vec<Vec<String>>,
        profiles_map: Map<String, Value>,
        profiles_cache_changed: bool,
    },
    // --- Messages domain completions (U4) ---
    OpenLocalMessagesLoaded {
        open_seq: u64,
        conv_id: String,
        rows: Vec<StoredMessage>,
        op_id: Option<u64>,
    },
    OpenHistoryPageFetched {
        open_seq: u64,
        conv_id: String,
        page: Option<Map<String, Value>>,
        op_id: Option<u64>,
    },
    LoadOlderStoreRead {
        load_seq: u64,
        conv_id: String,
        rows: Vec<StoredMessage>,
        had_before_cursor: bool,
        op_id: Option<u64>,
    },
    LoadOlderPageFetched {
        load_seq: u64,
        conv_id: String,
        before_msg_id: Option<String>,
        page: Option<Map<String, Value>>,
        op_id: Option<u64>,
    },
    SenderProfilesChunkDone {
        resolve_id: u64,
        conv_id: String,
        remaining_chunks: Vec<Vec<String>>,
        profiles_map: Map<String, Value>,
        resolved_global_ids: BTreeMap<String, String>,
        cache_updated: bool,
    },
    TypedEnvelopeReady {
        cmd: u16,
        increment_unread: bool,
        notify_incoming: bool,
        envelope: TypedChatEnvelope,
    },
    DecryptedEnvelopeReady {
        payload: Map<String, Value>,
        default_cmd: u16,
        fallback_conv_id: Option<String>,
        is_group_hint: Option<bool>,
        increment_unread: bool,
        notify_incoming: bool,
        persist_conversations: bool,
        probe_freshness: bool,
        poll_batch_done: Option<(u64, u64)>,
        op_id: Option<u64>,
    },
    // U5
    TypingExpired {
        conv_id: String,
        expiry_gen: u64,
    },
    // U5-send
    SendTextDone {
        send_id: u64,
        result: Result<SendMessageResult, String>,
    },
    // U14
    SearchMessagesPageLoaded {
        op_id: u64,
        rows: Vec<StoredMessage>,
        page_limit: usize,
    },
    EnsureMessageWindowLoaded {
        op_id: u64,
        window: Option<MessagesAround>,
    },
    QuotedLookupDone {
        op_id: u64,
        row: Option<StoredMessage>,
    },
    LegacyQuotedLookupDone {
        op_id: u64,
        rows: Vec<StoredMessage>,
    },
    // U8
    ForwardClientIdAllocated {
        forward_id: u64,
        client_id: i64,
    },
    ForwardMediaResolved {
        forward_id: u64,
        resolution: MediaResolutionOutcome,
    },
    ForwardFileResolved {
        forward_id: u64,
        resolution: FileResolutionOutcome,
    },
    ForwardFetchMediaDone {
        forward_id: u64,
        temp_path: Option<String>,
    },
    ForwardSendMediaDone {
        forward_id: u64,
        outcome: ComposerSendOutcome,
    },
    ForwardSendFilesDone {
        forward_id: u64,
        outcome: ComposerSendOutcome,
    },
    // U12
    PollDetailFetched {
        op_id: Option<u64>,
        poll_id: String,
        purpose: crate::effect::PollDetailPurpose,
        payload: Option<Map<String, Value>>,
        is_authenticated: bool,
    },
    PollGroupDetailFetched {
        op_id: Option<u64>,
        poll_id: String,
        group_id: String,
        data_node: Map<String, Value>,
        group_info: Option<Map<String, Value>>,
        now_ms: i64,
    },
    PollBoardRefreshed {
        conv_id: String,
        continuation: crate::effect::PollBoardContinuation,
    },
    PollPinApiDone {
        op_id: Option<u64>,
        poll_id: String,
        conv_id: String,
        for_create: bool,
        step_result: Result<(), crate::polls::PollActionResult>,
    },
    PollUnpinApiDone {
        op_id: Option<u64>,
        poll_id: String,
        conv_id: String,
        ok: bool,
    },
    PollVoteApiDone {
        op_id: Option<u64>,
        poll_id: String,
        ok: bool,
        now_ms: i64,
    },
    PollLockApiDone {
        op_id: Option<u64>,
        poll_id: String,
        ok: bool,
        now_ms: i64,
    },
    PollShareApiDone {
        op_id: Option<u64>,
        ok: bool,
    },
    PollCreateApiDone {
        op_id: Option<u64>,
        conv_id: String,
        should_pin: bool,
        result: Result<String, crate::polls::PollActionResult>,
    },
    PollDebounceFired {
        poll_id: String,
        seq: u64,
        now_ms: i64,
    },

    // U6
    MessageIdsResolved {
        resolve_id: u64,
        effective_msg_id: String,
        resolved_cli_id: String,
        upgraded_from_history: bool,
    },
    ReactDone {
        react_id: u64,
        final_react_client_id: String,
        error: Option<ReactFailure>,
    },
    RecallDone {
        recall_id: u64,
        retried_alt: bool,
        error: Option<RecallFailure>,
    },
    RemoteReactionApproved {
        conv_id: String,
        msg_id: String,
        cli_msg_id: String,
        sender_id: String,
        r_type: String,
        r_icon: String,
        event_id: String,
        react_client_id: String,
        sender_name: String,
        now_ms: i64,
    },
    RemoteRecallApproved {
        conv_id: String,
        msg_id: String,
        cli_msg_id: String,
        update_conversation_preview: bool,
        persist_conversations: bool,
        op_id: Option<u64>,
        recall_many_id: Option<u64>,
    },
    RemoteRecallSkipped {
        op_id: Option<u64>,
        recall_many_id: Option<u64>,
    },
    RemoteRecallStoreDone {
        conv_id: String,
        recalled_last: Option<(i64, bool)>,
        update_conversation_preview: bool,
        persist_conversations: bool,
        op_id: Option<u64>,
        recall_many_id: Option<u64>,
    },
    RemoteDeleteApproved {
        conv_id: String,
        msg_id: String,
        cli_msg_id: String,
        update_conversation_preview: bool,
        persist_conversations: bool,
        cloud_delete_op_id: Option<u64>,
    },
    RemoteDeleteStoreDone {
        conv_id: String,
        deleted_ts_ms: Option<i64>,
        mem_latest: Option<ConversationPreview>,
        store_latest: Option<ConversationPreview>,
        update_conversation_preview: bool,
        persist_conversations: bool,
        cloud_delete_op_id: Option<u64>,
    },
    DeleteUndoExpired {
        undo_gen: u64,
    },
    AutoDeleteLoaded {
        outcome: Option<AutoDeleteFetchOutcome>,
        op_id: Option<u64>,
    },
    AutoDeleteUpdated {
        conv_id: String,
        ttl: i64,
        now_ms: i64,
        error_type: Option<String>,
        op_id: Option<u64>,
    },
    // U16
    NotificationPrefsLoaded {
        enabled: bool,
        sound: bool,
        mutes: Option<BTreeMap<String, MuteInfo>>,
        op_id: Option<u64>,
    },
    NotifAuthResolved {
        auth: NotifAuthorization,
        op_id: Option<u64>,
    },
    SetMuteApiDone {
        req_id: u64,
        ok: bool,
    },
    NotifyProfilesFetched {
        batch_id: u64,
        profiles: Map<String, Value>,
    },
    SuggestedStickersFetched {
        op_id: u64,
        rows: Option<Vec<Map<String, Value>>>,
    },
    ContactProfileFetched {
        op_id: u64,
        uid: String,
        row: Option<Map<String, Value>>,
    },
    SubmitFriendDone {
        op_id: u64,
        ok: bool,
    },
    GroupInvitePreviewDone {
        op_id: u64,
        url: String,
        result: Result<Map<String, Value>, olaz_api::ApiError>,
    },
    JoinGroupDone {
        op_id: u64,
        fallback_group_id: Option<String>,
        result: Result<Map<String, Value>, olaz_api::ApiError>,
    },
    ReminderWatchTimeout {
        waiter_id: u64,
    },
    ReminderDetailFetched {
        op_id: u64,
        conv_id: String,
        msg_id: String,
        event_id: String,
        resp: Option<Map<String, Value>>,
    },
    RespondReminderDone {
        op_id: u64,
        conv_id: String,
        msg_id: String,
        event_id: String,
        accept: bool,
        ok: bool,
        detail_resp: Option<Map<String, Value>>,
    },
    ReminderRespondersFetched {
        op_id: u64,
        resp: Option<Map<String, Value>>,
    },
    ReminderResponderProfilesFetched {
        op_id: u64,
        buckets: RawResponderBuckets,
        profiles: Map<String, Value>,
    },
    CategoryStickerSent {
        op_id: u64,
        outcome: CardActionOutcomeData,
    },

    // --- Contacts, friend requests, phone lookup, block, alias (U9) ---
    ContactsSyncDone {
        friends_rows: Option<Vec<Map<String, Value>>>,
        groups_dict: Option<Map<String, Value>>,
        sent_rows: Option<Vec<Map<String, Value>>>,
        received_rows: Option<Vec<Map<String, Value>>>,
        op_id: Option<u64>,
    },
    FriendRequestAccepted {
        uid: String,
        ok: bool,
        op_id: Option<u64>,
    },
    FriendRequestDeclined {
        uid: String,
        ok: bool,
        op_id: Option<u64>,
    },
    FriendRequestCancelled {
        uid: String,
        ok: bool,
        op_id: Option<u64>,
    },
    FriendRequestSent {
        uid: String,
        ok: bool,
        op_id: Option<u64>,
    },
    FriendFoundByPhone {
        search_gen: u64,
        result: Result<Map<String, Value>, SessionFailure>,
        op_id: Option<u64>,
    },
    FriendRemoved {
        uid: String,
        ok: bool,
        op_id: Option<u64>,
    },
    BlockedUsersLoaded {
        users: Option<Vec<BlockedUserEntry>>,
        op_id: Option<u64>,
    },
    BlockedUserUpdated {
        uid: String,
        blocked: bool,
        name: String,
        open_conv_id: Option<String>,
        ok: bool,
        op_id: Option<u64>,
    },
    AliasSaved {
        uid: String,
        trimmed_alias: String,
        ok: bool,
        op_id: Option<u64>,
    },
    // --- Board pins domain (U7) ---
    BoardPinsFetched {
        conv_id: String,
        req_gen: u64,
        result: Result<Map<String, Value>, String>,
        followup: RefreshBoardFollowup,
    },
    BoardPinsFetchSkipped {
        conv_id: String,
        req_gen: u64,
        followup: RefreshBoardFollowup,
    },
    UnpinBoardTopicDone {
        purpose: UnpinBoardPurpose,
        error: Option<String>,
    },
    PinBoardMessageDone {
        pin_op_id: u64,
        error: Option<String>,
    },
    PinTopicApproved {
        conv_id: String,
    },
    RefreshBoardPinsApproved {
        conv_id: String,
    },
    PinnedMessageLookupDone {
        conv_id: String,
        row: Option<olaz_store::StoredMessage>,
        op_id: Option<u64>,
    },
    PinnedEnsureMessageLoadedDone {
        msg_id: String,
        loaded: bool,
        op_id: Option<u64>,
    },
    // U11
    CloudRefreshLoaded {
        op_id: Option<u64>,
        server_snapshot: Option<CloudServerSnapshot>,
        sql_summaries: Vec<StoredCloudConversationSummary>,
        existing_ids_by_conv: BTreeMap<String, BTreeSet<String>>,
    },
    CloudListStoreDone {
        op_id: u64,
        store_present: bool,
        existing_ids_by_conv: BTreeMap<String, BTreeSet<String>>,
        sql_items: Vec<StoredCloudMediaItem>,
        sql_has_more: bool,
        sql_error: bool,
    },
    CloudLookupMessageDone {
        op_id: u64,
        message: Option<Box<ChatMessage>>,
    },
    /// The zCloud backfill progress preference (`None` when never saved).
    CloudBackfillProgressLoaded {
        run_gen: u64,
        value: Option<String>,
    },
    /// One page of the zCloud backfill walk (`None` on a network / server failure).
    CloudBackfillPageFetched {
        run_gen: u64,
        conv_id: String,
        page: Option<Map<String, Value>>,
    },
    CloudResolveMediaDone {
        op_id: u64,
        outcome: MediaResolutionOutcome,
        file_size: Option<i64>,
    },
    CloudResolveFileDone {
        op_id: u64,
        outcome: FileResolutionOutcome,
        file_size: Option<i64>,
    },
    CloudDeleteMessageApiDone {
        op_id: u64,
        error: Option<String>,
    },
    CloudRemoteDeleteDone {
        op_id: u64,
    },
    // U13
    StickerCategoriesFetched {
        op_id: Option<u64>,
        result: Result<(olaz_api::FetchedStickerCategories, usize), String>,
    },
    StickerTabsRecentsLoaded {
        op_id: Option<u64>,
        recent_count: usize,
    },
    RecentStickersLoaded {
        op_id: Option<u64>,
        rows: Vec<serde_json::Value>,
    },
    StickerCategoryDetailFetched {
        op_id: Option<u64>,
        cate_id: i64,
        result: Result<Vec<Map<String, Value>>, String>,
    },
    StickerSearchFetched {
        op_id: Option<u64>,
        result: Result<Vec<Map<String, Value>>, String>,
    },
    StickerSuggestFetched {
        op_id: Option<u64>,
        result: Result<Vec<Map<String, Value>>, String>,
    },
    StickerSuggestPrefLoaded {
        op_id: Option<u64>,
        enabled: bool,
    },
    SendStickerDone {
        send_id: u64,
        result: Result<olaz_api::SendMessageResult, StickerSendError>,
    },
    ContactCardSendDone {
        card_send_id: u64,
        result: Result<olaz_api::SendMessageResult, String>,
    },
    CreateReminderDone {
        op_id: Option<u64>,
        conv_id: String,
        pin: bool,
        /// Why it failed, for the user; `None` when it was created.
        failure: Option<String>,
        topic_id: Option<String>,
        create_keys: Vec<String>,
    },
    ReminderPinDone {
        op_id: Option<u64>,
        conv_id: String,
        ok: bool,
        status: String,
    },
    ConfirmPromoteExpired {
        confirm_gen: u64,
    },
    // U15
    MediaE2eeThreadsLoaded {
        op_id: u64,
        /// `None`: nothing could be read, so the send fails closed.
        threads: Option<BTreeSet<String>>,
    },
    /// `now_ms` (here and on the upload-done inputs) is the host clock when the step finished:
    /// the optimistic row and the sent row are stamped per file, as Swift's `nowMs()` did.
    MediaOutgoingFileRead {
        op_id: u64,
        probe: OutgoingFileProbe,
        now_ms: i64,
    },
    MediaImageDimensionsDone {
        op_id: u64,
        width: i64,
        height: i64,
    },
    MediaVideoMetadataDone {
        op_id: u64,
        meta: VideoMetadata,
    },
    MediaUploadPhotoDone {
        op_id: u64,
        result: Result<UploadedPhotoResult, UploadFileError>,
        now_ms: i64,
    },
    MediaUploadVideoDone {
        op_id: u64,
        result: Result<UploadedVideoResult, UploadFileError>,
        now_ms: i64,
    },
    MediaClientIdAllocated {
        op_id: u64,
        client_id: i64,
    },
    MediaUploadFileDone {
        op_id: u64,
        result: Result<UploadedFileResult, UploadFileError>,
        now_ms: i64,
    },
    MediaFileExistsChecked {
        purpose: FileExistsPurpose,
        exists: bool,
    },
    MediaStoreMessageLoaded {
        flight_id: u64,
        message: Option<ChatMessage>,
    },
    MediaCacheLookupDone {
        flight_id: u64,
        hit: Option<MediaCacheHit>,
    },
    MediaLocalFileChecked {
        flight_id: u64,
        allowed: bool,
        path: String,
        is_video: bool,
    },
    MediaLoaderFetchMediaDone {
        flight_id: u64,
        outcome: MediaFetchOutcome,
    },
    MediaVideoPosterDone {
        flight_id: u64,
        poster_path: Option<String>,
        from_cache: bool,
    },
    MediaFileMessageLoaded {
        op_id: u64,
        message: Option<ChatMessage>,
    },
    MediaLoaderFetchFileDone {
        op_id: u64,
        outcome: FileFetchOutcome,
    },
    MediaFileStaged {
        op_id: u64,
        staged_path: Option<String>,
    },
    MediaSharedMediaLoaded {
        op_id: u64,
        conv_id: String,
        kind: SharedMediaKind,
        limit: usize,
        outcome: SharedMediaLoadOutcome,
    },

    // U10 groups
    GroupCreatedApi {
        op_id: Option<u64>,
        name: String,
        members: Vec<String>,
        avatar: Option<GroupAvatarUpload>,
        community: bool,
        now_ms: i64,
        result: Result<Map<String, Value>, SessionFailure>,
    },
    GroupAvatarUploadedApi {
        op_id: Option<u64>,
        gid: String,
        failed: Vec<String>,
        now_ms: i64,
        result: Result<Map<String, Value>, SessionFailure>,
    },
    GroupRenamedApi {
        op_id: Option<u64>,
        gid: String,
        name: String,
        now_ms: i64,
        result: Result<(), SessionFailure>,
    },
    GroupMembersInvitedApi {
        op_id: Option<u64>,
        gid: String,
        clean_ids: Vec<String>,
        now_ms: i64,
        result: Result<Map<String, Value>, SessionFailure>,
    },
    GroupMemberKickedApi {
        op_id: Option<u64>,
        gid: String,
        member_id: String,
        now_ms: i64,
        result: Result<(), SessionFailure>,
    },
    GroupLeftApi {
        op_id: Option<u64>,
        gid: String,
        disperse: bool,
        result: Result<(), SessionFailure>,
    },
    GroupDetailFetched {
        gid: String,
        purpose: GroupDetailPurpose,
        group_info: Option<Map<String, Value>>,
    },
    GroupMemberProfilesFetched {
        op_id: Option<u64>,
        gid: String,
        uids: Vec<String>,
        purpose: MemberProfilesPurpose,
        profiles_map: Option<Map<String, Value>>,
    },
    GroupAdminApiDone {
        op_id: Option<u64>,
        gid: String,
        action: GroupAdminAction,
        now_ms: i64,
        result: Result<(), Option<i64>>,
    },
    GroupPendingFetched {
        op_id: Option<u64>,
        members: Option<Vec<GroupPendingMember>>,
    },
    GroupLinkFetched {
        op_id: Option<u64>,
        gid: String,
        is_mutation: bool,
        link: Option<GroupLink>,
    },
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(c) => f.debug_tuple("Command").field(c).finish(),
            Self::OpRequest { op_id, cmd } => f
                .debug_struct("OpRequest")
                .field("op_id", op_id)
                .field("cmd", cmd)
                .finish(),
            Self::SavedSessionLoaded {
                boot_gen,
                restored,
                account,
                ws_endpoints,
            } => f
                .debug_struct("SavedSessionLoaded")
                .field("boot_gen", boot_gen)
                .field("restored", restored)
                .field("has_account", &account.is_some())
                .field("ws_count", &ws_endpoints.len())
                .finish(),
            Self::LegacyCookieResult {
                boot_gen,
                account,
                ws_endpoints,
                profile_synced,
            } => f
                .debug_struct("LegacyCookieResult")
                .field("boot_gen", boot_gen)
                .field("has_account", &account.is_some())
                .field("ws_count", &ws_endpoints.len())
                .field("profile_synced", profile_synced)
                .finish(),
            Self::PrepareStoreDone {
                token,
                transport_state,
                local_hydration,
            } => f
                .debug_struct("PrepareStoreDone")
                .field("token", token)
                .field("transport_state", transport_state)
                .field("has_hydration", &local_hydration.is_some())
                .finish(),
            Self::SessionStatusResult {
                boot_gen,
                status,
                updated_from_login_info,
                ws_endpoints,
            } => f
                .debug_struct("SessionStatusResult")
                .field("boot_gen", boot_gen)
                .field("status", status)
                .field("updated_from_login_info", updated_from_login_info)
                .field("ws_count", &ws_endpoints.len())
                .finish(),
            Self::SyncProfileMeDone {
                boot_gen,
                profile_synced,
                account,
                ws_endpoints,
            } => f
                .debug_struct("SyncProfileMeDone")
                .field("boot_gen", boot_gen)
                .field("profile_synced", profile_synced)
                .field("has_account", &account.is_some())
                .field("ws_count", &ws_endpoints.len())
                .finish(),
            Self::QrRequested { qr_gen, result } => f
                .debug_struct("QrRequested")
                .field("qr_gen", qr_gen)
                .field("ok", &result.is_ok())
                .finish(),
            Self::QrRotated { qr_gen, .. } => {
                f.debug_struct("QrRotated").field("qr_gen", qr_gen).finish()
            }
            Self::QrScanned { qr_gen, result } => f
                .debug_struct("QrScanned")
                .field("qr_gen", qr_gen)
                .field("ok", &result.is_ok())
                .finish(),
            Self::QrConfirmed { qr_gen, result } => f
                .debug_struct("QrConfirmed")
                .field("qr_gen", qr_gen)
                .field("ok", &result.is_ok())
                .finish(),
            Self::LoginCompleted { qr_gen, result } => f
                .debug_struct("LoginCompleted")
                .field("qr_gen", qr_gen)
                .field("ok", &result.is_ok())
                .finish(),
            Self::ServerSettingsReceived { source, payload } => f
                .debug_struct("ServerSettingsReceived")
                .field("source", source)
                .field("payload_keys", &payload.len())
                .finish(),
            Self::WsEvent {
                ws_gen,
                cmd,
                payload,
                ..
            } => f
                .debug_struct("WsEvent")
                .field("ws_gen", ws_gen)
                .field("cmd", cmd)
                .field("payload_keys", &payload.len())
                .finish(),
            Self::WsTypedChat {
                ws_gen,
                cmd,
                envelope,
            } => f
                .debug_struct("WsTypedChat")
                .field("ws_gen", ws_gen)
                .field("cmd", cmd)
                .field("envelope", envelope)
                .finish(),
            Self::WsAuthChanged { ws_gen, authed } => f
                .debug_struct("WsAuthChanged")
                .field("ws_gen", ws_gen)
                .field("authed", authed)
                .finish(),
            Self::WsCursorsChanged { ws_gen, cursors } => f
                .debug_struct("WsCursorsChanged")
                .field("ws_gen", ws_gen)
                .field("cursors_count", &cursors.len())
                .finish(),
            Self::LpTick { lp_gen } => f.debug_struct("LpTick").field("lp_gen", lp_gen).finish(),
            Self::DrainRequested {
                drain_id,
                max_batches,
                notify_incoming,
            } => f
                .debug_struct("DrainRequested")
                .field("drain_id", drain_id)
                .field("max_batches", max_batches)
                .field("notify_incoming", notify_incoming)
                .finish(),
            Self::PollBatchFetched {
                lp_gen,
                drain_id,
                result,
                ..
            } => f
                .debug_struct("PollBatchFetched")
                .field("lp_gen", lp_gen)
                .field("drain_id", drain_id)
                .field("result", result)
                .finish(),
            Self::PollBatchApplied {
                lp_gen,
                drain_id,
                delta,
            } => f
                .debug_struct("PollBatchApplied")
                .field("lp_gen", lp_gen)
                .field("drain_id", drain_id)
                .field("delta", delta)
                .finish(),
            Self::BatchDeltaApplied { delta } => f
                .debug_struct("BatchDeltaApplied")
                .field("delta", delta)
                .finish(),
            Self::PinApiDone { pinned, ok, .. } => f
                .debug_struct("PinApiDone")
                .field("pinned", pinned)
                .field("ok", ok)
                .finish(),
            Self::PinReplacingStepDone {
                pinned,
                unpin_remaining,
                ok,
                ..
            } => f
                .debug_struct("PinReplacingStepDone")
                .field("pinned", pinned)
                .field("remaining", &unpin_remaining.len())
                .field("ok", ok)
                .finish(),
            Self::MoveApiDone { to_other, ok, .. } => f
                .debug_struct("MoveApiDone")
                .field("to_other", to_other)
                .field("ok", ok)
                .finish(),
            Self::DeleteApiDone { .. } => f.write_str("DeleteApiDone"),
            Self::HiddenPinSyncDone { kind, ok, md5, .. } => f
                .debug_struct("HiddenPinSyncDone")
                .field("kind", kind)
                .field("ok", ok)
                .field("has_md5", &md5.is_some())
                .finish(),
            Self::ResetHiddenPinApiDone { ok, .. } => f
                .debug_struct("ResetHiddenPinApiDone")
                .field("ok", ok)
                .finish(),
            Self::SyncHiddenFetched { snapshot, .. } => f
                .debug_struct("SyncHiddenFetched")
                .field("has_snapshot", &snapshot.is_some())
                .finish(),
            Self::ResolveNamesChunkDone {
                remaining_chunks,
                profiles_map,
                profiles_cache_changed,
                ..
            } => f
                .debug_struct("ResolveNamesChunkDone")
                .field("remaining_chunks", &remaining_chunks.len())
                .field("profiles_count", &profiles_map.len())
                .field("cache_changed", profiles_cache_changed)
                .finish(),
            Self::MentionPreviewsLoaded { messages, .. } => f
                .debug_struct("MentionPreviewsLoaded")
                .field("messages_count", &messages.len())
                .finish(),
            Self::SyncLabelsFetched { payload, .. } => f
                .debug_struct("SyncLabelsFetched")
                .field("has_payload", &payload.is_some())
                .finish(),
            Self::OpApiDone { op_id, result } => f
                .debug_struct("OpApiDone")
                .field("op_id", op_id)
                .field("result", result)
                .finish(),
            Self::OpStoreFlushed { op_id, result } => f
                .debug_struct("OpStoreFlushed")
                .field("op_id", op_id)
                .field("result", result)
                .finish(),
            // U4-bootstrap
            Self::BootstrapAliasesDone { boot_gen, result } => f
                .debug_struct("BootstrapAliasesDone")
                .field("boot_gen", boot_gen)
                .field("ok", &result.is_ok())
                .field("count", &result.as_ref().map(BTreeMap::len))
                .finish(),
            Self::BootstrapFreshnessLoaded {
                boot_gen,
                last_refresh_pref,
            } => f
                .debug_struct("BootstrapFreshnessLoaded")
                .field("boot_gen", boot_gen)
                .field("has_pref", &last_refresh_pref.is_some())
                .finish(),
            Self::BootstrapPamDone {
                boot_gen,
                pinned_ids,
                archived_ids,
                mute_rows,
            } => f
                .debug_struct("BootstrapPamDone")
                .field("boot_gen", boot_gen)
                .field("pinned_count", &pinned_ids.as_ref().map(Vec::len))
                .field("archived_count", &archived_ids.as_ref().map(Vec::len))
                .field("mute_count", &mute_rows.as_ref().map(Vec::len))
                .finish(),
            Self::BootstrapLabelsDone { boot_gen, payload } => f
                .debug_struct("BootstrapLabelsDone")
                .field("boot_gen", boot_gen)
                .field("has_payload", &payload.is_some())
                .finish(),
            Self::BootstrapHiddenDone { boot_gen, snapshot } => f
                .debug_struct("BootstrapHiddenDone")
                .field("boot_gen", boot_gen)
                .field("has_snapshot", &snapshot.is_some())
                .finish(),
            Self::BootstrapContactsDone {
                boot_gen,
                friends_rows,
                groups_dict,
                sent_rows,
                received_rows,
            } => f
                .debug_struct("BootstrapContactsDone")
                .field("boot_gen", boot_gen)
                .field("friends_count", &friends_rows.as_ref().map(Vec::len))
                .field("has_groups", &groups_dict.is_some())
                .field("sent_count", &sent_rows.as_ref().map(Vec::len))
                .field("received_count", &received_rows.as_ref().map(Vec::len))
                .finish(),
            Self::BootstrapPreloadDone {
                boot_gen,
                is_overview,
                payload,
            } => f
                .debug_struct("BootstrapPreloadDone")
                .field("boot_gen", boot_gen)
                .field("is_overview", is_overview)
                .field("has_payload", &payload.is_some())
                .finish(),
            Self::FreshnessProbed { boot_gen, probes } => f
                .debug_struct("FreshnessProbed")
                .field("boot_gen", boot_gen)
                .field("probes_count", &probes.len())
                .finish(),
            Self::BootstrapSelfCloudDone {
                boot_gen, payload, ..
            } => f
                .debug_struct("BootstrapSelfCloudDone")
                .field("boot_gen", boot_gen)
                .field("has_payload", &payload.is_some())
                .finish(),
            Self::BootstrapGroupWaveDone { boot_gen, results } => f
                .debug_struct("BootstrapGroupWaveDone")
                .field("boot_gen", boot_gen)
                .field("count", &results.len())
                .finish(),
            Self::BootstrapResolveNamesChunkDone {
                boot_gen,
                remaining_chunks,
                profiles_map,
                profiles_cache_changed,
            } => f
                .debug_struct("BootstrapResolveNamesChunkDone")
                .field("boot_gen", boot_gen)
                .field("remaining_chunks", &remaining_chunks.len())
                .field("profiles_count", &profiles_map.len())
                .field("cache_changed", profiles_cache_changed)
                .finish(),
            Self::OpenLocalMessagesLoaded { open_seq, rows, .. } => f
                .debug_struct("OpenLocalMessagesLoaded")
                .field("open_seq", open_seq)
                .field("rows", &rows.len())
                .finish(),
            Self::OpenHistoryPageFetched { open_seq, page, .. } => f
                .debug_struct("OpenHistoryPageFetched")
                .field("open_seq", open_seq)
                .field("has_page", &page.is_some())
                .finish(),
            Self::LoadOlderStoreRead { load_seq, rows, .. } => f
                .debug_struct("LoadOlderStoreRead")
                .field("load_seq", load_seq)
                .field("rows", &rows.len())
                .finish(),
            Self::CloudBackfillProgressLoaded { run_gen, value } => f
                .debug_struct("CloudBackfillProgressLoaded")
                .field("run_gen", run_gen)
                .field("has_value", &value.is_some())
                .finish(),
            Self::CloudBackfillPageFetched { run_gen, page, .. } => f
                .debug_struct("CloudBackfillPageFetched")
                .field("run_gen", run_gen)
                .field("has_page", &page.is_some())
                .finish(),
            Self::LoadOlderPageFetched { load_seq, page, .. } => f
                .debug_struct("LoadOlderPageFetched")
                .field("load_seq", load_seq)
                .field("has_page", &page.is_some())
                .finish(),
            Self::SenderProfilesChunkDone {
                resolve_id,
                remaining_chunks,
                profiles_map,
                cache_updated,
                ..
            } => f
                .debug_struct("SenderProfilesChunkDone")
                .field("resolve_id", resolve_id)
                .field("remaining", &remaining_chunks.len())
                .field("profiles", &profiles_map.len())
                .field("cache_updated", cache_updated)
                .finish(),
            Self::TypedEnvelopeReady { cmd, envelope, .. } => f
                .debug_struct("TypedEnvelopeReady")
                .field("cmd", cmd)
                .field("envelope", envelope)
                .finish(),
            Self::DecryptedEnvelopeReady { default_cmd, .. } => f
                .debug_struct("DecryptedEnvelopeReady")
                .field("default_cmd", default_cmd)
                .finish(),
            // U5
            Self::TypingExpired { expiry_gen, .. } => f
                .debug_struct("TypingExpired")
                .field("expiry_gen", expiry_gen)
                .finish(),
            // U5-send
            Self::SendTextDone { send_id, result } => f
                .debug_struct("SendTextDone")
                .field("send_id", send_id)
                .field("ok", &result.is_ok())
                .finish(),
            // U14
            Self::SearchMessagesPageLoaded {
                op_id,
                rows,
                page_limit,
            } => f
                .debug_struct("SearchMessagesPageLoaded")
                .field("op_id", op_id)
                .field("rows", &rows.len())
                .field("page_limit", page_limit)
                .finish(),
            Self::EnsureMessageWindowLoaded { op_id, window } => f
                .debug_struct("EnsureMessageWindowLoaded")
                .field("op_id", op_id)
                .field("rows", &window.as_ref().map(|w| w.messages.len()))
                .field("has_more_older", &window.as_ref().map(|w| w.has_more_older))
                .finish(),
            Self::QuotedLookupDone { op_id, row } => f
                .debug_struct("QuotedLookupDone")
                .field("op_id", op_id)
                .field("found", &row.is_some())
                .finish(),
            Self::LegacyQuotedLookupDone { op_id, rows } => f
                .debug_struct("LegacyQuotedLookupDone")
                .field("op_id", op_id)
                .field("rows", &rows.len())
                .finish(),
            // U8
            Self::ForwardClientIdAllocated { forward_id, .. } => f
                .debug_struct("ForwardClientIdAllocated")
                .field("forward_id", forward_id)
                .finish(),
            Self::ForwardMediaResolved {
                forward_id,
                resolution,
            } => f
                .debug_struct("ForwardMediaResolved")
                .field("forward_id", forward_id)
                .field("resolution", resolution)
                .finish(),
            Self::ForwardFileResolved {
                forward_id,
                resolution,
            } => f
                .debug_struct("ForwardFileResolved")
                .field("forward_id", forward_id)
                .field("resolution", resolution)
                .finish(),
            Self::ForwardFetchMediaDone {
                forward_id,
                temp_path,
            } => f
                .debug_struct("ForwardFetchMediaDone")
                .field("forward_id", forward_id)
                .field("has_path", &temp_path.is_some())
                .finish(),
            Self::ForwardSendMediaDone {
                forward_id,
                outcome,
            } => f
                .debug_struct("ForwardSendMediaDone")
                .field("forward_id", forward_id)
                .field("outcome", outcome)
                .finish(),
            Self::ForwardSendFilesDone {
                forward_id,
                outcome,
            } => f
                .debug_struct("ForwardSendFilesDone")
                .field("forward_id", forward_id)
                .field("outcome", outcome)
                .finish(),
            // U12
            Self::PollDetailFetched {
                op_id,
                purpose,
                payload,
                is_authenticated,
                ..
            } => f
                .debug_struct("PollDetailFetched")
                .field("op_id", op_id)
                .field("purpose", purpose)
                .field("has_payload", &payload.is_some())
                .field("is_authenticated", is_authenticated)
                .finish(),
            Self::PollGroupDetailFetched {
                op_id,
                group_info,
                now_ms,
                ..
            } => f
                .debug_struct("PollGroupDetailFetched")
                .field("op_id", op_id)
                .field("has_group_info", &group_info.is_some())
                .field("now_ms", now_ms)
                .finish(),
            Self::PollBoardRefreshed { continuation, .. } => f
                .debug_struct("PollBoardRefreshed")
                .field("continuation", continuation)
                .finish(),
            Self::PollPinApiDone {
                op_id,
                for_create,
                step_result,
                ..
            } => f
                .debug_struct("PollPinApiDone")
                .field("op_id", op_id)
                .field("for_create", for_create)
                .field("ok", &step_result.is_ok())
                .finish(),
            Self::PollUnpinApiDone { op_id, ok, .. } => f
                .debug_struct("PollUnpinApiDone")
                .field("op_id", op_id)
                .field("ok", ok)
                .finish(),
            Self::PollVoteApiDone {
                op_id, ok, now_ms, ..
            } => f
                .debug_struct("PollVoteApiDone")
                .field("op_id", op_id)
                .field("ok", ok)
                .field("now_ms", now_ms)
                .finish(),
            Self::PollLockApiDone {
                op_id, ok, now_ms, ..
            } => f
                .debug_struct("PollLockApiDone")
                .field("op_id", op_id)
                .field("ok", ok)
                .field("now_ms", now_ms)
                .finish(),
            Self::PollShareApiDone { op_id, ok } => f
                .debug_struct("PollShareApiDone")
                .field("op_id", op_id)
                .field("ok", ok)
                .finish(),
            Self::PollCreateApiDone {
                op_id,
                should_pin,
                result,
                ..
            } => f
                .debug_struct("PollCreateApiDone")
                .field("op_id", op_id)
                .field("should_pin", should_pin)
                .field("ok", &result.is_ok())
                .finish(),
            Self::PollDebounceFired { seq, now_ms, .. } => f
                .debug_struct("PollDebounceFired")
                .field("seq", seq)
                .field("now_ms", now_ms)
                .finish(),
            // U6
            Self::MessageIdsResolved {
                resolve_id,
                upgraded_from_history,
                ..
            } => f
                .debug_struct("MessageIdsResolved")
                .field("resolve_id", resolve_id)
                .field("upgraded_from_history", upgraded_from_history)
                .finish(),
            Self::ReactDone {
                react_id, error, ..
            } => f
                .debug_struct("ReactDone")
                .field("react_id", react_id)
                .field("ok", &error.is_none())
                .finish(),
            Self::RecallDone {
                recall_id,
                retried_alt,
                error,
            } => f
                .debug_struct("RecallDone")
                .field("recall_id", recall_id)
                .field("retried_alt", retried_alt)
                .field("ok", &error.is_none())
                .finish(),
            Self::RemoteReactionApproved { r_type, now_ms, .. } => f
                .debug_struct("RemoteReactionApproved")
                .field("r_type", r_type)
                .field("now_ms", now_ms)
                .finish(),
            Self::RemoteRecallApproved {
                update_conversation_preview,
                persist_conversations,
                op_id,
                recall_many_id,
                ..
            } => f
                .debug_struct("RemoteRecallApproved")
                .field("update_conversation_preview", update_conversation_preview)
                .field("persist_conversations", persist_conversations)
                .field("op_id", op_id)
                .field("recall_many_id", recall_many_id)
                .finish(),
            Self::RemoteRecallSkipped {
                op_id,
                recall_many_id,
            } => f
                .debug_struct("RemoteRecallSkipped")
                .field("op_id", op_id)
                .field("recall_many_id", recall_many_id)
                .finish(),
            Self::RemoteRecallStoreDone {
                recalled_last,
                update_conversation_preview,
                persist_conversations,
                op_id,
                recall_many_id,
                ..
            } => f
                .debug_struct("RemoteRecallStoreDone")
                .field("has_recalled_last", &recalled_last.is_some())
                .field("update_conversation_preview", update_conversation_preview)
                .field("persist_conversations", persist_conversations)
                .field("op_id", op_id)
                .field("recall_many_id", recall_many_id)
                .finish(),
            Self::RemoteDeleteApproved {
                update_conversation_preview,
                persist_conversations,
                ..
            } => f
                .debug_struct("RemoteDeleteApproved")
                .field("update_conversation_preview", update_conversation_preview)
                .field("persist_conversations", persist_conversations)
                .finish(),
            Self::RemoteDeleteStoreDone {
                deleted_ts_ms,
                update_conversation_preview,
                persist_conversations,
                ..
            } => f
                .debug_struct("RemoteDeleteStoreDone")
                .field("has_deleted_ts", &deleted_ts_ms.is_some())
                .field("update_conversation_preview", update_conversation_preview)
                .field("persist_conversations", persist_conversations)
                .finish(),
            Self::DeleteUndoExpired { undo_gen } => f
                .debug_struct("DeleteUndoExpired")
                .field("undo_gen", undo_gen)
                .finish(),
            Self::AutoDeleteLoaded { outcome, op_id } => f
                .debug_struct("AutoDeleteLoaded")
                .field("outcome", outcome)
                .field("op_id", op_id)
                .finish(),
            Self::AutoDeleteUpdated {
                ttl,
                now_ms,
                error_type,
                op_id,
                ..
            } => f
                .debug_struct("AutoDeleteUpdated")
                .field("ttl", ttl)
                .field("now_ms", now_ms)
                .field("error_type", error_type)
                .field("op_id", op_id)
                .finish(),
            // U9
            Self::ContactsSyncDone {
                friends_rows,
                groups_dict,
                sent_rows,
                received_rows,
                op_id,
            } => f
                .debug_struct("ContactsSyncDone")
                .field("friends", &friends_rows.as_ref().map(Vec::len))
                .field("groups_ok", &groups_dict.is_some())
                .field("sent", &sent_rows.as_ref().map(Vec::len))
                .field("received", &received_rows.as_ref().map(Vec::len))
                .field("op_id", op_id)
                .finish(),
            Self::FriendRequestAccepted { ok, op_id, .. } => f
                .debug_struct("FriendRequestAccepted")
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            Self::FriendRequestDeclined { ok, op_id, .. } => f
                .debug_struct("FriendRequestDeclined")
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            Self::FriendRequestCancelled { ok, op_id, .. } => f
                .debug_struct("FriendRequestCancelled")
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            Self::FriendRequestSent { ok, op_id, .. } => f
                .debug_struct("FriendRequestSent")
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            Self::FriendFoundByPhone {
                search_gen,
                result,
                op_id,
            } => f
                .debug_struct("FriendFoundByPhone")
                .field("search_gen", search_gen)
                .field("ok", &result.is_ok())
                .field("op_id", op_id)
                .finish(),
            Self::FriendRemoved { ok, op_id, .. } => f
                .debug_struct("FriendRemoved")
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            Self::BlockedUsersLoaded { users, op_id } => f
                .debug_struct("BlockedUsersLoaded")
                .field("count", &users.as_ref().map(Vec::len))
                .field("op_id", op_id)
                .finish(),
            Self::BlockedUserUpdated {
                blocked, ok, op_id, ..
            } => f
                .debug_struct("BlockedUserUpdated")
                .field("blocked", blocked)
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            Self::AliasSaved {
                trimmed_alias,
                ok,
                op_id,
                ..
            } => f
                .debug_struct("AliasSaved")
                .field("has_alias", &!trimmed_alias.is_empty())
                .field("ok", ok)
                .field("op_id", op_id)
                .finish(),
            // U16
            Self::NotificationPrefsLoaded {
                enabled,
                sound,
                mutes,
                op_id,
            } => f
                .debug_struct("NotificationPrefsLoaded")
                .field("enabled", enabled)
                .field("sound", sound)
                .field("mutes_count", &mutes.as_ref().map(BTreeMap::len))
                .field("op_id", op_id)
                .finish(),
            Self::NotifAuthResolved { auth, op_id } => f
                .debug_struct("NotifAuthResolved")
                .field("auth", auth)
                .field("op_id", op_id)
                .finish(),
            Self::SetMuteApiDone { req_id, ok } => f
                .debug_struct("SetMuteApiDone")
                .field("req_id", req_id)
                .field("ok", ok)
                .finish(),
            Self::NotifyProfilesFetched { batch_id, profiles } => f
                .debug_struct("NotifyProfilesFetched")
                .field("batch_id", batch_id)
                .field("profiles", &profiles.len())
                .finish(),
            Self::SuggestedStickersFetched { op_id, rows } => f
                .debug_struct("SuggestedStickersFetched")
                .field("op_id", op_id)
                .field("rows", &rows.as_ref().map(Vec::len))
                .finish(),
            Self::ContactProfileFetched { op_id, row, .. } => f
                .debug_struct("ContactProfileFetched")
                .field("op_id", op_id)
                .field("has_row", &row.is_some())
                .finish(),
            Self::SubmitFriendDone { op_id, ok } => f
                .debug_struct("SubmitFriendDone")
                .field("op_id", op_id)
                .field("ok", ok)
                .finish(),
            Self::GroupInvitePreviewDone { op_id, result, .. } => f
                .debug_struct("GroupInvitePreviewDone")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::JoinGroupDone { op_id, result, .. } => f
                .debug_struct("JoinGroupDone")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::ReminderWatchTimeout { waiter_id } => f
                .debug_struct("ReminderWatchTimeout")
                .field("waiter_id", waiter_id)
                .finish(),
            Self::ReminderDetailFetched { op_id, resp, .. } => f
                .debug_struct("ReminderDetailFetched")
                .field("op_id", op_id)
                .field("has_resp", &resp.is_some())
                .finish(),
            Self::RespondReminderDone {
                op_id, accept, ok, ..
            } => f
                .debug_struct("RespondReminderDone")
                .field("op_id", op_id)
                .field("accept", accept)
                .field("ok", ok)
                .finish(),
            Self::ReminderRespondersFetched { op_id, resp } => f
                .debug_struct("ReminderRespondersFetched")
                .field("op_id", op_id)
                .field("has_resp", &resp.is_some())
                .finish(),
            Self::ReminderResponderProfilesFetched {
                op_id, profiles, ..
            } => f
                .debug_struct("ReminderResponderProfilesFetched")
                .field("op_id", op_id)
                .field("profiles", &profiles.len())
                .finish(),
            Self::CategoryStickerSent { op_id, outcome } => f
                .debug_struct("CategoryStickerSent")
                .field("op_id", op_id)
                .field("outcome", outcome)
                .finish(),
            // U7
            Self::BoardPinsFetched {
                req_gen,
                result,
                followup,
                ..
            } => f
                .debug_struct("BoardPinsFetched")
                .field("req_gen", req_gen)
                .field("ok", &result.is_ok())
                .field("followup", followup)
                .finish(),
            Self::BoardPinsFetchSkipped {
                req_gen, followup, ..
            } => f
                .debug_struct("BoardPinsFetchSkipped")
                .field("req_gen", req_gen)
                .field("followup", followup)
                .finish(),
            Self::UnpinBoardTopicDone { purpose, error } => f
                .debug_struct("UnpinBoardTopicDone")
                .field("purpose", purpose)
                .field("ok", &error.is_none())
                .finish(),
            Self::PinBoardMessageDone { pin_op_id, error } => f
                .debug_struct("PinBoardMessageDone")
                .field("pin_op_id", pin_op_id)
                .field("ok", &error.is_none())
                .finish(),
            Self::PinTopicApproved { .. } => f.write_str("PinTopicApproved"),
            Self::RefreshBoardPinsApproved { .. } => f.write_str("RefreshBoardPinsApproved"),
            Self::PinnedMessageLookupDone { row, op_id, .. } => f
                .debug_struct("PinnedMessageLookupDone")
                .field("found", &row.is_some())
                .field("op_id", op_id)
                .finish(),
            Self::PinnedEnsureMessageLoadedDone { loaded, op_id, .. } => f
                .debug_struct("PinnedEnsureMessageLoadedDone")
                .field("loaded", loaded)
                .field("op_id", op_id)
                .finish(),
            // U11
            Self::CloudRefreshLoaded {
                op_id,
                server_snapshot,
                sql_summaries,
                ..
            } => f
                .debug_struct("CloudRefreshLoaded")
                .field("op_id", op_id)
                .field("has_server_snapshot", &server_snapshot.is_some())
                .field("sql_summaries", &sql_summaries.len())
                .finish(),
            Self::CloudListStoreDone {
                op_id,
                store_present,
                sql_items,
                sql_has_more,
                sql_error,
                ..
            } => f
                .debug_struct("CloudListStoreDone")
                .field("op_id", op_id)
                .field("store_present", store_present)
                .field("sql_items", &sql_items.len())
                .field("sql_has_more", sql_has_more)
                .field("sql_error", sql_error)
                .finish(),
            Self::CloudLookupMessageDone { op_id, message } => f
                .debug_struct("CloudLookupMessageDone")
                .field("op_id", op_id)
                .field("found", &message.is_some())
                .finish(),
            Self::CloudResolveMediaDone {
                op_id,
                outcome,
                file_size,
            } => f
                .debug_struct("CloudResolveMediaDone")
                .field("op_id", op_id)
                .field("outcome", outcome)
                .field("file_size", file_size)
                .finish(),
            Self::CloudResolveFileDone {
                op_id,
                outcome,
                file_size,
            } => f
                .debug_struct("CloudResolveFileDone")
                .field("op_id", op_id)
                .field("outcome", outcome)
                .field("file_size", file_size)
                .finish(),
            Self::CloudDeleteMessageApiDone { op_id, error } => f
                .debug_struct("CloudDeleteMessageApiDone")
                .field("op_id", op_id)
                .field("ok", &error.is_none())
                .finish(),
            Self::CloudRemoteDeleteDone { op_id } => f
                .debug_struct("CloudRemoteDeleteDone")
                .field("op_id", op_id)
                .finish(),
            // U13
            Self::StickerCategoriesFetched { op_id, result } => f
                .debug_struct("StickerCategoriesFetched")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::StickerTabsRecentsLoaded {
                op_id,
                recent_count,
            } => f
                .debug_struct("StickerTabsRecentsLoaded")
                .field("op_id", op_id)
                .field("recent_count", recent_count)
                .finish(),
            Self::RecentStickersLoaded { op_id, rows } => f
                .debug_struct("RecentStickersLoaded")
                .field("op_id", op_id)
                .field("count", &rows.len())
                .finish(),
            Self::StickerCategoryDetailFetched {
                op_id,
                cate_id,
                result,
            } => f
                .debug_struct("StickerCategoryDetailFetched")
                .field("op_id", op_id)
                .field("cate_id", cate_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::StickerSearchFetched { op_id, result } => f
                .debug_struct("StickerSearchFetched")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::StickerSuggestFetched { op_id, result } => f
                .debug_struct("StickerSuggestFetched")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::StickerSuggestPrefLoaded { op_id, enabled } => f
                .debug_struct("StickerSuggestPrefLoaded")
                .field("op_id", op_id)
                .field("enabled", enabled)
                .finish(),
            Self::SendStickerDone { send_id, result } => f
                .debug_struct("SendStickerDone")
                .field("send_id", send_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::ContactCardSendDone {
                card_send_id,
                result,
            } => f
                .debug_struct("ContactCardSendDone")
                .field("card_send_id", card_send_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::CreateReminderDone {
                op_id,
                pin,
                failure,
                topic_id,
                ..
            } => f
                .debug_struct("CreateReminderDone")
                .field("op_id", op_id)
                .field("pin", pin)
                .field("ok", &failure.is_none())
                .field("has_topic_id", &topic_id.is_some())
                .finish(),
            Self::ReminderPinDone {
                op_id, ok, status, ..
            } => f
                .debug_struct("ReminderPinDone")
                .field("op_id", op_id)
                .field("ok", ok)
                .field("status", status)
                .finish(),
            Self::ConfirmPromoteExpired { confirm_gen } => f
                .debug_struct("ConfirmPromoteExpired")
                .field("confirm_gen", confirm_gen)
                .finish(),
            // U15
            Self::MediaE2eeThreadsLoaded { op_id, threads } => f
                .debug_struct("MediaE2eeThreadsLoaded")
                .field("op_id", op_id)
                .field("count", &threads.as_ref().map(BTreeSet::len))
                .finish(),
            Self::MediaOutgoingFileRead { op_id, probe, .. } => f
                .debug_struct("MediaOutgoingFileRead")
                .field("op_id", op_id)
                .field("probe", probe)
                .finish(),
            Self::MediaImageDimensionsDone {
                op_id,
                width,
                height,
            } => f
                .debug_struct("MediaImageDimensionsDone")
                .field("op_id", op_id)
                .field("width", width)
                .field("height", height)
                .finish(),
            Self::MediaVideoMetadataDone { op_id, meta } => f
                .debug_struct("MediaVideoMetadataDone")
                .field("op_id", op_id)
                .field("meta", meta)
                .finish(),
            Self::MediaUploadPhotoDone { op_id, result, .. } => f
                .debug_struct("MediaUploadPhotoDone")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::MediaUploadVideoDone { op_id, result, .. } => f
                .debug_struct("MediaUploadVideoDone")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::MediaClientIdAllocated { op_id, .. } => f
                .debug_struct("MediaClientIdAllocated")
                .field("op_id", op_id)
                .finish(),
            Self::MediaUploadFileDone { op_id, result, .. } => f
                .debug_struct("MediaUploadFileDone")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::MediaFileExistsChecked { purpose, exists } => f
                .debug_struct("MediaFileExistsChecked")
                .field("purpose", purpose)
                .field("exists", exists)
                .finish(),
            Self::MediaStoreMessageLoaded { flight_id, message } => f
                .debug_struct("MediaStoreMessageLoaded")
                .field("flight_id", flight_id)
                .field("found", &message.is_some())
                .finish(),
            Self::MediaCacheLookupDone { flight_id, hit } => f
                .debug_struct("MediaCacheLookupDone")
                .field("flight_id", flight_id)
                .field("hit", &hit.is_some())
                .finish(),
            Self::MediaLocalFileChecked {
                flight_id,
                allowed,
                is_video,
                ..
            } => f
                .debug_struct("MediaLocalFileChecked")
                .field("flight_id", flight_id)
                .field("allowed", allowed)
                .field("is_video", is_video)
                .finish(),
            Self::MediaLoaderFetchMediaDone { flight_id, outcome } => f
                .debug_struct("MediaLoaderFetchMediaDone")
                .field("flight_id", flight_id)
                .field("outcome", outcome)
                .finish(),
            Self::MediaVideoPosterDone {
                flight_id,
                poster_path,
                from_cache,
            } => f
                .debug_struct("MediaVideoPosterDone")
                .field("flight_id", flight_id)
                .field("found", &poster_path.is_some())
                .field("from_cache", from_cache)
                .finish(),
            Self::MediaFileMessageLoaded { op_id, message } => f
                .debug_struct("MediaFileMessageLoaded")
                .field("op_id", op_id)
                .field("found", &message.is_some())
                .finish(),
            Self::MediaLoaderFetchFileDone { op_id, outcome } => f
                .debug_struct("MediaLoaderFetchFileDone")
                .field("op_id", op_id)
                .field("outcome", outcome)
                .finish(),
            Self::MediaFileStaged { op_id, staged_path } => f
                .debug_struct("MediaFileStaged")
                .field("op_id", op_id)
                .field("staged", &staged_path.is_some())
                .finish(),
            Self::MediaSharedMediaLoaded {
                op_id, kind, limit, ..
            } => f
                .debug_struct("MediaSharedMediaLoaded")
                .field("op_id", op_id)
                .field("kind", kind)
                .field("limit", limit)
                .finish(),
            // U10 groups
            Self::GroupCreatedApi {
                op_id,
                members,
                avatar,
                result,
                ..
            } => f
                .debug_struct("GroupCreatedApi")
                .field("op_id", op_id)
                .field("members_count", &members.len())
                .field("has_avatar", &avatar.is_some())
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupAvatarUploadedApi {
                op_id,
                failed,
                result,
                ..
            } => f
                .debug_struct("GroupAvatarUploadedApi")
                .field("op_id", op_id)
                .field("failed_count", &failed.len())
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupRenamedApi { op_id, result, .. } => f
                .debug_struct("GroupRenamedApi")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupMembersInvitedApi {
                op_id,
                clean_ids,
                result,
                ..
            } => f
                .debug_struct("GroupMembersInvitedApi")
                .field("op_id", op_id)
                .field("clean_count", &clean_ids.len())
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupMemberKickedApi { op_id, result, .. } => f
                .debug_struct("GroupMemberKickedApi")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupLeftApi { op_id, result, .. } => f
                .debug_struct("GroupLeftApi")
                .field("op_id", op_id)
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupDetailFetched {
                purpose,
                group_info,
                ..
            } => f
                .debug_struct("GroupDetailFetched")
                .field("purpose", purpose)
                .field(
                    "has_info",
                    &group_info.as_ref().is_some_and(|m| !m.is_empty()),
                )
                .finish(),
            Self::GroupMemberProfilesFetched {
                op_id,
                uids,
                purpose,
                profiles_map,
                ..
            } => f
                .debug_struct("GroupMemberProfilesFetched")
                .field("op_id", op_id)
                .field("uids_count", &uids.len())
                .field("purpose", purpose)
                .field("profiles_count", &profiles_map.as_ref().map(Map::len))
                .finish(),
            Self::GroupAdminApiDone {
                op_id,
                action,
                result,
                ..
            } => f
                .debug_struct("GroupAdminApiDone")
                .field("op_id", op_id)
                .field("action", action)
                .field("ok", &result.is_ok())
                .finish(),
            Self::GroupPendingFetched { op_id, members } => f
                .debug_struct("GroupPendingFetched")
                .field("op_id", op_id)
                .field("count", &members.as_ref().map(Vec::len))
                .finish(),
            Self::GroupLinkFetched {
                op_id,
                is_mutation,
                link,
                ..
            } => f
                .debug_struct("GroupLinkFetched")
                .field("op_id", op_id)
                .field("is_mutation", is_mutation)
                .field("present", &link.is_some())
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use olaz_net::{NetworkErrorKind, ZaloSessionError};

    use super::*;

    #[test]
    fn net_error_mapping_preserves_swift_strings_and_typed_core_errors() {
        assert_eq!(
            SessionFailure::from(NetError::Cancelled),
            SessionFailure::Cancelled
        );
        assert_eq!(
            SessionFailure::from(NetError::QrTimeout),
            SessionFailure::QrTimeout
        );
        assert_eq!(
            SessionFailure::from(NetError::QrFailed(
                "Máy chủ không trả về dữ liệu QR.".into()
            )),
            SessionFailure::Failed(FailReason::Text("Máy chủ không trả về dữ liệu QR.".into()))
        );
        assert_eq!(
            SessionFailure::from(NetError::Session(ZaloSessionError {
                code: -1,
                message: "Không tạo được mã QR".into(),
                url: "/api/login/reqqr".into(),
            })),
            SessionFailure::Failed(FailReason::Core(CoreFailKind::Session {
                code: -1,
                message: "Không tạo được mã QR".into(),
                url: "/api/login/reqqr".into(),
            }))
        );
        assert_eq!(
            SessionFailure::from(NetError::network(NetworkErrorKind::Other, "refused")),
            SessionFailure::Failed(FailReason::Core(CoreFailKind::Network(
                NetworkErrorKind::Other
            )))
        );
    }
}
