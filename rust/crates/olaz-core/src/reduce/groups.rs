//! Pure reducer for the groups domain (U10: `ZaloEngine+GroupCreate.swift`,
//! `ZaloEngine+GroupAdmin.swift`, `ZaloEngine+GroupEvents.swift`, and `mentionCandidates`).

use std::collections::BTreeSet;

use olaz_api::clean_group_member_ids;
use olaz_wire::{
    ChatMessage, Kind, MessageMenu, Status, clean_group_id, encode_chat_message, group_conv_id,
    group_event_notice, is_group_event_member_act, is_group_id, is_own_group_exit,
    is_own_group_join, lossless, normalize_contact_uid, strip_user_prefix,
};
use serde_json::{Map, Value};

use crate::changes::DirtyKey;
use crate::conversations::{MessagePreviewInput, ToastKind};
use crate::effect::{Effect, HostCall, OpResult, StoreOp};
use crate::groups::{
    GROUP_ADMIN_CODE_166_TEXT, GROUP_CREATE_DEFAULT_FAILURE, GroupAdminAction, GroupCreateOutcome,
    GroupDetailPurpose, GroupMetadataPatch, MemberProfilesPurpose, MentionCandidate,
    MergedGroupMetadataPersistence, UNKNOWN_GROUP_MEMBER_NAME, admin_error_text,
    apply_group_metadata_update, community_text, contact_name_for_group_notice,
    create_group_error_text, filter_mention_candidates, group_member_ids, mention_member_fetch_ids,
    merge_fetched_group_metadata, not_added_text,
};
use crate::input::{Command, Input};
use crate::messages::{is_valid_url_str, serialize_cached_groups_json, to_db_stored};
use crate::reduce::contacts::{format_session_failure_localized, start_contacts_sync};
use crate::reduce::conversations;
use crate::reduce::{ReduceOutput, complete_op};
use crate::state::CoreState;

const MENTION_PROFILE_FETCH_LIMIT: usize = 50;

pub(super) fn my_profile_info(state: &CoreState) -> (&str, Option<&str>) {
    match state.session.profile.as_ref() {
        Some(p) => (p.user_id.as_str(), p.avatar.as_deref()),
        None => ("", None),
    }
}

pub(super) fn mark_group_metadata_dirty(out: &mut ReduceOutput) {
    out.dirty.insert(DirtyKey::Groups);
    out.dirty.insert(DirtyKey::Contacts);
    out.dirty.insert(DirtyKey::Conversations);
    out.dirty.insert(DirtyKey::ConversationFlags);
    out.dirty.insert(DirtyKey::ConversationExtras);
    out.dirty.insert(DirtyKey::CachedGroups);
    out.refresh_identity_snapshot = true;
}

pub(super) fn emit_persistence(
    persisted: MergedGroupMetadataPersistence,
    out: &mut ReduceOutput,
) -> bool {
    let mut had_store = false;
    if let Some(bytes) = persisted.cached_groups_json {
        out.effects.push(Effect::Store(StoreOp::SetPreferenceData {
            key: "cachedGroups".to_owned(),
            data: bytes,
        }));
        had_store = true;
    }
    if let Some(row) = persisted.stored_conversation {
        out.effects
            .push(Effect::Store(StoreOp::SaveConversations(vec![row])));
        had_store = true;
    }
    had_store
}

/// The Zalo error code of a failed call, when the server refused it.
fn failure_code(failure: &crate::input::SessionFailure) -> Option<i64> {
    match failure {
        crate::input::SessionFailure::Failed(crate::state::FailReason::Core(
            crate::state::CoreFailKind::Session { code, .. },
        )) => Some(*code),
        _ => None,
    }
}

pub(crate) fn show_toast(
    state: &mut CoreState,
    kind: ToastKind,
    text: impl Into<String>,
    out: &mut ReduceOutput,
) {
    state.conversations.ui.show(kind, text);
    out.dirty.insert(DirtyKey::ConversationUi);
}

fn current_group_member_count(state: &CoreState, gid: &str, fallback: usize) -> i64 {
    state
        .conversations
        .conversations
        .iter()
        .find(|c| c.id == gid)
        .map(|c| c.members)
        .or_else(|| {
            state
                .contacts
                .groups
                .iter()
                .find(|g| g.id == gid)
                .map(|g| g.members)
        })
        .unwrap_or_else(|| i64::try_from(fallback).unwrap_or(0))
}

fn finish_load_group_members_fallback(
    state: &mut CoreState,
    gid: &str,
    op_id: Option<u64>,
    after_store: bool,
    out: &mut ReduceOutput,
) {
    let (my_uid_raw, my_avatar) = my_profile_info(state);
    let my_uid_owned = my_uid_raw.to_owned();
    let my_avatar_owned = my_avatar.map(str::to_owned);
    let my_norm = normalize_contact_uid(&my_uid_owned);
    let my_stripped = strip_user_prefix(&my_uid_owned);

    let known_ids: Vec<String> = group_member_ids(gid, &state.groups)
        .into_iter()
        .filter(|uid| {
            let norm = normalize_contact_uid(uid);
            uid != &my_stripped && (my_norm.is_empty() || norm != my_norm)
        })
        .collect();
    if known_ids.is_empty() {
        complete_op(
            op_id,
            OpResult::MentionCandidates(Vec::new()),
            after_store,
            out,
        );
        return;
    }

    let fallback: Vec<MentionCandidate> = known_ids
        .into_iter()
        .map(|uid| {
            let info = state.conversations.lookup_person_info(
                &state.contacts,
                &uid,
                &my_uid_owned,
                my_avatar_owned.as_deref(),
            );
            let name = info
                .as_ref()
                .map(|(n, _)| n.as_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(UNKNOWN_GROUP_MEMBER_NAME)
                .to_owned();
            let avatar = info
                .map(|(_, a)| a)
                .filter(|a| !a.is_empty() && is_valid_url_str(a));
            MentionCandidate {
                id: uid,
                name,
                avatar,
                is_all: false,
            }
        })
        .collect();
    let mut cached = Vec::with_capacity(fallback.len() + 1);
    cached.push(MentionCandidate::all());
    cached.extend(fallback.iter().cloned());
    state.groups.member_cache.insert(gid.to_owned(), cached);
    out.dirty.insert(DirtyKey::Groups);
    complete_op(
        op_id,
        OpResult::MentionCandidates(fallback),
        after_store,
        out,
    );
}

/// Rejected invitees for the "Chưa thêm được …" notice, deduplicated.
///
/// Approved Fix (`user-decisions` item 7.2): invite order, not unordered `Set` iteration. Rejected
/// ids the server returns that were not in the invite follow, in response order, so none is
/// dropped.
fn rejected_in_invite_order(invited: &[String], rejected_response: &[String]) -> Vec<String> {
    let rejected: BTreeSet<&str> = rejected_response.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for uid in invited.iter().chain(rejected_response) {
        if rejected.contains(uid.as_str()) && seen.insert(uid.as_str()) {
            out.push(uid.clone());
        }
    }
    out
}

/// The member list `loadGroupMembers` returns from the mention path: Swift took
/// `mentionCandidates(in:query: "")`, so names go through the live aliases (main 7442420) while
/// `member_cache` keeps the server names. `@All` is dropped.
fn load_members_via_mention(
    cached: &[MentionCandidate],
    aliases: &std::collections::BTreeMap<String, String>,
) -> Vec<MentionCandidate> {
    filter_mention_candidates(cached, "", &[], aliases)
        .into_iter()
        .filter(|c| !c.is_all && c.id != "-1")
        .collect()
}

fn continue_load_group_members(
    state: &mut CoreState,
    gid: &str,
    op_id: Option<u64>,
    after_store: bool,
    out: &mut ReduceOutput,
) {
    if let Some(cached) = state.groups.member_cache.get(gid) {
        let via_mention = load_members_via_mention(cached, &state.contacts.aliases);
        if !via_mention.is_empty() {
            complete_op(
                op_id,
                OpResult::MentionCandidates(via_mention),
                after_store,
                out,
            );
            return;
        }
        finish_load_group_members_fallback(state, gid, op_id, after_store, out);
        return;
    }

    if state.groups.detail_object(gid).is_some() {
        let my_uid = my_profile_info(state).0.to_owned();
        let clean_ids = mention_member_fetch_ids(gid, &my_uid, &state.groups);
        if !clean_ids.is_empty() {
            let fetch_ids: Vec<String> = clean_ids
                .into_iter()
                .take(MENTION_PROFILE_FETCH_LIMIT)
                .collect();
            out.effects.push(Effect::FetchGroupMemberProfilesApi {
                op_id,
                gid: gid.to_owned(),
                uids: fetch_ids,
                purpose: MemberProfilesPurpose::LoadMembers,
            });
            return;
        }
    }

    state
        .groups
        .member_cache
        .insert(gid.to_owned(), vec![MentionCandidate::all()]);
    out.dirty.insert(DirtyKey::Groups);
    finish_load_group_members_fallback(state, gid, op_id, after_store, out);
}

/// Applies a group control notice (`ZaloEngine+GroupEvents.swift: handleGroupEventNotice`).
///
/// Called both from `Command::HandleGroupEventNotice` (explicit/test path) and directly from
/// `reduce/transport.rs` on `Route::GroupNotice` (live WS/LP path).
pub(crate) fn handle_group_event_notice(
    state: &mut CoreState,
    act: &str,
    data: &Map<String, Value>,
    ts: i64,
    now_ms: i64,
    out: &mut ReduceOutput,
) -> bool {
    let raw_group_id = lossless::string(
        data.get("groupId")
            .or_else(|| data.get("group_id"))
            .or_else(|| data.get("grid")),
    );
    if raw_group_id.is_empty() || raw_group_id == "0" {
        return false;
    }
    let conv_id = group_conv_id(&raw_group_id);
    let clean_grid = clean_group_id(&raw_group_id);
    if conv_id.is_empty() || clean_grid.is_empty() {
        return false;
    }

    if is_group_event_member_act(act) {
        let removed_cache = state.groups.member_cache.remove(&conv_id).is_some();
        let removed_detail = state.groups.details_json.remove(&clean_grid).is_some();
        if removed_cache || removed_detail {
            // Only `GroupsState` changed; contacts are untouched, so no `DirtyKey::Contacts`.
            out.dirty.insert(DirtyKey::Groups);
        }
    }

    let (my_uid_raw, my_avatar) = my_profile_info(state);
    let my_uid = my_uid_raw.to_owned();
    let my_avatar_owned = my_avatar.map(str::to_owned);

    // Leaving from Olaz removed the chat already: the event for it must not bring the row back.
    // Out of the group any other way, the chat and its history stay (the user's choice; Zalo PC
    // deletes them).
    if is_own_group_exit(act, data, &my_uid)
        && !state
            .conversations
            .conversations
            .iter()
            .any(|c| c.id == conv_id)
    {
        return false;
    }
    if is_own_group_join(act, data, &my_uid)
        && !state.contacts.groups.iter().any(|g| g.id == conv_id)
    {
        // A group new to this Mac has no name yet: without this the row shows its id.
        out.effects.push(Effect::FetchGroupDetailApi {
            gid: conv_id.clone(),
            purpose: GroupDetailPurpose::Refresh {
                op_id: None,
                now_ms,
            },
        });
    }

    let Some(text) = group_event_notice(act, data, &my_uid, |uid| {
        state
            .conversations
            .lookup_person_info(&state.contacts, uid, &my_uid, my_avatar_owned.as_deref())
            .map(|(name, _)| name)
    }) else {
        return false;
    };

    let ms = if ts > 100_000_000_000 {
        ts
    } else if ts > 0 {
        ts.saturating_mul(1_000)
    } else {
        now_ms
    };
    let members = data
        .get("updateMembers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|m| lossless::string(m.get("id")))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let id = format!("gevt-{clean_grid}-{act}-{ms}-{members}");

    if state
        .messages
        .windows
        .get(&conv_id)
        .is_some_and(|list| list.iter().any(|m| m.id == id))
    {
        return false;
    }

    let msg = ChatMessage {
        id: id.clone(),
        client_id: String::new(),
        conversation_id: conv_id,
        sender_id: String::new(),
        sender_name: String::new(),
        sender_avatar: None,
        is_mine: false,
        kind: Kind::System,
        text,
        date_ms: ms,
        status: Status::Sent,
        quote: None,
        reactions: Vec::new(),
        is_e2ee: false,
        mentions: Vec::new(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: MessageMenu::default(),
        fallback_urls: Vec::new(),
        text_styles: Vec::new(),
        ttl_ms: 0,
        urgency: 0,
    };

    let snap = state.identity_snapshot();
    let _ = state.messages.merge_message(msg.clone(), None, &snap);
    out.dirty.insert(DirtyKey::Messages);

    let mut had_store = false;
    if let Some(wire_stored) = encode_chat_message(&msg, &id) {
        out.effects.push(Effect::Store(StoreOp::SaveMessages {
            rows: vec![to_db_stored(&wire_stored)],
            preserve_existing_reactions: false,
        }));
        had_store = true;
    }

    let preview_input = MessagePreviewInput::from_chat_message(&msg);
    let conv_changed =
        conversations::apply_message_preview_update(state, &preview_input, false, out);
    had_store || conv_changed
}

/// Pure reducer entry point for all U10 group commands and API completion inputs.
pub fn reduce_groups(state: &mut CoreState, input: Input, out: &mut ReduceOutput) {
    match input {
        Input::Command(cmd) => reduce_command(state, cmd, None, out),
        Input::OpRequest { op_id, cmd } => reduce_command(state, cmd, Some(op_id), out),

        Input::GroupCreatedApi {
            op_id,
            name,
            members,
            avatar,
            community,
            now_ms,
            result,
        } => match result {
            Err(failure) => {
                let desc = format_session_failure_localized(&failure);
                out.effects
                    .push(Effect::EngineLog(format!("group create failed: {desc}")));
                complete_op(
                    op_id,
                    OpResult::GroupCreate(GroupCreateOutcome::Failed {
                        title: None,
                        message: create_group_error_text(failure_code(&failure), community),
                        closes: false,
                    }),
                    false,
                    out,
                );
            }
            Ok(root) => {
                let d = root.get("data").and_then(Value::as_object);
                let raw_gid = d
                    .map(|obj| lossless::string(obj.get("groupId")))
                    .unwrap_or_default();
                let gid = group_conv_id(&raw_gid);
                if gid.is_empty() {
                    complete_op(
                        op_id,
                        OpResult::GroupCreate(GroupCreateOutcome::Failed {
                            title: None,
                            message: GROUP_CREATE_DEFAULT_FAILURE.to_owned(),
                            closes: false,
                        }),
                        false,
                        out,
                    );
                    return;
                }

                let failed: Vec<String> = d
                    .and_then(|obj| obj.get("rejectedMembers"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(|v| lossless::string(Some(v)))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let failed_set: BTreeSet<String> =
                    clean_group_member_ids(&failed).into_iter().collect();

                let my_uid = strip_user_prefix(my_profile_info(state).0);
                let mut initial_ids: Vec<String> = clean_group_member_ids(&members)
                    .into_iter()
                    .filter(|id| !failed_set.contains(id))
                    .collect();
                if !my_uid.is_empty() && !initial_ids.iter().any(|id| id == &my_uid) {
                    initial_ids.insert(0, my_uid);
                }

                let trimmed_name = name.trim();
                let initial_name = if trimmed_name.is_empty() {
                    "Nhóm"
                } else {
                    trimmed_name
                };
                let initial_count = i64::try_from(initial_ids.len()).unwrap_or(1).max(1);
                let self_conv_id = state.session.self_conversation_id.clone();

                if let Some(persisted) = apply_group_metadata_update(
                    &gid,
                    GroupMetadataPatch {
                        name: Some(initial_name),
                        avatar: None,
                        member_count: Some(initial_count),
                        member_ids: Some(&initial_ids),
                        base_detail: None,
                    },
                    &mut state.groups,
                    &mut state.contacts,
                    &mut state.conversations,
                    self_conv_id.as_deref(),
                    now_ms,
                ) {
                    mark_group_metadata_dirty(out);
                    // Approved Fix (`user-decisions` item 7.1): persist immediately so created
                    // groups survive restart even when `/api/group/getmg-v2` returns empty.
                    let _ = emit_persistence(persisted, out);
                }

                if let Some(avt) = avatar {
                    out.effects.push(Effect::UploadGroupAvatarApi {
                        op_id,
                        gid,
                        avatar: avt,
                        failed,
                        now_ms,
                    });
                } else {
                    out.effects.push(Effect::FetchGroupDetailApi {
                        gid,
                        purpose: GroupDetailPurpose::CreateFollowup {
                            op_id,
                            failed,
                            avatar_upload_failed: false,
                            now_ms,
                        },
                    });
                }
            }
        },

        Input::GroupAvatarUploadedApi {
            op_id,
            gid,
            failed,
            now_ms,
            result,
        } => {
            let avatar_upload_failed = match result {
                Ok(root) => {
                    if let Some(up_data) = root.get("data").and_then(Value::as_object) {
                        let avt_str = lossless::string(
                            up_data
                                .get("avatar")
                                .or_else(|| up_data.get("avt"))
                                .or_else(|| up_data.get("fullAvt"))
                                .or_else(|| up_data.get("url")),
                        );
                        if !avt_str.is_empty() && is_valid_url_str(&avt_str) {
                            let self_conv_id = state.session.self_conversation_id.clone();
                            if let Some(persisted) = apply_group_metadata_update(
                                &gid,
                                GroupMetadataPatch {
                                    name: None,
                                    avatar: Some(&avt_str),
                                    member_count: None,
                                    member_ids: None,
                                    base_detail: None,
                                },
                                &mut state.groups,
                                &mut state.contacts,
                                &mut state.conversations,
                                self_conv_id.as_deref(),
                                now_ms,
                            ) {
                                mark_group_metadata_dirty(out);
                                // Approved Fix (item 7.1): persist updated avatar immediately.
                                let _ = emit_persistence(persisted, out);
                            }
                        }
                    }
                    false
                }
                Err(failure) => {
                    let desc = format_session_failure_localized(&failure);
                    out.effects.push(Effect::EngineLog(format!(
                        "group avatar upload failed: {desc}"
                    )));
                    true
                }
            };

            out.effects.push(Effect::FetchGroupDetailApi {
                gid,
                purpose: GroupDetailPurpose::CreateFollowup {
                    op_id,
                    failed,
                    avatar_upload_failed,
                    now_ms,
                },
            });
        }

        Input::GroupRenamedApi {
            op_id,
            gid,
            name,
            now_ms,
            result,
        } => match result {
            Ok(()) => {
                let self_conv_id = state.session.self_conversation_id.clone();
                let mut had_store = false;
                if let Some(persisted) = apply_group_metadata_update(
                    &gid,
                    GroupMetadataPatch {
                        name: Some(&name),
                        avatar: None,
                        member_count: None,
                        member_ids: None,
                        base_detail: None,
                    },
                    &mut state.groups,
                    &mut state.contacts,
                    &mut state.conversations,
                    self_conv_id.as_deref(),
                    now_ms,
                ) {
                    mark_group_metadata_dirty(out);
                    had_store = emit_persistence(persisted, out);
                }
                show_toast(state, ToastKind::Success, "Đã đổi tên nhóm", out);
                complete_op(op_id, OpResult::Bool(true), had_store, out);
            }
            Err(failure) => {
                let desc = format_session_failure_localized(&failure);
                out.effects
                    .push(Effect::EngineLog(format!("rename group failed: {desc}")));
                show_toast(state, ToastKind::Failure, "Không thể đổi tên nhóm.", out);
                complete_op(op_id, OpResult::Bool(false), false, out);
            }
        },

        Input::GroupMembersInvitedApi {
            op_id,
            gid,
            clean_ids,
            now_ms,
            result,
        } => match result {
            Err(failure) => {
                let desc = format_session_failure_localized(&failure);
                out.effects.push(Effect::EngineLog(format!(
                    "invite group members failed: {desc}"
                )));
                show_toast(
                    state,
                    ToastKind::Failure,
                    "Không thể thêm thành viên vào nhóm.",
                    out,
                );
                complete_op(op_id, OpResult::Bool(false), false, out);
            }
            Ok(root) => {
                let d = root.get("data").and_then(Value::as_object);
                let raw_rejected: Vec<String> = d
                    .and_then(|obj| {
                        obj.get("errorMem")
                            .or_else(|| obj.get("errorMembers"))
                            .or_else(|| obj.get("rejectedMembers"))
                    })
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().map(|v| lossless::string(Some(v))).collect())
                    .unwrap_or_default();
                let rejected_response = clean_group_member_ids(&raw_rejected);
                let rejected_set: BTreeSet<&str> =
                    rejected_response.iter().map(String::as_str).collect();
                let rejected_ordered = rejected_in_invite_order(&clean_ids, &rejected_response);
                let added: Vec<String> = clean_ids
                    .into_iter()
                    .filter(|id| !rejected_set.contains(id.as_str()))
                    .collect();
                if added.is_empty() {
                    show_toast(
                        state,
                        ToastKind::Failure,
                        "Không thể thêm thành viên vào nhóm.",
                        out,
                    );
                    complete_op(op_id, OpResult::Bool(false), false, out);
                    return;
                }

                let existing_ids = group_member_ids(&gid, &state.groups);
                let mut merged_ids = existing_ids.clone();
                let mut newly_added = 0i64;
                for uid in &added {
                    if !merged_ids.iter().any(|x| x == uid) {
                        merged_ids.push(uid.clone());
                        newly_added += 1;
                    }
                }
                let current_count = current_group_member_count(state, &gid, existing_ids.len());
                let merged_len = i64::try_from(merged_ids.len()).unwrap_or(0);
                let next_count = merged_len.max(current_count.saturating_add(newly_added));

                state.groups.member_cache.remove(&gid);
                let self_conv_id = state.session.self_conversation_id.clone();
                if let Some(persisted) = apply_group_metadata_update(
                    &gid,
                    GroupMetadataPatch {
                        name: None,
                        avatar: None,
                        member_count: Some(next_count),
                        member_ids: Some(&merged_ids),
                        base_detail: None,
                    },
                    &mut state.groups,
                    &mut state.contacts,
                    &mut state.conversations,
                    self_conv_id.as_deref(),
                    now_ms,
                ) {
                    mark_group_metadata_dirty(out);
                    let _ = emit_persistence(persisted, out);
                }

                out.effects.push(Effect::FetchGroupDetailApi {
                    gid,
                    purpose: GroupDetailPurpose::InviteFollowup {
                        op_id,
                        rejected_ordered,
                        now_ms,
                    },
                });
            }
        },

        Input::GroupMemberKickedApi {
            op_id,
            gid,
            member_id,
            now_ms,
            result,
        } => match result {
            Err(failure) => {
                let desc = format_session_failure_localized(&failure);
                out.effects.push(Effect::EngineLog(format!(
                    "kick group member failed: {desc}"
                )));
                show_toast(state, ToastKind::Failure, "Không thể xóa thành viên.", out);
                complete_op(op_id, OpResult::Bool(false), false, out);
            }
            Ok(()) => {
                if let Some(cached) = state.groups.member_cache.get_mut(&gid) {
                    cached.retain(|c| c.id != member_id);
                }
                let current_ids = group_member_ids(&gid, &state.groups);
                let had_member = current_ids.iter().any(|x| x == &member_id);
                let updated_ids: Vec<String> = current_ids
                    .iter()
                    .filter(|x| *x != &member_id)
                    .cloned()
                    .collect();
                let current_count = current_group_member_count(state, &gid, current_ids.len());
                let next_count = if had_member || current_ids.is_empty() {
                    current_count.saturating_sub(1).max(1)
                } else {
                    i64::try_from(updated_ids.len()).unwrap_or(1).max(1)
                };

                let self_conv_id = state.session.self_conversation_id.clone();
                if let Some(persisted) = apply_group_metadata_update(
                    &gid,
                    GroupMetadataPatch {
                        name: None,
                        avatar: None,
                        member_count: Some(next_count),
                        member_ids: (!current_ids.is_empty()).then_some(updated_ids.as_slice()),
                        base_detail: None,
                    },
                    &mut state.groups,
                    &mut state.contacts,
                    &mut state.conversations,
                    self_conv_id.as_deref(),
                    now_ms,
                ) {
                    mark_group_metadata_dirty(out);
                    let _ = emit_persistence(persisted, out);
                }

                out.effects.push(Effect::FetchGroupDetailApi {
                    gid,
                    purpose: GroupDetailPurpose::KickFollowup { op_id, now_ms },
                });
            }
        },

        Input::GroupLeftApi {
            op_id,
            gid,
            disperse,
            result,
        } => match result {
            Err(failure) => {
                let desc = format_session_failure_localized(&failure);
                let verb = if disperse { "disperse" } else { "leave" };
                out.effects
                    .push(Effect::EngineLog(format!("{verb} group failed: {desc}")));
                let community = state.groups.roles(&gid).community;
                let text = if disperse {
                    // Official `disperseGroup` catch: the code's own text (161/164/165 in the community form).
                    match failure_code(&failure) {
                        Some(161) => community_text("Nhóm không tồn tại", community),
                        Some(164) => {
                            community_text("Bạn không còn là thành viên trong nhóm này", community)
                        }
                        Some(166) => community_text(GROUP_ADMIN_CODE_166_TEXT, community),
                        _ => community_text("Giải tán nhóm không thành công.", community),
                    }
                } else {
                    community_text("Không thể rời nhóm.", community)
                };
                show_toast(state, ToastKind::Failure, &text, out);
                complete_op(op_id, OpResult::Bool(false), false, out);
            }
            Ok(()) => {
                let clean_grid = clean_group_id(&gid);
                state.contacts.groups.retain(|g| g.id != gid);
                state.groups.details_json.remove(&clean_grid);
                state.groups.member_cache.remove(&gid);
                state.groups.cached_groups.remove(&gid);

                let (win_removed, meta_removed) = state.messages.remove_conversation_window(&gid);
                if win_removed {
                    out.dirty.insert(DirtyKey::Messages);
                }
                if meta_removed {
                    out.dirty.insert(DirtyKey::MessageMeta);
                }
                if state.typing.active.remove(&gid).is_some() {
                    out.dirty.insert(DirtyKey::Typing);
                }
                // Both maps are cleared; `||` would skip `raw_topics` when `lists` had the group.
                let removed_list = state.pins.lists.remove(&gid).is_some();
                let removed_topics = state.pins.raw_topics.remove(&gid).is_some();
                if removed_list || removed_topics {
                    out.dirty.insert(DirtyKey::Pins);
                }

                if state.conversations.open_conversation_id.as_deref() == Some(gid.as_str()) {
                    state.conversations.open_conversation_id = None;
                    if state.forward.clear_request() {
                        out.dirty.insert(DirtyKey::ForwardRequest);
                    }
                    if state.actions.message_confirm.take().is_some() {
                        out.dirty.insert(DirtyKey::MessageConfirm);
                    }
                }

                // Same local removal as `Command::RemoveLocalConversation` (U3).
                conversations::remove_local_conversation(state, &gid, out);

                if let Some(bytes) = serialize_cached_groups_json(&state.groups.cached_groups) {
                    out.effects.push(Effect::Store(StoreOp::SetPreferenceData {
                        key: "cachedGroups".to_owned(),
                        data: bytes,
                    }));
                }

                mark_group_metadata_dirty(out);
                show_toast(state, ToastKind::Success, "Đã rời nhóm", out);
                complete_op(op_id, OpResult::Bool(true), true, out);
            }
        },

        Input::GroupDetailFetched {
            gid,
            purpose,
            group_info,
        } => {
            let now_ms = match &purpose {
                GroupDetailPurpose::Refresh { now_ms, .. }
                | GroupDetailPurpose::CreateFollowup { now_ms, .. }
                | GroupDetailPurpose::InviteFollowup { now_ms, .. }
                | GroupDetailPurpose::KickFollowup { now_ms, .. }
                | GroupDetailPurpose::AdminFollowup { now_ms, .. }
                | GroupDetailPurpose::LoadMembers { now_ms, .. } => *now_ms,
            };

            let mut had_store = false;
            if let Some(info) = group_info
                && !info.is_empty()
            {
                state.groups.member_cache.remove(&gid);
                let self_conv_id = state.session.self_conversation_id.clone();
                if let Some(persisted) = merge_fetched_group_metadata(
                    &gid,
                    &info,
                    &mut state.groups,
                    &mut state.contacts,
                    &mut state.conversations,
                    self_conv_id.as_deref(),
                    now_ms,
                ) {
                    mark_group_metadata_dirty(out);
                    had_store = emit_persistence(persisted, out);
                }
            }

            match purpose {
                GroupDetailPurpose::Refresh { op_id, .. } => {
                    complete_op(op_id, OpResult::Unit, had_store, out);
                }
                GroupDetailPurpose::CreateFollowup {
                    op_id,
                    failed,
                    avatar_upload_failed,
                    ..
                } => {
                    start_contacts_sync(state, None, out);
                    state.groups.navigation_request = Some(gid.clone());
                    out.dirty.insert(DirtyKey::Groups);

                    if !failed.is_empty() && avatar_upload_failed {
                        let names: Vec<String> = failed
                            .iter()
                            .map(|uid| contact_name_for_group_notice(uid, &state.contacts))
                            .collect();
                        show_toast(
                            state,
                            ToastKind::Neutral,
                            format!("{} Chưa tải lên được ảnh đại diện.", not_added_text(&names)),
                            out,
                        );
                    } else if !failed.is_empty() {
                        let names: Vec<String> = failed
                            .iter()
                            .map(|uid| contact_name_for_group_notice(uid, &state.contacts))
                            .collect();
                        show_toast(state, ToastKind::Neutral, not_added_text(&names), out);
                    } else if avatar_upload_failed {
                        show_toast(
                            state,
                            ToastKind::Neutral,
                            "Đã tạo nhóm nhưng chưa tải lên được ảnh đại diện.",
                            out,
                        );
                    }

                    complete_op(
                        op_id,
                        OpResult::GroupCreate(GroupCreateOutcome::Created { id: gid, failed }),
                        true,
                        out,
                    );
                }
                GroupDetailPurpose::InviteFollowup {
                    op_id,
                    rejected_ordered,
                    ..
                } => {
                    if !rejected_ordered.is_empty() {
                        let names: Vec<String> = rejected_ordered
                            .iter()
                            .map(|uid| contact_name_for_group_notice(uid, &state.contacts))
                            .collect();
                        show_toast(state, ToastKind::Neutral, not_added_text(&names), out);
                    } else {
                        show_toast(
                            state,
                            ToastKind::Success,
                            "Đã thêm thành viên vào nhóm",
                            out,
                        );
                    }
                    complete_op(op_id, OpResult::Bool(true), true, out);
                }
                GroupDetailPurpose::KickFollowup { op_id, .. } => {
                    show_toast(
                        state,
                        ToastKind::Success,
                        "Đã xóa thành viên khỏi nhóm",
                        out,
                    );
                    complete_op(op_id, OpResult::Bool(true), true, out);
                }
                GroupDetailPurpose::AdminFollowup { op_id, ok_text, .. } => {
                    if !ok_text.is_empty() {
                        out.effects.push(Effect::Host(HostCall::ShowCard {
                            conv_id: Some(gid),
                            text: ok_text,
                        }));
                    }
                    complete_op(op_id, OpResult::Bool(true), had_store, out);
                }
                GroupDetailPurpose::LoadMembers { op_id, .. } => {
                    continue_load_group_members(state, &gid, op_id, had_store, out);
                }
            }
        }

        Input::GroupMemberProfilesFetched {
            op_id,
            gid,
            uids,
            purpose,
            profiles_map,
        } => {
            let mut candidates = Vec::with_capacity(uids.len() + 1);
            candidates.push(MentionCandidate::all());
            if let Some(map) = profiles_map {
                // Approved Fix (`user-decisions` item 7.3): iterate in member-list order (`uids`).
                for uid in &uids {
                    let Some(row) = map.get(uid).and_then(Value::as_object) else {
                        continue;
                    };
                    let name = crate::conversations::preferred_profile_name(row);
                    if name.is_empty() {
                        continue;
                    }
                    let avt = lossless::string(row.get("avatar").or_else(|| row.get("avt")));
                    let avatar = (!avt.is_empty() && is_valid_url_str(&avt)).then_some(avt);
                    candidates.push(MentionCandidate {
                        id: uid.clone(),
                        name,
                        avatar,
                        is_all: false,
                    });
                }
            }
            state
                .groups
                .member_cache
                .insert(gid.clone(), candidates.clone());
            out.dirty.insert(DirtyKey::Groups);

            match purpose {
                MemberProfilesPurpose::Mention { query, excluding } => {
                    let filtered = filter_mention_candidates(
                        &candidates,
                        &query,
                        &excluding,
                        &state.contacts.aliases,
                    );
                    complete_op(op_id, OpResult::MentionCandidates(filtered), false, out);
                }
                MemberProfilesPurpose::LoadMembers => {
                    let via_mention =
                        load_members_via_mention(&candidates, &state.contacts.aliases);
                    if !via_mention.is_empty() {
                        complete_op(op_id, OpResult::MentionCandidates(via_mention), false, out);
                    } else {
                        finish_load_group_members_fallback(state, &gid, op_id, false, out);
                    }
                }
            }
        }

        Input::GroupAdminApiDone {
            op_id,
            gid,
            action,
            now_ms,
            result,
        } => match result {
            Ok(()) => {
                state.groups.member_cache.remove(&gid);
                out.dirty.insert(DirtyKey::Groups);
                let community = state.groups.roles(&gid).community;
                out.effects.push(Effect::FetchGroupDetailApi {
                    purpose: GroupDetailPurpose::AdminFollowup {
                        op_id,
                        ok_text: community_text(action.ok_text(), community),
                        now_ms,
                    },
                    gid,
                });
            }
            Err(code) => {
                let code_str = code.map_or_else(|| "-".to_owned(), |c| c.to_string());
                out.effects.push(Effect::EngineLog(format!(
                    "group admin: failed code={code_str}"
                )));
                let community = state.groups.roles(&gid).community;
                out.effects.push(Effect::Host(HostCall::ShowCard {
                    text: community_text(&admin_error_text(code, action.fail_text()), community),
                    conv_id: Some(gid),
                }));
                complete_op(op_id, OpResult::Bool(false), false, out);
            }
        },

        Input::GroupPendingFetched { op_id, members } => {
            complete_op(op_id, OpResult::GroupPending(members), false, out);
        }

        Input::GroupLinkFetched {
            op_id,
            gid,
            is_mutation,
            link,
        } => {
            if is_mutation && link.is_none() {
                out.effects.push(Effect::Host(HostCall::ShowCard {
                    conv_id: Some(gid),
                    text: "Không thể thực hiện, vui lòng thử lại".to_owned(),
                }));
            }
            complete_op(op_id, OpResult::GroupLink(link), false, out);
        }

        _ => {}
    }
}

fn reduce_command(state: &mut CoreState, cmd: Command, op_id: Option<u64>, out: &mut ReduceOutput) {
    match cmd {
        Command::CreateGroup {
            name,
            members,
            avatar,
            community,
            now_ms,
        } => {
            out.effects.push(Effect::CreateGroupApi {
                op_id,
                name,
                members,
                avatar,
                community,
                now_ms,
            });
        }

        Command::RenameGroup {
            group_id,
            name,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            let clean_grid = clean_group_id(&group_id);
            let trimmed = name.trim().to_owned();
            if gid.is_empty() || clean_grid.is_empty() || clean_grid == "0" || trimmed.is_empty() {
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            }
            out.effects.push(Effect::RenameGroupApi {
                op_id,
                gid,
                name: trimmed,
                now_ms,
            });
        }

        Command::InviteGroupMembers {
            group_id,
            member_ids,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            let clean_grid = clean_group_id(&group_id);
            let my_uid = strip_user_prefix(my_profile_info(state).0);
            let clean_ids: Vec<String> = clean_group_member_ids(&member_ids)
                .into_iter()
                .filter(|id| id != &my_uid)
                .collect();
            if gid.is_empty() || clean_grid.is_empty() || clean_grid == "0" || clean_ids.is_empty()
            {
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            }
            out.effects.push(Effect::InviteGroupMembersApi {
                op_id,
                gid,
                member_ids: clean_ids,
                now_ms,
            });
        }

        Command::KickGroupMember {
            group_id,
            member_id,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            let clean_grid = clean_group_id(&group_id);
            let Some(clean_member) = clean_group_member_ids(&[member_id]).into_iter().next() else {
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            };
            if gid.is_empty() || clean_grid.is_empty() || clean_grid == "0" {
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            }
            let my_raw = my_profile_info(state).0;
            if !my_raw.is_empty() && clean_member == strip_user_prefix(my_raw) {
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            }
            out.effects.push(Effect::KickGroupMemberApi {
                op_id,
                gid,
                member_id: clean_member,
                now_ms,
            });
        }

        Command::LeaveGroup {
            group_id,
            silent,
            disperse,
        } => {
            let gid = group_conv_id(&group_id);
            let clean_grid = clean_group_id(&group_id);
            if gid.is_empty() || clean_grid.is_empty() || clean_grid == "0" {
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            }
            out.effects.push(Effect::LeaveGroupApi {
                op_id,
                gid,
                silent,
                disperse,
            });
        }

        Command::RefreshGroupMetadata { group_id, now_ms } => {
            let gid = group_conv_id(&group_id);
            let clean_grid = clean_group_id(&group_id);
            if gid.is_empty() || clean_grid.is_empty() {
                complete_op(op_id, OpResult::Unit, false, out);
                return;
            }
            out.effects.push(Effect::FetchGroupDetailApi {
                gid,
                purpose: GroupDetailPurpose::Refresh { op_id, now_ms },
            });
        }

        Command::MentionCandidates {
            group_id,
            query,
            excluding,
        } => {
            if !is_group_id(&group_id) {
                complete_op(op_id, OpResult::MentionCandidates(Vec::new()), false, out);
                return;
            }
            if let Some(cached) = state.groups.member_cache.get(&group_id) {
                let filtered =
                    filter_mention_candidates(cached, &query, &excluding, &state.contacts.aliases);
                complete_op(op_id, OpResult::MentionCandidates(filtered), false, out);
                return;
            }
            if state.groups.detail_object(&group_id).is_some() {
                let my_uid = my_profile_info(state).0.to_owned();
                let clean_ids = mention_member_fetch_ids(&group_id, &my_uid, &state.groups);
                if !clean_ids.is_empty() {
                    let fetch_ids: Vec<String> = clean_ids
                        .into_iter()
                        .take(MENTION_PROFILE_FETCH_LIMIT)
                        .collect();
                    out.effects.push(Effect::FetchGroupMemberProfilesApi {
                        op_id,
                        gid: group_id,
                        uids: fetch_ids,
                        purpose: MemberProfilesPurpose::Mention { query, excluding },
                    });
                    return;
                }
            }
            let cached = vec![MentionCandidate::all()];
            let filtered =
                filter_mention_candidates(&cached, &query, &excluding, &state.contacts.aliases);
            state.groups.member_cache.insert(group_id, cached);
            out.dirty.insert(DirtyKey::Groups);
            complete_op(op_id, OpResult::MentionCandidates(filtered), false, out);
        }

        Command::LoadGroupMembers { group_id, now_ms } => {
            let gid = group_conv_id(&group_id);
            let clean_grid = clean_group_id(&group_id);
            if gid.is_empty() {
                complete_op(op_id, OpResult::MentionCandidates(Vec::new()), false, out);
                return;
            }
            if !state.groups.details_json.contains_key(&clean_grid) {
                out.effects.push(Effect::FetchGroupDetailApi {
                    gid,
                    purpose: GroupDetailPurpose::LoadMembers { op_id, now_ms },
                });
                return;
            }
            continue_load_group_members(state, &gid, op_id, false, out);
        }

        Command::SetGroupAdmin {
            group_id,
            uid,
            admin,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::SetAdmin { uid, admin },
                now_ms,
            });
        }

        Command::ChangeGroupOwner {
            group_id,
            uid,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::ChangeOwner { uid },
                now_ms,
            });
        }

        Command::BlockGroupMember {
            group_id,
            uid,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::BlockMember { uid },
                now_ms,
            });
        }

        Command::FetchGroupPending { group_id } => {
            out.effects
                .push(Effect::FetchGroupPendingApi { op_id, group_id });
        }

        Command::ReviewGroupPending {
            group_id,
            uids,
            approve,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::ReviewPending { uids, approve },
                now_ms,
            });
        }

        Command::SetGroupSetting {
            group_id,
            key,
            on,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            // All the settings go in one call. Without the details (a member event drops them) the others are unknown and
            // would go missing from it: refuse, and fetch them for the next try.
            let Some(detail) = state.groups.detail_object(&group_id) else {
                out.effects.push(Effect::Host(HostCall::ShowCard {
                    conv_id: Some(gid.clone()),
                    text: "Không thể thực hiện, vui lòng thử lại".to_owned(),
                }));
                out.effects.push(Effect::FetchGroupDetailApi {
                    gid,
                    purpose: GroupDetailPurpose::Refresh {
                        op_id: None,
                        now_ms,
                    },
                });
                complete_op(op_id, OpResult::Bool(false), false, out);
                return;
            };
            let mut settings = detail
                .get("setting")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            settings.insert(key, Value::from(i64::from(on)));
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::UpdateSettings { settings },
                now_ms,
            });
        }

        Command::UnblockGroupMember {
            group_id,
            uid,
            now_ms,
        } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::UnblockMember { uid },
                now_ms,
            });
        }

        Command::UpgradeGroupToCommunity { group_id, now_ms } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::GroupAdminApi {
                op_id,
                gid,
                action: GroupAdminAction::UpgradeCommunity,
                now_ms,
            });
        }

        Command::FetchGroupLink { group_id } => {
            let gid = group_conv_id(&group_id);
            out.effects.push(Effect::FetchGroupLinkApi { op_id, gid });
        }

        Command::SetGroupLink { group_id, renew } => {
            let gid = group_conv_id(&group_id);
            out.effects
                .push(Effect::SetGroupLinkApi { op_id, gid, renew });
        }

        Command::HandleGroupEventNotice {
            act,
            data,
            ts,
            now_ms,
        } => {
            let had_store = handle_group_event_notice(state, &act, &data, ts, now_ms, out);
            complete_op(op_id, OpResult::Unit, had_store, out);
        }

        Command::ClearGroupNavigationRequest => {
            if state.groups.navigation_request.take().is_some() {
                out.dirty.insert(DirtyKey::Groups);
            }
            complete_op(op_id, OpResult::Unit, false, out);
        }

        Command::SeedGroups(groups) => {
            state.groups.apply_seeded_groups(*groups);
            out.dirty.insert(DirtyKey::Groups);
            out.dirty.insert(DirtyKey::CachedGroups);
            out.refresh_identity_snapshot = true;
            complete_op(op_id, OpResult::Unit, false, out);
        }

        _ => {}
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "unit tests assert invariants on synthetic fixtures"
)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::conversations::ConversationSummary;
    use crate::messages::FriendEntry;
    use crate::reduce::reduce;
    use crate::state::Profile;

    fn state_with_profile(uid: &str) -> CoreState {
        let mut s = CoreState::default();
        s.session.profile = Some(Profile {
            user_id: uid.to_owned(),
            display_name: "Me".to_owned(),
            avatar: None,
            phone: None,
        });
        s
    }

    #[test]
    fn fix_7_1_create_group_persists_even_when_getmg_returns_empty() {
        let mut state = state_with_profile("2001001");
        let root = json!({
            "error_code": 0,
            "data": { "groupId": "500999" }
        })
        .as_object()
        .cloned()
        .unwrap();

        let out = reduce(
            &mut state,
            Input::GroupCreatedApi {
                op_id: Some(1),
                name: "   ".to_owned(),
                members: vec!["3001001".to_owned()],
                avatar: None,
                community: false,
                now_ms: 1_700_000_000_000,
                result: Ok(root),
            },
        );
        // Persisted immediately to SQLite (cachedGroups + conversation row)
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::Store(StoreOp::SetPreferenceData { key, .. }) if key == "cachedGroups"
        )));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::Store(StoreOp::SaveConversations(rows)) if rows.iter().any(|r| r.id == "g500999" && r.name == "Nhóm")
        )));

        // Follow-up getmg-v2 returns empty -> group stays persisted and navigation_request is set
        let followup_out = reduce(
            &mut state,
            Input::GroupDetailFetched {
                gid: "g500999".to_owned(),
                purpose: GroupDetailPurpose::CreateFollowup {
                    op_id: Some(1),
                    failed: Vec::new(),
                    avatar_upload_failed: false,
                    now_ms: 1_700_000_000_000,
                },
                group_info: None,
            },
        );
        assert_eq!(state.groups.navigation_request.as_deref(), Some("g500999"));
        assert!(state.groups.cached_groups.contains_key("g500999"));
        assert!(followup_out.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 1,
                result: OpResult::GroupCreate(GroupCreateOutcome::Created { id, .. }),
                after_store: true,
            } if id == "g500999"
        )));
    }

    #[test]
    fn fix_7_2_invite_rejected_notice_uses_invite_order() {
        let mut state = state_with_profile("2001001");
        for (id, name) in [
            ("3001001", "Dũng"),
            ("3001002", "An"),
            ("3001003", "Chi"),
            ("3001004", "Bình"),
            ("3001005", "Giang"),
        ] {
            state.contacts.friends.push(FriendEntry {
                id: id.to_owned(),
                name: name.to_owned(),
                zalo_name: name.to_owned(),
                avatar: None,
                last_active_ms: None,
                online: false,
                section: String::new(),
                sort_key: String::new(),
            });
        }
        let root = json!({
            "error_code": 0,
            "data": {
                // Response order differs from invite order and repeats an id; 3001005 was not
                // invited and must still be listed (after the invited ones).
                "errorMem": ["3001005", "3001004", "3001001", "3001004", "3001003"]
            }
        })
        .as_object()
        .cloned()
        .unwrap();

        let out = reduce(
            &mut state,
            Input::GroupMembersInvitedApi {
                op_id: Some(2),
                gid: "g500501".to_owned(),
                clean_ids: vec![
                    "3001001".to_owned(),
                    "3001002".to_owned(),
                    "3001003".to_owned(),
                    "3001004".to_owned(),
                    "3001099".to_owned(),
                ],
                now_ms: 1_700_000_000_000,
                result: Ok(root),
            },
        );
        let purpose = out
            .effects
            .into_iter()
            .find_map(|e| match e {
                Effect::FetchGroupDetailApi { purpose, .. } => Some(purpose),
                _ => None,
            })
            .unwrap();
        let _ = reduce(
            &mut state,
            Input::GroupDetailFetched {
                gid: "g500501".to_owned(),
                purpose,
                group_info: None,
            },
        );
        let toast = state.conversations.ui.toast.as_ref().unwrap();
        assert_eq!(
            toast.text,
            "Chưa thêm được Dũng, Chi, Bình và 1 người khác vào nhóm."
        );
        assert_eq!(
            rejected_in_invite_order(
                &[
                    "3001001".to_owned(),
                    "3001003".to_owned(),
                    "3001004".to_owned()
                ],
                &[
                    "3001005".to_owned(),
                    "3001004".to_owned(),
                    "3001001".to_owned(),
                    "3001003".to_owned()
                ],
            ),
            vec!["3001001", "3001003", "3001004", "3001005"]
        );
    }

    #[test]
    fn fix_7_3_mention_candidates_preserve_order_and_exclude_normalized_self() {
        let mut state = state_with_profile("u2001001_0");
        state.groups.details_json.insert(
            "500777".to_owned(),
            json!({
                "groupId": "500777",
                "memVerList": [
                    "3001003_0",
                    "2001001_0",
                    "3001001_0",
                    "u3001003_1",
                    "3001002_0"
                ]
            })
            .to_string(),
        );

        let ids = mention_member_fetch_ids("g500777", "u2001001_0", &state.groups);
        assert_eq!(ids, vec!["3001003", "3001001", "3001002"]);

        let profiles_map = json!({
            "3001001": { "displayName": "An" },
            "3001002": { "displayName": "Bình" },
            "3001003": { "displayName": "Chi" },
        })
        .as_object()
        .cloned()
        .unwrap();

        let _ = reduce(
            &mut state,
            Input::GroupMemberProfilesFetched {
                op_id: Some(3),
                gid: "g500777".to_owned(),
                uids: ids,
                purpose: MemberProfilesPurpose::Mention {
                    query: String::new(),
                    excluding: Vec::new(),
                },
                profiles_map: Some(profiles_map),
            },
        );
        let cached = state.groups.member_cache.get("g500777").unwrap();
        let cached_ids: Vec<&str> = cached.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(cached_ids, vec!["-1", "3001003", "3001001", "3001002"]);
    }

    #[test]
    fn member_act_notice_drops_group_caches_without_dirtying_contacts() {
        let mut state = state_with_profile("2001001");
        state.groups.details_json.insert(
            "500883".to_owned(),
            json!({ "groupId": "500883" }).to_string(),
        );
        state
            .groups
            .member_cache
            .insert("g500883".to_owned(), vec![MentionCandidate::all()]);
        let contacts_before = state.contacts.clone();
        let data = json!({
            "groupId": "500883",
            "sourceId": "3001001",
            "updateMembers": [{ "id": "3001001", "dName": "An" }]
        })
        .as_object()
        .cloned()
        .unwrap();
        let mut out = ReduceOutput::default();
        assert!(handle_group_event_notice(
            &mut state,
            "join",
            &data,
            1_700_000_000,
            1_700_000_999_000,
            &mut out,
        ));
        assert!(!state.groups.details_json.contains_key("500883"));
        assert!(!state.groups.member_cache.contains_key("g500883"));
        assert!(out.dirty.contains(&DirtyKey::Groups));
        assert!(!out.dirty.contains(&DirtyKey::Contacts));
        assert_eq!(state.contacts, contacts_before);
    }

    #[test]
    fn leave_group_clears_board_list_and_raw_topics() {
        let mut state = state_with_profile("2001001");
        state
            .pins
            .lists
            .insert("g500881".to_owned(), Default::default());
        state
            .pins
            .raw_topics
            .insert("g500881".to_owned(), Default::default());
        state
            .pins
            .raw_topics
            .insert("g500882".to_owned(), Default::default());
        let out = reduce(
            &mut state,
            Input::GroupLeftApi {
                op_id: Some(5),
                gid: "g500881".to_owned(),
                disperse: false,
                result: Ok(()),
            },
        );
        assert!(!state.pins.lists.contains_key("g500881"));
        assert!(!state.pins.raw_topics.contains_key("g500881"));
        assert!(state.pins.raw_topics.contains_key("g500882"));
        assert!(out.dirty.contains(&DirtyKey::Pins));
    }

    #[test]
    fn disperse_group_calls_disperse_and_reports_its_own_failure() {
        let mut state = state_with_profile("2001001");
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 7,
                cmd: Command::LeaveGroup {
                    group_id: "500881".to_owned(),
                    silent: false,
                    disperse: true,
                },
            },
        );
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::LeaveGroupApi { gid, disperse: true, .. } if gid == "g500881"
        )));
        let out = reduce(
            &mut state,
            Input::GroupLeftApi {
                op_id: Some(7),
                gid: "g500881".to_owned(),
                disperse: true,
                result: Err(crate::input::SessionFailure::Cancelled),
            },
        );
        assert!(out.effects.iter().any(
            |e| matches!(e, Effect::EngineLog(line) if line.starts_with("disperse group failed"))
        ));
    }

    #[test]
    fn a_setting_is_never_sent_without_the_others() {
        let mut state = state_with_profile("2001001");
        let set = |state: &mut CoreState, op_id| {
            reduce(
                state,
                Input::OpRequest {
                    op_id,
                    cmd: Command::SetGroupSetting {
                        group_id: "g500893".to_owned(),
                        key: "joinAppr".to_owned(),
                        on: true,
                        now_ms: 1_700_000_000_000,
                    },
                },
            )
            .effects
        };
        let out = set(&mut state, 1);
        assert!(
            out.iter()
                .any(|e| matches!(e, Effect::FetchGroupDetailApi { .. }))
        );
        assert!(
            !out.iter()
                .any(|e| matches!(e, Effect::GroupAdminApi { .. }))
        );

        state.groups.details_json.insert(
            "500893".to_owned(),
            json!({ "groupId": "500893", "setting": { "lockSendMsg": 1 } }).to_string(),
        );
        assert!(set(&mut state, 2).iter().any(|e| matches!(
            e,
            Effect::GroupAdminApi { action: GroupAdminAction::UpdateSettings { settings }, .. }
                if settings.len() == 2
        )));
    }

    fn saved_message_ids(out: &ReduceOutput) -> Vec<String> {
        out.effects
            .iter()
            .filter_map(|e| match e {
                Effect::Store(StoreOp::SaveMessages { rows, .. }) => Some(rows),
                _ => None,
            })
            .flatten()
            .map(|r| r.id.clone())
            .collect()
    }

    #[test]
    fn live_group_notice_without_ts_uses_arrival_time() {
        let mut state = state_with_profile("2001001");
        state.transport.ws_gen = 4;
        state.transport.ws_phase = crate::state::WsPhase::Running;
        let payload = json!({
            "data": {
                "controls": [
                    { "act_type": "group", "content": { "act": "join", "data": {
                        "groupId": "500880",
                        "sourceId": "3001001",
                        "updateMembers": [{ "id": "3001001", "dName": "An" }]
                    } } }
                ]
            }
        })
        .as_object()
        .cloned()
        .unwrap();
        let ws = |state: &mut CoreState, secs: i64| {
            let out = reduce(
                state,
                Input::WsEvent {
                    ws_gen: 4,
                    cmd: 601,
                    payload: payload.clone(),
                    now_unix_secs: secs,
                },
            );
            saved_message_ids(&out)
        };

        assert_eq!(
            ws(&mut state, 1_700_000_123),
            vec!["gevt-500880-join-1700000123000-3001001"]
        );
        let row = state.messages.windows["g500880"]
            .iter()
            .find(|m| m.id.starts_with("gevt-500880-join-"))
            .unwrap();
        assert_eq!(row.date_ms, 1_700_000_123_000);
        // A later notice of the same shape is a new event, not a duplicate of the first.
        assert_eq!(
            ws(&mut state, 1_700_000_456),
            vec!["gevt-500880-join-1700000456000-3001001"]
        );
    }

    fn notice(state: &mut CoreState, act: &str, data: serde_json::Value, ts: i64) -> ReduceOutput {
        let mut out = ReduceOutput::default();
        let data = data.as_object().unwrap();
        handle_group_event_notice(state, act, data, ts, ts, &mut out);
        out
    }

    fn row<'a>(state: &'a CoreState, id: &str) -> Option<&'a ConversationSummary> {
        state
            .conversations
            .conversations
            .iter()
            .find(|c| c.id == id)
    }

    fn my_exit(gid: &str) -> serde_json::Value {
        json!({ "groupId": gid, "sourceId": "2001001",
            "updateMembers": [{ "id": "2001001", "dName": "Me" }] })
    }

    fn state_in_group(gid: &str) -> CoreState {
        let mut state = state_with_profile("2001001");
        state.conversations.conversations.push(ConversationSummary {
            id: gid.to_owned(),
            is_group: true,
            name: "test".to_owned(),
            avatar: None,
            pinned: false,
            members: 3,
            unread: 0,
            preview: None,
        });
        state
    }

    #[test]
    fn exit_event_after_leaving_from_olaz_does_not_bring_the_chat_back() {
        let mut state = state_in_group("g500890");
        reduce(
            &mut state,
            Input::GroupLeftApi {
                op_id: Some(5),
                gid: "g500890".to_owned(),
                disperse: false,
                result: Ok(()),
            },
        );
        let out = notice(&mut state, "leave", my_exit("500890"), 1_700_000_000_000);
        assert!(row(&state, "g500890").is_none());
        assert!(!state.messages.windows.contains_key("g500890"));
        assert!(out.effects.is_empty());
    }

    #[test]
    fn exit_from_elsewhere_keeps_the_chat_and_its_name() {
        for act in ["leave", "remove_member", "block_member"] {
            let mut state = state_in_group("g500890");
            let out = notice(&mut state, act, my_exit("500890"), 1_700_000_000_000);
            assert_eq!(row(&state, "g500890").unwrap().name, "test");
            assert_eq!(saved_message_ids(&out).len(), 1);
            assert!(
                !out.effects
                    .iter()
                    .any(|e| matches!(e, Effect::Store(StoreOp::DeleteConversation { .. })))
            );

            // The next contacts sync no longer lists the group.
            let CoreState {
                conversations,
                contacts,
                groups,
                ..
            } = &mut state;
            conversations.ensure_known_contacts(contacts, groups, None);
            assert_eq!(row(&state, "g500890").unwrap().name, "test");
        }
    }

    #[test]
    fn own_join_of_an_unknown_group_fetches_its_name() {
        let mut state = state_with_profile("2001001");
        // Creating a group on the phone: no info line, the row comes from the fetched details.
        let data = json!({ "groupId": "500891", "sourceId": "2001001", "creatorId": "2001001",
            "updateMembers": [{ "id": "2001001", "dName": "Me" }] });
        let out = notice(&mut state, "join", data.clone(), 1_700_000_000_000);
        let Some(Effect::FetchGroupDetailApi { gid, purpose }) = out.effects.first().cloned()
        else {
            panic!("no fetch");
        };
        reduce(
            &mut state,
            Input::GroupDetailFetched {
                gid,
                purpose,
                group_info: json!({ "groupId": "500891", "name": "test", "totalMember": 3 })
                    .as_object()
                    .cloned(),
            },
        );
        assert_eq!(row(&state, "g500891").unwrap().name, "test");
        // Known now: no second fetch.
        let out = notice(&mut state, "join", data, 1_700_000_001_000);
        assert!(out.effects.is_empty());
    }

    #[test]
    fn new_link_event_moves_the_group_up() {
        let mut state = state_with_profile("2001001");
        let data = json!({ "groupId": "500892", "sourceId": "2001001",
            "info": { "group_link": "https://zalo.me/g/abc" } });
        notice(&mut state, "new_link", data, 1_700_000_000_000);
        let preview = row(&state, "g500892").unwrap().preview.clone().unwrap();
        assert_eq!(
            preview.text,
            "Link mời tham gia nhóm: https://zalo.me/g/abc"
        );
        assert_eq!(preview.date_ms, Some(1_700_000_000_000));
    }

    fn mention_result(out: &ReduceOutput, op: u64) -> Vec<MentionCandidate> {
        out.effects
            .iter()
            .find_map(|e| match e {
                Effect::CompleteOp {
                    op_id,
                    result: OpResult::MentionCandidates(list),
                    ..
                } if *op_id == op => Some(list.clone()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn load_group_members_resolves_live_aliases_on_both_mention_paths() {
        let mut state = state_with_profile("2001001");
        state.groups.details_json.insert(
            "500779".to_owned(),
            json!({ "groupId": "500779", "memVerList": ["3001001_0", "3001002_0"] }).to_string(),
        );
        state
            .contacts
            .aliases
            .insert("3001001".to_owned(), "Anh Minh Dự Án".to_owned());
        let load = |state: &mut CoreState, op_id: u64| {
            reduce(
                state,
                Input::OpRequest {
                    op_id,
                    cmd: Command::LoadGroupMembers {
                        group_id: "g500779".to_owned(),
                        now_ms: 1_700_000_000_000,
                    },
                },
            )
        };

        // No member cache yet: profiles are fetched first (LoadMembers purpose).
        let out = load(&mut state, 1);
        let uids = out
            .effects
            .iter()
            .find_map(|e| match e {
                Effect::FetchGroupMemberProfilesApi {
                    uids,
                    purpose: MemberProfilesPurpose::LoadMembers,
                    ..
                } => Some(uids.clone()),
                _ => None,
            })
            .unwrap();
        let out = reduce(
            &mut state,
            Input::GroupMemberProfilesFetched {
                op_id: Some(1),
                gid: "g500779".to_owned(),
                uids,
                purpose: MemberProfilesPurpose::LoadMembers,
                profiles_map: json!({
                    "3001001": { "displayName": "Minh An Zalo" },
                    "3001002": { "displayName": "Bình" },
                })
                .as_object()
                .cloned(),
            },
        );
        let names: Vec<String> = mention_result(&out, 1)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, vec!["Anh Minh Dự Án", "Bình"]);
        assert_eq!(state.groups.member_cache["g500779"][1].name, "Minh An Zalo");

        // Cached path, after the alias changes.
        state
            .contacts
            .aliases
            .insert("3001002".to_owned(), "Bình Kế Toán".to_owned());
        let names: Vec<String> = mention_result(&load(&mut state, 2), 2)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, vec!["Anh Minh Dự Án", "Bình Kế Toán"]);
    }

    #[test]
    fn mention_candidates_resolve_live_aliases_for_names_and_query() {
        let mut state = state_with_profile("2001001");
        state.groups.member_cache.insert(
            "g500778".to_owned(),
            vec![
                MentionCandidate::all(),
                MentionCandidate {
                    id: "3001001".to_owned(),
                    name: "Minh An Zalo".to_owned(),
                    avatar: None,
                    is_all: false,
                },
                MentionCandidate {
                    id: "3001002".to_owned(),
                    name: "Bình".to_owned(),
                    avatar: None,
                    is_all: false,
                },
            ],
        );
        let ask = |state: &mut CoreState, op_id: u64, query: &str| {
            let out = reduce(
                state,
                Input::OpRequest {
                    op_id,
                    cmd: Command::MentionCandidates {
                        group_id: "g500778".to_owned(),
                        query: query.to_owned(),
                        excluding: Vec::new(),
                    },
                },
            );
            mention_result(&out, op_id)
        };

        let before = ask(&mut state, 1, "");
        assert_eq!(before[1].name, "Minh An Zalo");

        // Alias keyed by the normalized UID; `@All` keeps its name even if "-1" had an alias.
        state
            .contacts
            .aliases
            .insert("3001001".to_owned(), "Anh Minh Dự Án".to_owned());
        state
            .contacts
            .aliases
            .insert("-1".to_owned(), "Không đổi".to_owned());
        let after = ask(&mut state, 2, "");
        let names: Vec<&str> = after.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["All", "Anh Minh Dự Án", "Bình"]);
        let by_alias = ask(&mut state, 3, "du an");
        assert_eq!(
            by_alias.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["3001001"]
        );
        // The cache keeps the server name; removing the alias (empty) reverts at once.
        assert_eq!(state.groups.member_cache["g500778"][1].name, "Minh An Zalo");
        state
            .contacts
            .aliases
            .insert("3001001".to_owned(), String::new());
        let reverted = ask(&mut state, 4, "");
        assert_eq!(reverted[1].name, "Minh An Zalo");
    }
}
