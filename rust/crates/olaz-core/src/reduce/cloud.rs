//! Pure reducer for the zCloud domain (U11).

use std::collections::{BTreeMap, BTreeSet};

use olaz_store::{StoredCloudConversationSummary, StoredCloudMediaItem};
use olaz_wire::{ChatMessage, Kind, ParsedWireEvent};
use serde_json::{Map, Value};

use crate::changes::DirtyKey;
use crate::cloud::{
    CLOUD_BACKFILL_PREF_PREFIX, CLOUD_FETCH_FAILED_ERROR, CLOUD_LOCAL_READ_ERROR,
    CLOUD_NOT_FOUND_ERROR, CLOUD_OFFLOAD_UNSUPPORTED_ERROR, CloudActionResult, CloudBackfillPhase,
    CloudBackfillProgress, CloudBackfillRun, CloudFetch, CloudFile, CloudItem, CloudItemKind,
    CloudPage, CloudServerSnapshot, ESTIMATED_PHOTO_BYTES, ESTIMATED_VIDEO_BYTES,
    ESTIMATED_VOICE_BYTES, FileResolutionOutcome, MediaResolutionOutcome, PendingCloudDelete,
    PendingCloudFetchStage, PendingCloudList, apply_cloud_snapshot, cloud_item_from_message,
    cloud_item_from_stored, collect_list_memory_media_ids, collect_memory_media_ids,
    message_cloud_kind, path_extension, resolve_cloud_conversation_meta, sort_cloud_items,
    split_cloud_key,
};
use crate::effect::{Effect, HistoryFetchPurpose, HostCall, OpResult, StoreOp};
use crate::input::{Command, Input};
use crate::messages::{parse_batch_events, server_msg_id, to_db_stored};
use crate::reduce::ReduceOutput;
use crate::reduce::messages::{Pass2Options, emit_pass2_events, page_paging};
use crate::state::CoreState;

/// Pure entry point for all zCloud commands and async completion inputs.
pub fn reduce_cloud(state: &mut CoreState, input: Input, out: &mut ReduceOutput) {
    match input {
        Input::Command(cmd) => reduce_command(state, cmd, None, out),
        Input::OpRequest { op_id, cmd } => reduce_command(state, cmd, Some(op_id), out),
        Input::CloudRefreshLoaded {
            op_id,
            server_snapshot,
            sql_summaries,
            existing_ids_by_conv,
        } => {
            handle_cloud_refresh_loaded(
                state,
                op_id,
                server_snapshot.as_ref(),
                &sql_summaries,
                &existing_ids_by_conv,
                out,
            );
        }
        Input::CloudListStoreDone {
            op_id,
            store_present,
            existing_ids_by_conv,
            sql_items,
            sql_has_more,
            sql_error,
        } => {
            handle_cloud_list_store_done(
                state,
                CloudListStoreInput {
                    op_id,
                    store_present,
                    existing_ids_by_conv: &existing_ids_by_conv,
                    sql_items: &sql_items,
                    sql_has_more,
                    sql_error,
                },
                out,
            );
        }
        Input::CloudLookupMessageDone { op_id, message } => {
            handle_cloud_lookup_message_done(state, op_id, message.map(|m| *m), out);
        }
        Input::CloudResolveMediaDone {
            op_id,
            outcome,
            file_size,
        } => {
            handle_cloud_resolve_media_done(state, op_id, outcome, file_size, out);
        }
        Input::CloudResolveFileDone {
            op_id,
            outcome,
            file_size,
        } => {
            handle_cloud_resolve_file_done(state, op_id, outcome, file_size, out);
        }
        Input::CloudDeleteMessageApiDone { op_id, error } => {
            handle_cloud_delete_api_done(state, op_id, error, out);
        }
        Input::CloudRemoteDeleteDone { op_id } => {
            on_cloud_remote_delete_done(state, op_id, out);
        }
        Input::CloudBackfillProgressLoaded { run_gen, value } => {
            handle_backfill_progress_loaded(state, run_gen, value.as_deref(), out);
        }
        Input::CloudBackfillPageFetched {
            run_gen,
            conv_id,
            page,
        } => handle_backfill_page(state, run_gen, &conv_id, page, out),
        _ => {}
    }
}

fn reduce_command(state: &mut CoreState, cmd: Command, op_id: Option<u64>, out: &mut ReduceOutput) {
    match cmd {
        Command::RefreshCloud => {
            let media_ids_by_conv = collect_memory_media_ids(state);
            out.effects.push(Effect::RefreshCloudData {
                op_id,
                media_ids_by_conv,
                skip_api_if_no_store: true,
            });
        }
        Command::StartCloudBackfill => start_backfill(state, out),
        Command::CloudList {
            conv_id,
            kind,
            sort_by_size,
            ascending,
            offset,
            limit,
        } => {
            let Some(op_id) = op_id else {
                return;
            };
            let safe_offset = offset.max(0);
            let safe_limit = limit.max(1);
            let kind_tags: Vec<String> = match kind {
                Some(k) => vec![k.as_str().to_owned()],
                None => ["photo", "video", "file", "voice"]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
            };
            let excluding_self = if conv_id.is_none() {
                state.session.self_conversation_id.clone()
            } else {
                None
            };
            let memory_media = collect_list_memory_media_ids(
                state,
                conv_id.as_deref(),
                excluding_self.as_deref(),
                kind,
            );
            state.cloud.pending_lists.insert(
                op_id,
                PendingCloudList {
                    conv_id: conv_id.clone(),
                    excluding_self: excluding_self.clone(),
                    kind,
                    sort_by_size,
                    ascending,
                    safe_offset,
                    safe_limit,
                },
            );
            out.effects.push(Effect::CloudListStore {
                op_id,
                conv_id,
                excluding_self,
                kind_tags,
                sort_by_size,
                ascending,
                offset: safe_offset,
                limit: safe_limit,
                memory_media,
            });
        }
        Command::CloudThumbnail { key } => {
            let Some(op_id) = op_id else {
                return;
            };
            let parts = split_cloud_key(&key);
            let (Some(cid), Some(mid)) = (parts.first(), parts.get(1)) else {
                out.effects.push(Effect::CompleteOp {
                    op_id,
                    result: OpResult::MediaResolution(MediaResolutionOutcome::Unavailable),
                    after_store: false,
                });
                return;
            };
            let kind = if parts.get(2).copied() == Some("video") {
                "videoThumb"
            } else {
                "photo"
            };
            state.cloud.pending_thumbnails.insert(op_id);
            out.effects.push(Effect::Host(HostCall::CloudResolveMedia {
                op_id,
                conv_id: (*cid).to_owned(),
                msg_id: (*mid).to_owned(),
                kind: kind.to_owned(),
            }));
        }
        Command::CloudFetch { key } => {
            let Some(op_id) = op_id else {
                return;
            };
            let parts = split_cloud_key(&key);
            let (Some(cid), Some(mid)) = (parts.first(), parts.get(1)) else {
                out.effects.push(Effect::CompleteOp {
                    op_id,
                    result: OpResult::CloudFetch(CloudFetch::Failed(
                        CLOUD_NOT_FOUND_ERROR.to_owned(),
                    )),
                    after_store: false,
                });
                return;
            };
            let cid = (*cid).to_owned();
            let mid = (*mid).to_owned();
            if let Some(msg) = find_message_in_conv(state, &cid, &mid).cloned() {
                start_fetch_with_message(state, op_id, &cid, &mid, &msg, out);
                return;
            }
            if !cid.is_empty() {
                state.cloud.pending_fetches.insert(
                    op_id,
                    PendingCloudFetchStage::LookingUp {
                        conv_id: cid.clone(),
                        msg_id: mid.clone(),
                    },
                );
                out.effects.push(Effect::CloudLookupMessage {
                    op_id,
                    conv_id: cid,
                    msg_id: mid,
                });
                return;
            }
            if let Some(msg) = find_message_across_windows(state, &mid).cloned() {
                start_fetch_with_message(state, op_id, &cid, &mid, &msg, out);
            } else {
                out.effects.push(Effect::CompleteOp {
                    op_id,
                    result: OpResult::CloudFetch(CloudFetch::Failed(
                        CLOUD_NOT_FOUND_ERROR.to_owned(),
                    )),
                    after_store: false,
                });
            }
        }
        Command::CloudDelete { keys } => {
            let Some(op_id) = op_id else {
                return;
            };
            state.cloud.pending_deletes.insert(
                op_id,
                PendingCloudDelete {
                    original_keys: keys,
                    index: 0,
                    current_conv_id: String::new(),
                    current_msg_id: String::new(),
                    current_cli_msg_id: String::new(),
                    deleted: Vec::new(),
                    first_error: None,
                },
            );
            advance_cloud_delete(state, op_id, out);
        }
        Command::CloudSetOffload { enabled: _ } => {
            let mut next = state.cloud.snapshot.clone();
            next.settings.offload_enabled = false;
            next.settings.offload_available = false;
            if next != state.cloud.snapshot {
                state.cloud.snapshot = next;
                out.dirty.insert(DirtyKey::Cloud);
            }
            if let Some(op_id) = op_id {
                out.effects.push(Effect::CompleteOp {
                    op_id,
                    result: OpResult::CloudAction(CloudActionResult {
                        ok: false,
                        deleted: Vec::new(),
                        failed: Vec::new(),
                        error: Some(CLOUD_OFFLOAD_UNSUPPORTED_ERROR.to_owned()),
                    }),
                    after_store: false,
                });
            }
        }
        Command::ResetCloud => {
            state.cloud.stop_backfill();
            if state.cloud.reset_snapshot() {
                out.dirty.insert(DirtyKey::Cloud);
            }
            out.effects.push(Effect::ClearCloudViewerKey);
            if let Some(op_id) = op_id {
                out.effects.push(Effect::CompleteOp {
                    op_id,
                    result: OpResult::Unit,
                    after_store: false,
                });
            }
        }
        _ => {}
    }
}

fn find_message_in_conv<'a>(
    state: &'a CoreState,
    conv_id: &str,
    msg_id: &str,
) -> Option<&'a ChatMessage> {
    state
        .messages
        .windows
        .get(conv_id)
        .and_then(|list| list.iter().find(|m| m.id == msg_id))
}

fn find_message_across_windows<'a>(state: &'a CoreState, msg_id: &str) -> Option<&'a ChatMessage> {
    state
        .messages
        .windows
        .values()
        .find_map(|list| list.iter().find(|m| m.id == msg_id))
}

fn handle_cloud_refresh_loaded(
    state: &mut CoreState,
    op_id: Option<u64>,
    server_snapshot: Option<&CloudServerSnapshot>,
    sql_summaries: &[StoredCloudConversationSummary],
    existing_ids_by_conv: &BTreeMap<String, BTreeSet<String>>,
    out: &mut ReduceOutput,
) {
    if apply_cloud_snapshot(state, sql_summaries, existing_ids_by_conv, server_snapshot) {
        out.dirty.insert(DirtyKey::Cloud);
    }
    if let Some(op_id) = op_id {
        if let Some(del) = state.cloud.pending_deletes.remove(&op_id) {
            let deleted_set: BTreeSet<&str> = del.deleted.iter().map(String::as_str).collect();
            let failed: Vec<String> = del
                .original_keys
                .into_iter()
                .filter(|k| !deleted_set.contains(k.as_str()))
                .collect();
            out.effects.push(Effect::CompleteOp {
                op_id,
                result: OpResult::CloudAction(CloudActionResult {
                    ok: !del.deleted.is_empty(),
                    deleted: del.deleted,
                    failed,
                    error: del.first_error,
                }),
                after_store: false,
            });
        } else {
            out.effects.push(Effect::CompleteOp {
                op_id,
                result: OpResult::Unit,
                after_store: false,
            });
        }
    }
}

struct CloudListStoreInput<'a> {
    op_id: u64,
    store_present: bool,
    existing_ids_by_conv: &'a BTreeMap<String, BTreeSet<String>>,
    sql_items: &'a [StoredCloudMediaItem],
    sql_has_more: bool,
    sql_error: bool,
}

fn handle_cloud_list_store_done(
    state: &mut CoreState,
    input: CloudListStoreInput<'_>,
    out: &mut ReduceOutput,
) {
    let op_id = input.op_id;
    let store_present = input.store_present;
    let existing_ids_by_conv = input.existing_ids_by_conv;
    let sql_items = input.sql_items;
    let sql_has_more = input.sql_has_more;
    let sql_error = input.sql_error;
    let Some(req) = state.cloud.pending_lists.remove(&op_id) else {
        return;
    };

    let mut unsynced_items: Vec<CloudItem> = Vec::new();
    let convs: Vec<String> = match &req.conv_id {
        Some(cid) => vec![cid.clone()],
        None => state
            .messages
            .windows
            .keys()
            .filter(|cid| req.excluding_self.as_deref() != Some(cid.as_str()))
            .cloned()
            .collect(),
    };
    for cid in convs {
        let Some(list) = state.messages.windows.get(&cid) else {
            continue;
        };
        if list.is_empty() {
            continue;
        }
        let has_media = list.iter().any(|m| message_cloud_kind(m).is_some());
        if !has_media {
            continue;
        }
        let persisted = existing_ids_by_conv.get(&cid);
        let (conv_name, _, _) = resolve_cloud_conversation_meta(state, &cid, "", "", None);
        for msg in list {
            if persisted.is_some_and(|set| set.contains(&msg.id)) {
                continue;
            }
            let Some(item) = cloud_item_from_message(msg, &cid, &conv_name) else {
                continue;
            };
            if req.kind.is_some_and(|k| k != item.kind) {
                continue;
            }
            unsynced_items.push(item);
        }
    }

    let safe_offset = usize::try_from(req.safe_offset).unwrap_or(0);
    let safe_limit = usize::try_from(req.safe_limit).unwrap_or(1);

    let page = if store_present {
        if unsynced_items.is_empty() {
            if sql_error {
                CloudPage {
                    items: Vec::new(),
                    has_more: false,
                    error: Some(CLOUD_LOCAL_READ_ERROR.to_owned()),
                }
            } else {
                let mapped: Vec<CloudItem> = sql_items
                    .iter()
                    .filter_map(|row| cloud_item_from_stored(state, row))
                    .collect();
                CloudPage {
                    items: mapped,
                    has_more: sql_has_more,
                    error: None,
                }
            }
        } else {
            let mut merged: Vec<CloudItem> = sql_items
                .iter()
                .filter_map(|row| cloud_item_from_stored(state, row))
                .collect();
            let mut seen_ids: BTreeSet<String> = merged.iter().map(|i| i.id.clone()).collect();
            for item in unsynced_items {
                if seen_ids.insert(item.id.clone()) {
                    merged.push(item);
                }
            }
            sort_cloud_items(&mut merged, req.sort_by_size, req.ascending);
            let total = merged.len();
            let sliced: Vec<CloudItem> = merged
                .into_iter()
                .skip(safe_offset)
                .take(safe_limit)
                .collect();
            let has_more = sql_has_more || safe_offset.saturating_add(sliced.len()) < total;
            CloudPage {
                items: sliced,
                has_more,
                error: None,
            }
        }
    } else {
        sort_cloud_items(&mut unsynced_items, req.sort_by_size, req.ascending);
        let total = unsynced_items.len();
        let sliced: Vec<CloudItem> = unsynced_items
            .into_iter()
            .skip(safe_offset)
            .take(safe_limit)
            .collect();
        let has_more = safe_offset.saturating_add(sliced.len()) < total;
        CloudPage {
            items: sliced,
            has_more,
            error: None,
        }
    };

    out.effects.push(Effect::CompleteOp {
        op_id,
        result: OpResult::CloudPage(page),
        after_store: false,
    });
}

fn start_fetch_with_message(
    state: &mut CoreState,
    op_id: u64,
    cid: &str,
    mid: &str,
    msg: &ChatMessage,
    out: &mut ReduceOutput,
) {
    match &msg.kind {
        Kind::Photo { .. } => {
            state.cloud.pending_fetches.insert(
                op_id,
                PendingCloudFetchStage::Resolving {
                    kind: CloudItemKind::Photo,
                    title: msg.text.clone(),
                    date_ms: Some(msg.date_ms),
                    fallback_size: ESTIMATED_PHOTO_BYTES,
                },
            );
            out.effects.push(Effect::Host(HostCall::CloudResolveMedia {
                op_id,
                conv_id: cid.to_owned(),
                msg_id: mid.to_owned(),
                kind: "photo".to_owned(),
            }));
        }
        Kind::Video { .. } => {
            state.cloud.pending_fetches.insert(
                op_id,
                PendingCloudFetchStage::Resolving {
                    kind: CloudItemKind::Video,
                    title: msg.text.clone(),
                    date_ms: Some(msg.date_ms),
                    fallback_size: ESTIMATED_VIDEO_BYTES,
                },
            );
            out.effects.push(Effect::Host(HostCall::CloudResolveMedia {
                op_id,
                conv_id: cid.to_owned(),
                msg_id: mid.to_owned(),
                kind: "video".to_owned(),
            }));
        }
        Kind::Voice { url, .. } => {
            state.cloud.pending_fetches.insert(
                op_id,
                PendingCloudFetchStage::Resolving {
                    kind: CloudItemKind::Voice,
                    title: msg.text.clone(),
                    date_ms: Some(msg.date_ms),
                    fallback_size: ESTIMATED_VOICE_BYTES,
                },
            );
            out.effects.push(Effect::Host(HostCall::CloudResolveFile {
                op_id,
                conv_id: cid.to_owned(),
                msg_id: mid.to_owned(),
                name: "Tin nhắn thoại.m4a".to_owned(),
                url: url.clone(),
            }));
        }
        Kind::File { name, size, url } => {
            state.cloud.pending_fetches.insert(
                op_id,
                PendingCloudFetchStage::Resolving {
                    kind: CloudItemKind::File,
                    title: name.clone(),
                    date_ms: Some(msg.date_ms),
                    fallback_size: (*size).max(0),
                },
            );
            out.effects.push(Effect::Host(HostCall::CloudResolveFile {
                op_id,
                conv_id: cid.to_owned(),
                msg_id: mid.to_owned(),
                name: name.clone(),
                url: url.clone(),
            }));
        }
        _ => {
            out.effects.push(Effect::CompleteOp {
                op_id,
                result: OpResult::CloudFetch(CloudFetch::Failed(
                    CLOUD_FETCH_FAILED_ERROR.to_owned(),
                )),
                after_store: false,
            });
        }
    }
}

fn handle_cloud_lookup_message_done(
    state: &mut CoreState,
    op_id: u64,
    message: Option<ChatMessage>,
    out: &mut ReduceOutput,
) {
    if let Some(PendingCloudFetchStage::LookingUp { conv_id, msg_id }) =
        state.cloud.pending_fetches.remove(&op_id)
    {
        let resolved = message.or_else(|| find_message_across_windows(state, &msg_id).cloned());
        if let Some(msg) = resolved {
            start_fetch_with_message(state, op_id, &conv_id, &msg_id, &msg, out);
        } else {
            out.effects.push(Effect::CompleteOp {
                op_id,
                result: OpResult::CloudFetch(CloudFetch::Failed(CLOUD_NOT_FOUND_ERROR.to_owned())),
                after_store: false,
            });
        }
        return;
    }

    if let Some(del) = state.cloud.pending_deletes.get(&op_id).cloned() {
        let resolved =
            message.or_else(|| find_message_across_windows(state, &del.current_msg_id).cloned());
        if let Some(msg) = resolved {
            let cli_msg_id = if msg.client_id.is_empty() {
                del.current_msg_id.clone()
            } else {
                msg.client_id.clone()
            };
            if let Some(entry) = state.cloud.pending_deletes.get_mut(&op_id) {
                entry.current_cli_msg_id = cli_msg_id.clone();
            }
            out.effects.push(Effect::CloudDeleteMessageApi {
                op_id,
                conv_id: del.current_conv_id,
                msg_id: del.current_msg_id,
                cli_msg_id,
                sender_id: msg.sender_id,
                is_e2ee: msg.is_e2ee,
            });
        } else {
            if let Some(entry) = state.cloud.pending_deletes.get_mut(&op_id) {
                entry.index += 1;
            }
            advance_cloud_delete(state, op_id, out);
        }
    }
}

fn handle_cloud_resolve_media_done(
    state: &mut CoreState,
    op_id: u64,
    outcome: MediaResolutionOutcome,
    file_size: Option<i64>,
    out: &mut ReduceOutput,
) {
    if state.cloud.pending_thumbnails.remove(&op_id) {
        out.effects.push(Effect::CompleteOp {
            op_id,
            result: OpResult::MediaResolution(outcome),
            after_store: false,
        });
        return;
    }
    let Some(PendingCloudFetchStage::Resolving {
        kind,
        title,
        date_ms,
        fallback_size,
    }) = state.cloud.pending_fetches.remove(&op_id)
    else {
        return;
    };
    let fetch = match outcome {
        MediaResolutionOutcome::File(path) => CloudFetch::Ready(CloudFile {
            ext: path_extension(&path),
            path,
            kind,
            title,
            size: file_size.unwrap_or(fallback_size),
            date_ms,
        }),
        MediaResolutionOutcome::Expired => CloudFetch::Expired,
        MediaResolutionOutcome::Unsupported | MediaResolutionOutcome::Unavailable => {
            CloudFetch::Failed(CLOUD_FETCH_FAILED_ERROR.to_owned())
        }
    };
    out.effects.push(Effect::CompleteOp {
        op_id,
        result: OpResult::CloudFetch(fetch),
        after_store: false,
    });
}

fn handle_cloud_resolve_file_done(
    state: &mut CoreState,
    op_id: u64,
    outcome: FileResolutionOutcome,
    file_size: Option<i64>,
    out: &mut ReduceOutput,
) {
    let Some(PendingCloudFetchStage::Resolving {
        kind,
        title,
        date_ms,
        fallback_size,
    }) = state.cloud.pending_fetches.remove(&op_id)
    else {
        return;
    };
    let fetch = match outcome {
        FileResolutionOutcome::Ready(path) => CloudFetch::Ready(CloudFile {
            ext: path_extension(&path),
            path,
            kind,
            title,
            size: file_size.unwrap_or(fallback_size),
            date_ms,
        }),
        FileResolutionOutcome::Expired => CloudFetch::Expired,
        FileResolutionOutcome::Failed(err) => CloudFetch::Failed(err),
    };
    out.effects.push(Effect::CompleteOp {
        op_id,
        result: OpResult::CloudFetch(fetch),
        after_store: false,
    });
}

fn advance_cloud_delete(state: &mut CoreState, op_id: u64, out: &mut ReduceOutput) {
    loop {
        let next_key = {
            let Some(del) = state.cloud.pending_deletes.get(&op_id) else {
                return;
            };
            del.original_keys.get(del.index).cloned()
        };
        let Some(key) = next_key else {
            let media_ids_by_conv = collect_memory_media_ids(state);
            out.effects.push(Effect::RefreshCloudData {
                op_id: Some(op_id),
                media_ids_by_conv,
                skip_api_if_no_store: false,
            });
            return;
        };

        let parts = split_cloud_key(&key);
        let (Some(cid), Some(mid)) = (parts.first(), parts.get(1)) else {
            if let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) {
                del.index += 1;
            }
            continue;
        };
        let cid = (*cid).to_owned();
        let mid = (*mid).to_owned();
        if let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) {
            del.current_conv_id = cid.clone();
            del.current_msg_id = mid.clone();
        }

        if let Some(msg) = find_message_in_conv(state, &cid, &mid).cloned() {
            let cli_msg_id = if msg.client_id.is_empty() {
                mid.clone()
            } else {
                msg.client_id.clone()
            };
            if let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) {
                del.current_cli_msg_id = cli_msg_id.clone();
            }
            out.effects.push(Effect::CloudDeleteMessageApi {
                op_id,
                conv_id: cid,
                msg_id: mid,
                cli_msg_id,
                sender_id: msg.sender_id,
                is_e2ee: msg.is_e2ee,
            });
            return;
        }
        if !cid.is_empty() {
            out.effects.push(Effect::CloudLookupMessage {
                op_id,
                conv_id: cid,
                msg_id: mid,
            });
            return;
        }
        if let Some(msg) = find_message_across_windows(state, &mid).cloned() {
            let cli_msg_id = if msg.client_id.is_empty() {
                mid.clone()
            } else {
                msg.client_id.clone()
            };
            if let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) {
                del.current_cli_msg_id = cli_msg_id.clone();
            }
            out.effects.push(Effect::CloudDeleteMessageApi {
                op_id,
                conv_id: cid,
                msg_id: mid,
                cli_msg_id,
                sender_id: msg.sender_id,
                is_e2ee: msg.is_e2ee,
            });
            return;
        }
        if let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) {
            del.index += 1;
        }
    }
}

fn handle_cloud_delete_api_done(
    state: &mut CoreState,
    op_id: u64,
    error: Option<String>,
    out: &mut ReduceOutput,
) {
    if let Some(err) = error {
        // Approved fix (user-decisions item 12.3): on an API error, keep the item locally
        // and record the failure rather than deleting it from SQLite/memory.
        if let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) {
            if del.first_error.is_none() {
                del.first_error = Some(err);
            }
            del.index += 1;
        }
        advance_cloud_delete(state, op_id, out);
        return;
    }
    let Some(del) = state.cloud.pending_deletes.get(&op_id) else {
        return;
    };
    out.effects.push(Effect::Host(HostCall::ApplyRemoteDelete {
        conv_id: del.current_conv_id.clone(),
        msg_id: del.current_msg_id.clone(),
        cli_msg_id: del.current_cli_msg_id.clone(),
        update_conversation_preview: true,
        persist_conversations: true,
        cloud_delete_op_id: Some(op_id),
    }));
}

/// Resumes an in-flight `CloudDelete` batch after U6 remote-delete finishes for the current key.
pub fn on_cloud_remote_delete_done(state: &mut CoreState, op_id: u64, out: &mut ReduceOutput) {
    let Some(del) = state.cloud.pending_deletes.get_mut(&op_id) else {
        return;
    };
    if let Some(key) = del.original_keys.get(del.index).cloned() {
        del.deleted.push(key);
    }
    del.index += 1;
    advance_cloud_delete(state, op_id, out);
}

// ---------------------------------------------------------------------------------------------------------
// zCloud backfill. The official client fills its cloud index with a background "get full" job (media store
// `runGetFullJob` / `loadOldMessagesFromCloudForConversation`, one page a second) instead of waiting for the
// user to scroll. Olaz's zCloud lists the stored messages, so this walks "Cloud của tôi" through
// `/api/cm/getrecentv2` / `getoldv2` and saves every page, newest first, remembering how far it got.

/// Messages per backfill page.
const BACKFILL_PAGE_COUNT: i64 = 50;
/// Pages between two zCloud list refreshes while the walk runs.
const BACKFILL_REFRESH_EVERY: u32 = 4;

fn backfill_pref_key(conv_id: &str) -> String {
    format!("{CLOUD_BACKFILL_PREF_PREFIX}{conv_id}")
}

/// Starts the backfill of "Cloud của tôi" unless one is running (`StartCloudBackfill`, sent after every `RefreshCloud`: launch and zCloud tab).
fn start_backfill(state: &mut CoreState, out: &mut ReduceOutput) {
    if state.cloud.backfill.is_some() {
        return;
    }
    let Some(conv_id) = state
        .session
        .self_conversation_id
        .clone()
        .filter(|c| !c.is_empty())
    else {
        return;
    };
    state.cloud.backfill_gen += 1;
    let run_gen = state.cloud.backfill_gen;
    out.effects
        .push(Effect::Store(StoreOp::LoadCloudBackfillProgress {
            key: backfill_pref_key(&conv_id),
            run_gen,
        }));
    state.cloud.backfill = Some(CloudBackfillRun {
        run_gen,
        conv_id,
        phase: CloudBackfillPhase::Loading,
        progress: CloudBackfillProgress::default(),
        cursor: None,
        cursor_is_old: false,
        newest_seen: 0,
        removed: BTreeSet::new(),
        pages: 0,
        saved_rows: 0,
    });
}

fn handle_backfill_progress_loaded(
    state: &mut CoreState,
    run_gen: u64,
    value: Option<&str>,
    out: &mut ReduceOutput,
) {
    let Some(run) = state.cloud.backfill.as_mut() else {
        return;
    };
    if run.run_gen != run_gen || run.phase != CloudBackfillPhase::Loading {
        return;
    }
    run.progress = value.map(CloudBackfillProgress::decode).unwrap_or_default();
    // Always start from the newest page: a first walk goes all the way down (tail phase from the top), a later
    // one first picks up what arrived since `head`, then resumes the tail if it never reached the end.
    run.phase = if run.progress.head == 0 {
        CloudBackfillPhase::Tail
    } else {
        CloudBackfillPhase::Head {
            stop_at: run.progress.head,
        }
    };
    run.cursor = None;
    run.cursor_is_old = false;
    out.effects.push(backfill_fetch(run));
}

fn backfill_fetch(run: &CloudBackfillRun) -> Effect {
    Effect::FetchHistoryPageApi {
        conv_id: run.conv_id.clone(),
        before_msg_id: run.cursor.clone(),
        local_msg_ids: Vec::new(),
        count: BACKFILL_PAGE_COUNT,
        is_old: Some(run.cursor_is_old),
        purpose: HistoryFetchPurpose::CloudBackfill {
            run_gen: run.run_gen,
        },
    }
}

fn parse_u64_id(raw: &str) -> Option<u64> {
    raw.parse::<u64>().ok().filter(|n| *n > 0)
}

#[allow(clippy::too_many_lines)]
fn handle_backfill_page(
    state: &mut CoreState,
    run_gen: u64,
    conv_id: &str,
    page: Option<Map<String, Value>>,
    out: &mut ReduceOutput,
) {
    let Some(run) = state.cloud.backfill.as_ref() else {
        return;
    };
    if run.run_gen != run_gen || run.conv_id != conv_id || run.phase == CloudBackfillPhase::Loading
    {
        return;
    }
    let Some(page) = page else {
        let pages = run.pages;
        out.effects.push(Effect::EngineLog(format!(
            "zcloud-backfill: page failed after {pages} pages; resumes on next refresh"
        )));
        finish_backfill(state, out);
        return;
    };

    let my_uid = state
        .session
        .profile
        .as_ref()
        .map_or("", |p| p.user_id.as_str())
        .to_owned();
    let self_conv_id = state.session.self_conversation_id.clone();
    let (has_more, last_msg_id) = page_paging(&page);
    let page_is_old = page
        .get("data")
        .and_then(|d| d.get("isOld"))
        .is_some_and(|v| {
            olaz_wire::lossless::int64(Some(v)).unwrap_or(0) != 0 || v.as_bool() == Some(true)
        });
    let snap = state.identity_snapshot();
    let events = parse_batch_events(
        &Value::Object(page),
        &my_uid,
        self_conv_id.as_deref(),
        0,
        Some(conv_id),
        Some(false),
        &snap,
    );

    let Some(run) = state.cloud.backfill.as_mut() else {
        return;
    };
    // Delete / recall records are newer than the message they remove, so they arrive first on the way down.
    for ev in &events {
        if let ParsedWireEvent::Delete {
            msg_id, cli_msg_id, ..
        }
        | ParsedWireEvent::Undo {
            msg_id, cli_msg_id, ..
        } = ev
        {
            for id in [msg_id, cli_msg_id] {
                if !id.is_empty() && id != "0" {
                    run.removed.insert(id.clone());
                }
            }
        }
    }
    let mut rows = Vec::new();
    let mut page_min: Option<u64> = None;
    let mut page_max: Option<u64> = None;
    for ev in &events {
        if let ParsedWireEvent::Message(msg, stored) = ev {
            if let Some(id) = server_msg_id(msg) {
                page_min = Some(page_min.map_or(id, |m| m.min(id)));
                page_max = Some(page_max.map_or(id, |m| m.max(id)));
            }
            if run.removed.contains(&msg.id) || run.removed.contains(&stored.client_id) {
                continue;
            }
            rows.push(to_db_stored(stored));
        }
    }
    let last_id = parse_u64_id(&last_msg_id);
    if let Some(m) = page_max.into_iter().chain(last_id).max() {
        run.newest_seen = run.newest_seen.max(m);
    }
    run.pages += 1;
    run.saved_rows += rows.len();
    let moves_on = has_more == Some(true)
        && last_id.is_some()
        && run.cursor.as_deref() != Some(last_msg_id.as_str());

    // What this page means for the stored range and where the walk goes next.
    let mut next_cursor: Option<(String, bool)> = None;
    match run.phase.clone() {
        CloudBackfillPhase::Head { stop_at } => {
            let overlaps =
                page_min.is_some_and(|m| m <= stop_at) || last_id.is_some_and(|l| l <= stop_at);
            let reached_end = has_more != Some(true);
            if overlaps || reached_end {
                run.progress.head = run.progress.head.max(run.newest_seen);
                if reached_end && !overlaps {
                    run.progress.done = true;
                    run.progress.tail = None;
                }
                if !run.progress.done {
                    run.phase = CloudBackfillPhase::Tail;
                    // A progress saved before any tail cursor (only `head`) restarts the tail from the top.
                    next_cursor = Some(
                        run.progress
                            .tail
                            .clone()
                            .map_or((String::new(), false), |t| (t, run.progress.tail_is_old)),
                    );
                }
            } else if moves_on {
                next_cursor = Some((last_msg_id.clone(), page_is_old));
            }
        }
        CloudBackfillPhase::Tail => {
            run.progress.head = run.progress.head.max(run.newest_seen);
            if has_more != Some(true) {
                run.progress.done = true;
                run.progress.tail = None;
            } else if moves_on {
                run.progress.tail = Some(last_msg_id.clone());
                run.progress.tail_is_old = page_is_old;
                next_cursor = Some((last_msg_id.clone(), page_is_old));
            }
        }
        CloudBackfillPhase::Loading => {}
    }

    let key = backfill_pref_key(conv_id);
    let progress_value = run.progress.encode();
    let pages = run.pages;
    let saved_rows = run.saved_rows;
    let phase_name = match run.phase {
        CloudBackfillPhase::Head { .. } => "head",
        CloudBackfillPhase::Tail => "tail",
        CloudBackfillPhase::Loading => "loading",
    };
    let row_count = rows.len();
    if !rows.is_empty() {
        out.effects.push(Effect::Store(StoreOp::SaveMessages {
            rows,
            preserve_existing_reactions: true,
        }));
    }
    out.effects
        .push(Effect::Store(StoreOp::SetPreferenceString {
            key,
            value: progress_value,
        }));
    // Deletes / recalls / reactions of the page apply to rows already stored, as when the chat pages.
    emit_pass2_events(
        state,
        &events,
        Pass2Options {
            update_preview_immediately: false,
            emit_typing: false,
            persist_conversations: false,
            now_ms: None,
        },
        out,
    );
    out.effects.push(Effect::EngineLog(format!(
        "zcloud-backfill: page {pages} phase={phase_name} rows={row_count} more={has_more:?} saved={saved_rows}"
    )));

    match next_cursor {
        Some((cursor, is_old)) => {
            let Some(run) = state.cloud.backfill.as_mut() else {
                return;
            };
            run.cursor = (!cursor.is_empty()).then_some(cursor);
            run.cursor_is_old = is_old;
            out.effects.push(backfill_fetch(run));
            if row_count > 0 && pages % BACKFILL_REFRESH_EVERY == 0 {
                bump_cloud_changed(state, out);
            }
        }
        None => finish_backfill(state, out),
    }
}

/// Ends the run; when it saved anything, recomputes the zCloud sizes and reloads the open list.
fn finish_backfill(state: &mut CoreState, out: &mut ReduceOutput) {
    let Some(run) = state.cloud.backfill.take() else {
        return;
    };
    out.effects.push(Effect::EngineLog(format!(
        "zcloud-backfill: finished pages={} saved={} done={}",
        run.pages, run.saved_rows, run.progress.done
    )));
    if run.saved_rows > 0 {
        bump_cloud_changed(state, out);
        out.effects.push(Effect::RefreshCloudData {
            op_id: None,
            media_ids_by_conv: collect_memory_media_ids(state),
            skip_api_if_no_store: true,
        });
    }
}

/// `CloudMediaView` reloads its list when `changed` moves.
fn bump_cloud_changed(state: &mut CoreState, out: &mut ReduceOutput) {
    state.cloud.snapshot.changed += 1;
    out.dirty.insert(DirtyKey::Cloud);
}
