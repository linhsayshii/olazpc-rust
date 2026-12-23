//! Wire parser: port of `Protocol/ZaloWireParser.swift`.
//!
//! Turns raw Zalo wire JSON (HTTP history/poll envelopes and `zpw_ws` push bodies) into
//! [`ChatMessage`] / [`ParsedWireEvent`] values, and converts messages to and from the canonical JSON
//! kept in the SQLite store (`StoredMessage.raw_json_data`).
//!
//! Input JSON must be parsed with [`lossless::parse_object`] / [`lossless::parse_any`] (the port of
//! `JSONLossless`) so 64-bit ids survive. Nothing here slices strings by server offsets; mention `pos` /
//! `len` are raw UTF-16 offsets kept as integers.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod bank_card;
pub mod batch;
pub mod codec;
pub mod envelope;
pub mod group_events;
pub mod ids;
pub mod lossless;
pub mod message;
pub mod model;
pub mod signal;
pub mod util;

pub use bank_card::{BankCardFace, parse_bank_card_html};
pub use batch::{extract_batch_events, extract_profiles_map, sort_reaction_events_chronologically};
pub use codec::{decode_stored_message, encode_chat_message, serialize_kind};
pub use envelope::{
    TYPED_CHAT_CMDS, collect_name_uids, envelope_contains_signal_cipher, is_plain_chat_envelope,
    is_typed_chat_cmd,
};
pub use group_events::{
    GROUP_EVENT_MEMBER_ACTS, GROUP_EVENT_NOTICE_ACTS, group_event_notice,
    is_group_event_member_act, is_group_event_notice_act, is_own_group_exit, is_own_group_join,
};
pub use ids::{
    clean_group_id, group_conv_id, is_group_id, normalize_contact_uid,
    normalize_thread_id_from_list, sanitize_profile_uid, strip_user_prefix,
};
pub use message::{
    CMD_PULL_MSG_GROUP, CMD_PUSH_MSG_GROUP, NameLookup, NameLookupFn, QuoteBody, WireParseOptions,
    folder_text, normalize_timestamp_ms, normalize_timestamp_ms_at, normalized_file_name,
    normalized_msg_type, optional_timestamp_ms, parse_wire_message, preview_label, quote_body,
    reaction_client_msg_type, reaction_icon, reaction_spec, sticker_cdn_url,
    unique_non_empty_strings, video_duration_seconds, zdb_msg_type,
};
pub use model::{
    Availability, CardButton, ChatMessage, ContactCard, DeleteMode, ECard, ECardStyle, Kind,
    LocationInfo, Mention, MessageMenu, OaPart, ParsedWireEvent, PollInfo, Quote, Reaction,
    ReactionIcon, StarMode, Status, StoredMessage, TextStyle, UNKNOWN_NAME, text_properties_json,
    web_link_sanitized,
};
pub use signal::{
    is_signal_ciphertext, kind_has_undecrypted_signal_cipher, removing_percent_encoding,
    url_has_undecrypted_signal_cipher,
};
pub use util::is_phone_path;

#[cfg(test)]
mod tests;
