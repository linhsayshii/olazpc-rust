//! Rust port of the core-chat subset of Olaz `ZaloAPIService.swift`.
//!
//! [`ZaloApi`] wraps an [`olaz_net::SessionClient`] and exposes the API calls the chat path needs:
//! conversation lists (preload, pins, archive, mute, labels, groups, friends, friend-request lists,
//! aliases, profiles, hidden chats, delete), message history (1-1 preload, group and self cloud
//! paging), the HTTP long-poll queue, sending text (plain, quoted, E2EE envelope), typing, seen,
//! unread marks, recall, delete-for-me, reactions, auto-delete settings, board pins,
//! group management/admin, and group polls.
//!
//! Every method is a request builder (service, path, params payload with the exact Swift keys and
//! JSON types) plus a response parser. The pure builders ([`build_recall_message_request`],
//! [`build_reaction_request`], [`build_e2ee_message_request_payload`], ...) are free functions so tests
//! can compare payloads without a transport. Login, QR and session state live in `olaz-net`
//! (reach them with [`ZaloApi::client`]).
//!
//! Not ported here (later waves): media upload and file send, polls and reminders, cloud, stickers,
//! group management, contact cards, friend-request mutations, mute set.
//!
//! Call signalling ([`build_call_signal`]) is here for `olaz-call`; the macOS app still sends its
//! own from Swift (ADR-039).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod api;
mod autodelete;
mod bank;
mod calls;
mod cloud;
mod contacts;
mod conversations;
mod e2ee;
mod error;
mod features;
mod file_upload;
mod global_ids;
mod group_polls;
mod groups;
mod history;
mod links;
mod me;
mod messaging;
mod notify;
mod pc_backup;
mod pins;
mod poll;
mod profiles;
mod reminders;
mod stickers;
mod suggestions;
mod util;

#[cfg(test)]
mod tests;

pub use api::{JsonObject, SendMessageResult, ZaloApi};
pub use autodelete::{
    AUTO_DELETE_OPTIONS, AutoDeleteFetchOutcome, auto_delete_label, auto_delete_remaining,
    build_update_auto_delete_payload, parse_auto_delete_settings,
};
pub use bank::{BankCardRow, BankRow, parse_bank_cards, parse_banks};
pub use calls::{CallSignalRequest, ResolvedCallIds, build_call_signal, parse_noised_call_ids};
pub use cloud::{CloudPlanKind, CloudServerSnapshot, parse_cloud_usage_snapshot};
pub use contacts::{
    BlockedUserEntry, build_accept_friend_request_payload, build_fid_imei_payload,
    build_search_friend_by_phone_payload, build_send_friend_request_payload,
    build_set_alias_request, normalize_phone_for_lookup, parse_blocked_users_page,
};
pub use conversations::{
    HiddenConversationsSnapshot, PollOutcome, parse_hidden_conversations_response,
    received_friend_request_rows,
};
pub use e2ee::{
    E2EE_MSG_COMPAT_VERSION, E2EE_MSG_VERSION, E2eeListParams, build_e2ee_ext_json,
    build_e2ee_list_param_entry, build_e2ee_message_request_payload, extract_e2ee_send_response,
};
pub use error::ApiError;
pub use features::{
    GifRow, PRIVACY_KEYS, QuickMessageRow, gif_data_shape, gif_send_request, group_note_payload,
    parse_gif_row, parse_gif_rows, parse_privacy_settings, parse_quick_messages, privacy_value,
    quick_message_payload,
};
pub use file_upload::{
    ChunkAck, NetworkWait, PartInfo, UploadError, UploadIo, UploadPlan, UploadStats, UploadTarget,
    UploadedFile, UrlSource, answer_shape, build_chunk_request, parse_chunk_answer, plan_parts,
    replay_delay, upload_file_chunked,
};
pub use links::{LinkCard, build_send_link_request, parse_link_card};
pub use me::{MyProfileDetail, parse_my_profile_detail, update_profile_payload};
pub use messaging::{
    CallSpec, MessageStatusEntry, ReactionParams, ReactionRequestSpec, RecallParams,
    SendContactCardParams, SendTextArgs, SendTextParams, build_reaction_request,
    build_recall_message_request, build_send_contact_card_request, parse_message_status,
};
pub use notify::{build_set_mute_payload, extract_suggested_sticker_rows};
pub use pins::{
    board_topic_params, friend_board_list_box, friend_board_unpin_topics, pin_topic_params,
};
pub use poll::{PollQueueCursor, PollState};
pub use profiles::FullAvatar;
pub use reminders::{
    CreateReminderParams, build_create_reminder_request, extract_created_reminder_id,
};
pub use stickers::{
    FetchedStickerCategories, SendStickerParams, StickerCategoryRow, build_send_sticker_request,
    builtin_sticker_pack, parse_sticker_catalog_bytes,
};
pub use suggestions::{
    FriendSuggestionRow, parse_friend_suggestions, parse_profile_extra_group_ids,
    parse_related_groups,
};

// U12 (polls + shared group metadata helper for U10)
pub use group_polls::{
    CreatePollArgs, NewPollOptionPayload, build_add_poll_option_request, build_create_poll_request,
    build_fetch_poll_detail_request, build_lock_poll_request, build_pin_board_item_request,
    build_share_poll_request, build_unpin_board_topic_request, build_vote_poll_request,
    extract_created_poll_id,
};
pub use groups::{
    GroupAvatarUploadSpec, GroupInvitation, GroupLink, GroupPendingMember,
    build_create_group_request, build_disperse_group_request, build_fetch_group_detail_request,
    build_group_members_payload, build_invite_group_members_request,
    build_kick_group_members_request, build_leave_group_request, build_rename_group_request,
    build_upload_group_avatar_request, clean_group_member_ids, parse_fetch_group_detail_response,
    parse_group_blocked_members, parse_group_invitations, parse_group_link,
    parse_group_pending_members,
};
