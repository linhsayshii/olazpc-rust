//! Pure core state machine and single-actor runtime for Olaz (`olaz-core`).
//!
//! Architecture (see `rust-core-plan` D1/D9 and ADR-016):
//! - State lives in [`state::CoreState`] inside a single tokio actor ([`actor::CoreHandle`]).
//! - Every transition runs through the pure [`reduce::reduce`] function (no I/O, no clock).
//! - Effects execute asynchronously via [`runner::EffectRunner`]; host calls run serially in
//!   emitted order while network calls may run concurrently as cancellable tasks.
//! - Consumers pull coalesced state snapshots via [`changes::ChangeHub::next_changes`].

pub mod actions;
pub mod actor;
pub mod bank_card;
pub mod bank_parser;
mod bank_parser_data;
pub mod broadcast;
pub mod changes;
pub mod cloud;
pub mod community;
pub mod composer;
pub mod conversations;
pub mod effect;
pub mod features;
pub mod forward;
pub mod groups;
pub mod input;
pub mod links;
pub mod media;
pub mod messages;
pub mod notify;
pub mod pc_backup;
pub mod phone_sync;
pub mod pins;
// U12
pub mod polls;
pub mod read_receipts;
pub mod reduce;
pub mod runner;
pub mod search;
pub mod state;
pub mod stickers;
pub mod suggestions;
pub mod typed_chat;
pub mod typing;
pub mod upload_settings;

// U6
pub use actions::{
    AUTO_DELETE_FAILED_CARD_TEXT, ActionsState, AutoDeleteSystemNotice, DELETE_UNDO_DURATION,
    DELETE_UNDO_DURATION_MS, DeleteUndoItem, DeleteUndoSnapshot, DeleteUndoState,
    MessageConfirmAction, MessageConfirmState, PENDING_LOCAL_REACTION_TTL_MS,
    PREF_SEEN_REACTION_EVENT_IDS, PREF_STARRED_IDS, PendingLocalReaction, PendingLocalReactions,
    RECALL_OVER_24H_CARD_TEXT, RECALL_WINDOW_MS, REMOTE_DELETE_MATCH_POLICY,
    RESTORE_SUCCESS_CARD_TEXT, ReactFailure, ReactionMutation, RecallFailure,
    RemoteDeleteMatchPolicy, SEEN_REACTION_CAP, SeenReactionKeys, auto_delete_system_notice,
    dedupe_conv_id, find_server_msg_id, is_over_recall_window, local_reaction_seen_keys,
    mutate_reactions, reaction_dedupe_keys, recall_error_card_text, recall_error_log_line,
    remote_delete_matches, remote_delete_store_ids, swift_error_type_name,
};
pub use actor::{ActorSink, CoreHandle};
pub use changes::{
    ChangeHub, CoreChanges, DirtyKey, DirtySet, MessageMetaSnapshot, snapshot_message_meta,
};
// U11
pub use cloud::{
    CLOUD_FETCH_FAILED_ERROR, CLOUD_LOCAL_READ_ERROR, CLOUD_NOT_FOUND_ERROR,
    CLOUD_OFFLOAD_UNSUPPORTED_ERROR, CloudActionResult, CloudBreakdown, CloudConversation,
    CloudFetch, CloudFile, CloudItem, CloudItemKind, CloudPage, CloudPlan, CloudPlanKind,
    CloudServerSnapshot, CloudSettings, CloudSnapshotState, CloudState, DEFAULT_FREE_CLOUD_QUOTA,
    DEFAULT_FREE_FILE_LIMIT, ESTIMATED_PHOTO_BYTES, ESTIMATED_VIDEO_BYTES, ESTIMATED_VOICE_BYTES,
    apply_cloud_snapshot, cloud_item_from_message, cloud_item_from_stored,
    conversation_display_name, message_cloud_kind, path_extension, resolve_cloud_conversation_meta,
    sort_cloud_items, split_cloud_key,
};
pub use composer::{
    COMPOSER_GENERIC_FAILURE, CONFIRM_PROMOTE_DELAY_MS, ComposerConfirm, ComposerOutcome,
    ComposerState, ContactCardSendSpec, MyCardInfo, NOT_LOGGED_IN_FAILURE, REMINDER_API_FAILURE,
    REMINDER_TITLE_MAX_BYTES, REMINDER_TITLE_MAX_CHARS, REMINDER_TOO_LONG_FAILURE,
    ReminderComposeInfo,
};
pub use conversations::{
    BatchApplyDelta, CachedGroup, CachedProfile, ConvMessageDelta, ConvPreviewOverride,
    ConversationActionResult, ConversationActionUI, ConversationActionsState, ConversationExtras,
    ConversationLabel, ConversationLeaveType, ConversationPreview, ConversationPrompt,
    ConversationRemoval, ConversationSummary, ConversationToast, ConversationsState,
    FriendIdentity, GroupIdentity, IdentityTable, LocalAccountHydration, MessagePreviewInput,
    PinBoard, StrangerBox, ToastKind, message_preview_label, to_wire_stored,
};
pub use effect::{
    Effect, HistoryFetchPurpose, HostCall, OpResult, PollBoardContinuation, PollDetailPurpose,
    StoreOp,
};
pub use forward::{
    ComposerSendOutcome, FileResolutionOutcome, ForwardOutcome, ForwardRequest, ForwardState,
    MediaResolutionOutcome,
};
pub use groups::{
    GroupAdminAction, GroupAvatarUpload, GroupCreateOutcome, GroupDetailPurpose,
    GroupMetadataPatch, GroupRoles, GroupsState, MemberProfilesPurpose, MentionCandidate,
    MergedGroupMetadataPersistence, admin_error_text, apply_group_metadata_update,
    contact_name_for_group_notice, extract_raw_member_ids_from_detail, filter_mention_candidates,
    group_member_ids, mention_member_fetch_ids, merge_fetched_group_metadata, not_added_text,
    preferred_profile_name,
};
pub use input::{
    BootstrapAliasesError, Command, CompletedLogin, E2eeQuoteArg, HiddenPinSyncKind, Input,
    LegacyCookie, PollBatchError, PollBatchOutcome, SeenTarget, SessionFailure, StoreToken,
};
pub use input::{SharedMediaLoadOutcome, StickerSendError};
// U15
pub use media::{
    CandidateScheme, FileExistsPurpose, FileFetchOutcome, FileLoadError, FileResolution,
    MEDIA_DEFAULT_MAX_CONCURRENT, MEDIA_SETTLED_PRUNE_THRESHOLD, MEDIA_UNAVAILABLE_TTL_MS,
    MediaCacheHit, MediaFetchOutcome, MediaKind, MediaResolution, MediaState, OutgoingFileMode,
    OutgoingFileProbe, SettledMedia, SharedMediaKind, SharedMediaPage, UploadFileError,
    UploadedFileResult, UploadedPhotoResult, UploadedVideoResult, VideoMetadata,
    classify_candidate_scheme, e2ee_media_failure_text, extract_media_candidates,
    file_download_key, file_url_path, format_upload_file_error, is_image_extension,
    is_video_extension, last_path_component, sanitized_file_name, shared_media_memory,
    split_sanitized_stem_ext, stable_hash, swift_path_extension, validate_outgoing_file_probe,
};
pub use messages::{
    BatchPass1Outcome, BlockedUserState, BootstrapFlowState, ContactNotice, ContactSearchState,
    ContactSearchStatus, ContactsState, DeleteWindowOutcome, FULL_HISTORY_REFRESH_INTERVAL_SECS,
    FULL_HISTORY_REFRESH_PREF_KEY, FoundUserEntry, FriendEntry, FriendRequestEntry, GroupEntry,
    HistoryFreshness, HistoryPagePass1Outcome, IdentitySnapshot, LoadOlderFlowState, MessagesState,
    MuteEntry, OpenFlowState, PendingWindowOp, RecallWindowOutcome, SaveAliasOutcome,
    SenderResolveFollowup, WindowChange, WindowDelta, apply_batch_pass1, apply_fetched_contacts,
    coalesce_window_op, collect_missing_sender_uids, contact_fold, decode_db_stored,
    fold_contact_str, format_swift_double, is_valid_url_str, localized_standard_cmp,
    newest_message_ids, numeric_msg_cursor, parse_batch_events, preferred_contact_name,
    serialize_cached_groups_json, serialize_cached_profiles_json, to_db_stored,
};
// U12
pub use polls::{
    AddedPollOption, MAX_SEEN_POLL_MESSAGES, MAX_WATCHED_POLLS, POLL_DEBOUNCE_DELAY_MS,
    POLL_MESSAGE_MAX_AGE_MS, PollAction, PollActionResult, PollCapabilities, PollClock, PollConfig,
    PollCreateDraft, PollCreateIssue, PollDetail, PollMessageNotice, PollOption, PollPinConfirm,
    PollPinOutcome, PollPinState, PollVoteDraft, PollVoterGroup, PollVoterUser, PollVoters,
    PollsState, UNKNOWN_POLL_USER_NAME, WATCH_POLL_THROTTLE_MS, build_pin_limit_confirm,
    build_poll_voters, clamped_int64, is_group_admin_or_creator, map_create_poll_net_error,
    map_poll_pin_net_error, map_poll_pin_session_error, normalize_poll_detail, normalize_poll_uid,
    refresh_poll_pin_state, resolve_poll_group_id,
};
pub use reduce::classify::{MobileSyncEvent, Route, classify, classify_poll};
pub use reduce::contacts::apply_contacts_adapter_state;
pub use reduce::polls::DEFAULT_BOARD_PIN_LIMIT;
pub use reduce::send::SendState;
// U16
pub use notify::{
    ActiveMuteEntry, CARD_DEFAULT_FAILED, CARD_DEFAULT_UNSUPPORTED, CardActionOutcomeData,
    ContactCardStateResult, ContactProfileResult, FriendRequestOriginKind, FriendRequestPrepResult,
    GroupInviteMember, GroupInvitePreviewResult, GroupJoinResultData, HIDDEN_PREVIEW_BODY,
    MUTE_ERROR_TOAST_TEXT, MuteInfo, NotifAuthorization, NotificationSettingsSnapshot,
    NotifyBannerPayload, NotifyState, PinReminderRef, RawResponderBuckets, RawResponderEntry,
    ReminderResponderPerson, ReminderRespondersData, ReminderSnapshotData, RespondReminderResult,
    SaveAliasResult, SubmitFriendRequestResult, SuggestedStickerItem, build_reminder_responders,
    extract_responder_buckets, map_join_group_outcome, map_suggested_stickers,
    normalize_reminder_snapshot, parse_group_invite_preview, policy as notification_policy,
};
pub use reduce::{ReduceOutput, reduce};
pub use runner::{
    EffectRunner, Host, LiveWsDriver, SessionEffectRunner, SharedStoreSlot, WsDriver, WsStartParams,
};
pub use search::{SearchState, message_matches_search_query};
pub use state::{
    AttestFlags, CoreFailKind, CoreSnapshot, CoreState, FailReason, LoginState, LoginStep,
    PersistedTransportState, Phase, Profile, SessionSnapshot, SessionState, TransportState,
    WsPhase,
};
pub use stickers::{
    CardActionOutcome, MAX_RECENT_STICKERS, STICKER_CATEGORIES_CACHE_MIN, STICKER_SEARCH_LIMIT,
    STICKER_SUGGEST_DEBOUNCE_MS, STICKER_SUGGEST_LIMIT, STICKER_TAB_ENTRY_LIMIT, STICKER_TAB_LIMIT,
    STICKER_TAB_RECENT_ID, StickerAnimation, StickerEntry, StickerSource, StickerState,
    StickerSuggestSetting, StickerTab,
};
pub use typed_chat::{
    ParseState, PlainChatParse, SharedParse, TypedChatEnvelope, WirePayloadHandle,
    new_shared_parse, try_parse_plain_chat,
};
pub use typing::{
    DEFAULT_TYPING_NAME, OUTGOING_TYPING_THROTTLE_MS, TYPING_DISPLAY_DURATION, TypingState,
    TypingStatus, clear_typing, set_typing,
};

// U7
pub use pins::{
    BoardPinItem, BoardPinList, BoardRawTopics, DEFAULT_PIN_LIMIT, PIN_FAILED_CARD_TEXT,
    ParsedBoardTopics, PinLimitDecision, PinnedItem, PinnedList, PinsSnapshot, PinsState,
    RefreshBoardFollowup, UNPIN_FAILED_CARD_TEXT, UnpinBoardPurpose, can_pin_message, is_pinned,
    parse_board_topics, pin_error_shape,
};
