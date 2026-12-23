//! What a phone sync writes into the core state (`Command::PhoneSync`, sent by [`crate::phone_sync`]).
//!
//! Port of the in-memory halves of `ingestParsedPhoneConversations` / `performIngestParsedPhoneMessages`; the
//! message rows themselves are already in the store when [`SyncWrite::Messages`] arrives.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use olaz_wire::ChatMessage;
use serde_json::{Map, Value};

use super::{ReduceOutput, conversations, messages};
use crate::changes::DirtyKey;
use crate::conversations::{
    BatchApplyDelta, ConvMessageDelta, ConversationSummary, sort_conversations,
};
use crate::effect::{Effect, OpResult, StoreOp};
use crate::messages::{WindowChange, serialize_cached_profiles_json};
use crate::state::CoreState;

/// Newest messages kept in memory for the open chat, and for other chats that are loaded.
const OPEN_WINDOW: usize = 200;
const LOADED_WINDOW: usize = 100;
/// This many messages for a chat that is not loaded: opening it shows one page, and there is more behind it.
const MORE_THAN_A_PAGE: usize = 45;

#[derive(Clone)]
pub enum SyncWrite {
    /// Profile rows as the server sent them, and global id → uid.
    Identities {
        profiles: Map<String, Value>,
        global_ids: HashMap<String, String>,
    },
    /// The phone's conversation list: conversation id and the time of its newest message.
    Conversations(Vec<(String, i64)>),
    Messages {
        messages: Vec<ChatMessage>,
        /// Write the conversation list to the store too (not for every batch).
        persist: bool,
    },
    /// The conversations of an imported archive ("Nhập dữ liệu"); one the list has already stays as it is.
    Imported(Vec<ConversationSummary>),
}

impl fmt::Debug for SyncWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, n) = match self {
            Self::Identities { profiles, .. } => ("Identities", profiles.len()),
            Self::Conversations(list) => ("Conversations", list.len()),
            Self::Messages { messages, .. } => ("Messages", messages.len()),
            Self::Imported(list) => ("Imported", list.len()),
        };
        f.debug_tuple(name).field(&n).finish()
    }
}

pub(crate) fn reduce_phone_sync(
    state: &mut CoreState,
    write: SyncWrite,
    op_id: Option<u64>,
    out: &mut ReduceOutput,
) {
    // The user is told that an import is done: it must be in the store by then.
    let after_store = matches!(write, SyncWrite::Imported(_));
    match write {
        SyncWrite::Identities {
            profiles,
            global_ids,
        } => store_identities(state, profiles, global_ids, out),
        SyncWrite::Conversations(list) => add_conversations(state, list, out),
        SyncWrite::Messages { messages, persist } => add_messages(state, messages, persist, out),
        SyncWrite::Imported(list) => import_conversations(state, list, out),
    }
    if let Some(op_id) = op_id {
        out.effects.push(Effect::CompleteOp {
            op_id,
            result: OpResult::Unit,
            after_store,
        });
    }
}

fn store_identities(
    state: &mut CoreState,
    profiles: Map<String, Value>,
    global_ids: HashMap<String, String>,
    out: &mut ReduceOutput,
) {
    let mut save = |key: &str, data: Option<Vec<u8>>| {
        if let Some(data) = data {
            out.effects.push(Effect::Store(StoreOp::SetPreferenceData {
                key: key.to_owned(),
                data,
            }));
        }
    };
    if messages::cache_profiles(state, profiles) {
        save(
            "cachedProfiles",
            serialize_cached_profiles_json(&state.contacts.cached_profiles),
        );
        // Swift pushes its own copy back to the core: it must know these.
        out.dirty.insert(DirtyKey::CachedProfiles);
    }
    let known = &mut state.contacts.friend_global_ids;
    let mut changed = false;
    for (global_id, uid) in global_ids {
        changed |= known.insert(uid, global_id.clone()).as_ref() != Some(&global_id);
    }
    if changed {
        let uid_of: BTreeMap<_, _> = known.iter().map(|(uid, gid)| (gid, uid)).collect();
        save("gidToUidMap", serde_json::to_vec(&uid_of).ok());
    }
    out.refresh_identity_snapshot = true;
}

/// Adds the phone's conversations to the list. One with a message preview keeps it.
fn add_conversations(state: &mut CoreState, list: Vec<(String, i64)>, out: &mut ReduceOutput) {
    let known: HashMap<&str, _> = state
        .conversations
        .conversations
        .iter()
        .map(|c| (c.id.as_str(), c.preview.as_ref()))
        .collect();
    let updates = list
        .into_iter()
        .filter(|(id, date_ms)| {
            *date_ms > 0
                && known.get(id.as_str()).is_none_or(|preview| {
                    preview.is_none_or(|p| p.text.is_empty() && p.date_ms < Some(*date_ms))
                })
        })
        .map(|(conv_id, preview_date_ms)| ConvMessageDelta {
            conv_id,
            preview_text: String::new(),
            preview_date_ms,
            preview_from_me: false,
            is_mine: true, // no sender to name the conversation after
            sender_name: String::new(),
            sender_avatar: None,
            unread_delta: 0,
        })
        .collect();
    let delta = BatchApplyDelta {
        updates,
        persist_conversations: true,
        ..BatchApplyDelta::default()
    };
    conversations::apply_batch_delta(state, delta, out);
}

fn import_conversations(
    state: &mut CoreState,
    list: Vec<ConversationSummary>,
    out: &mut ReduceOutput,
) {
    let all = &mut state.conversations.conversations;
    let known: BTreeSet<String> = all.iter().map(|c| c.id.clone()).collect();
    let before = all.len();
    all.extend(list.into_iter().filter(|c| !known.contains(&c.id)));
    if all.len() == before {
        return;
    }
    sort_conversations(all, &state.contacts.activity_ranks);
    out.dirty.insert(DirtyKey::Conversations);
    conversations::rebuild_flags_and_extras(state, out);
    conversations::emit_save_conversations(state, out);
}

fn add_messages(
    state: &mut CoreState,
    synced: Vec<ChatMessage>,
    persist: bool,
    out: &mut ReduceOutput,
) {
    let applied_count = u32::try_from(synced.len()).unwrap_or(u32::MAX);
    let mut by_conv: BTreeMap<String, Vec<ChatMessage>> = BTreeMap::new();
    for msg in synced {
        by_conv
            .entry(msg.conversation_id.clone())
            .or_default()
            .push(msg);
    }
    let snap = state.identity_snapshot();
    let mut updates = Vec::with_capacity(by_conv.len());
    for (conv_id, list) in by_conv {
        if let Some(latest) = list.iter().max_by_key(|m| m.date_ms) {
            updates.push(ConvMessageDelta {
                conv_id: conv_id.clone(),
                preview_text: state.conversations.message_preview_text(
                    &state.contacts,
                    latest,
                    &snap.my_uid,
                    snap.my_avatar.as_deref(),
                ),
                preview_date_ms: latest.date_ms,
                preview_from_me: latest.is_mine,
                is_mine: latest.is_mine,
                sender_name: latest.sender_name.clone(),
                sender_avatar: latest.sender_avatar.clone(),
                unread_delta: 0,
            });
        }

        let is_open = state.conversations.open_conversation_id.as_deref() == Some(&conv_id);
        let mut has_more = false;
        let loaded = state.messages.windows.get(&conv_id);
        if is_open || loaded.is_some() {
            let loaded = loaded.map(Vec::as_slice).unwrap_or_default();
            let cap = loaded
                .len()
                .max(if is_open { OPEN_WINDOW } else { LOADED_WINDOW });
            let mut by_id: HashMap<String, ChatMessage> =
                loaded.iter().map(|m| (m.id.clone(), m.clone())).collect();
            for mut msg in list {
                // The phone sends no reactions; Swift lost the known ones here.
                if let Some(known) = by_id.get_mut(&msg.id)
                    && msg.reactions.is_empty()
                {
                    msg.reactions = std::mem::take(&mut known.reactions);
                }
                by_id.insert(msg.id.clone(), msg);
            }
            let mut merged: Vec<ChatMessage> = by_id.into_values().collect();
            merged.sort_by(|a, b| (a.date_ms, &a.id).cmp(&(b.date_ms, &b.id)));
            if merged.len() > cap {
                merged.drain(..merged.len() - cap);
                has_more = true;
            }
            if matches!(
                state
                    .messages
                    .write_through_replace_window(&conv_id, merged, &snap),
                WindowChange::Changed(_)
            ) {
                out.dirty.insert(DirtyKey::Messages);
            }
        } else {
            has_more = list.len() >= MORE_THAN_A_PAGE;
        }
        if has_more && state.messages.has_more_history.insert(conv_id, true) != Some(true) {
            out.dirty.insert(DirtyKey::MessageMeta);
        }
    }
    let delta = BatchApplyDelta {
        applied_count,
        updates,
        persist_conversations: persist,
        ..BatchApplyDelta::default()
    };
    conversations::apply_batch_delta(state, delta, out);
}
