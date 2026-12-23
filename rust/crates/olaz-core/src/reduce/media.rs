//! Media upload/download orchestration, single-flight resolver, file-download tracking, and
//! shared-media reducer (U15, ADR-031).

use std::collections::BTreeSet;

use olaz_wire::{
    Availability, ChatMessage, DeleteMode, Kind, MessageMenu, StarMode, Status,
    encode_chat_message, is_group_id,
};

use crate::changes::DirtyKey;
use crate::composer::{COMPOSER_GENERIC_FAILURE, ComposerOutcome};
use crate::effect::{Effect, HostCall, OpResult, StoreOp};
use crate::input::{Command, Input, SharedMediaLoadOutcome};
use crate::media::{
    ActiveMediaFlight, CandidateScheme, FileExistsPurpose, FileFetchOutcome, FileLoadError,
    FileResolution, MEDIA_SETTLED_PRUNE_THRESHOLD, MEDIA_UNAVAILABLE_TTL_MS, MediaFetchOutcome,
    MediaFlightPhase, MediaKind, MediaResolution, OutgoingFileMode, OutgoingFileProbe,
    PendingResolveFile, PendingSendFiles, PendingSendMedia, SettledMedia, SharedMediaKind,
    classify_candidate_scheme, extract_media_candidates, format_upload_file_error,
    is_image_extension, is_video_extension, last_path_component, sanitized_file_name,
    shared_media_memory, split_sanitized_stem_ext, stable_hash, validate_outgoing_file_probe,
};
use crate::messages::{is_valid_url_str, to_db_stored};
use crate::reduce::{ReduceOutput, send};
use crate::state::CoreState;

/// Returns true if `cmd` belongs to the U15 media domain.
#[must_use]
pub const fn is_media_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::SendMedia { .. }
            | Command::SendFiles { .. }
            | Command::ResendCancelledUpload { .. }
            | Command::RecordSentGif { .. }
            | Command::ResolveMedia { .. }
            | Command::CancelMediaResolve { .. }
            | Command::ResolveFile { .. }
            | Command::SharedMedia { .. }
            | Command::RememberDownloadedFile { .. }
            | Command::ForgetDownloadedFile { .. }
            | Command::CheckRememberedDownloadedFile { .. }
            | Command::SeedDownloadedFilePaths(_)
            | Command::SeedMediaCloudFileLimit(_)
            | Command::ResetMedia
    )
}

/// Resets media state on logout, session expiry, or explicit `Command::ResetMedia`.
pub(crate) fn reset_media(state: &mut CoreState, out: &mut ReduceOutput) {
    let pending_media: Vec<PendingSendMedia> = state
        .media
        .pending_send_media
        .drain()
        .map(|(_, v)| v)
        .collect();
    for p in pending_media {
        out.effects
            .push(Effect::MediaReleaseOutgoingFile { op_id: p.op_id });
        complete_op(
            Some(p.op_id),
            OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
            false,
            out,
        );
    }

    let pending_files: Vec<PendingSendFiles> = state
        .media
        .pending_send_files
        .drain()
        .map(|(_, v)| v)
        .collect();
    for p in pending_files {
        out.effects
            .push(Effect::MediaReleaseOutgoingFile { op_id: p.op_id });
        complete_op(
            Some(p.op_id),
            OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
            false,
            out,
        );
    }

    let pending_resolve: Vec<PendingResolveFile> = state
        .media
        .pending_resolve_files
        .drain()
        .map(|(_, v)| v)
        .collect();
    for p in pending_resolve {
        complete_op(
            Some(p.op_id),
            OpResult::FileResolution(FileResolution::Failed(
                FileLoadError::Cancelled.user_message(),
            )),
            false,
            out,
        );
    }

    let flights: Vec<ActiveMediaFlight> = state.media.flights.drain().map(|(_, v)| v).collect();
    for f in flights {
        for waiter in f.waiters {
            complete_op(
                Some(waiter),
                OpResult::MediaResolution(MediaResolution::Unavailable),
                false,
                out,
            );
        }
    }

    state.media.flight_id_to_key.clear();
    state.media.resolve_tokens.clear();
    state.media.cancelled_resolve_tokens.clear();
    state.media.queue.clear();
    state.media.running = 0;
    state.media.settled.clear();
    if !state.media.downloaded_file_paths.is_empty() {
        state.media.downloaded_file_paths.clear();
        out.dirty.insert(DirtyKey::DownloadedFilePaths);
    }
    if !state.media.cancelled_uploads.is_empty() {
        state.media.cancelled_uploads.clear();
        out.dirty.insert(DirtyKey::CancelledUploads);
    }
}

/// Pure reducer entry point for the U15 media domain.
pub fn reduce_media(state: &mut CoreState, input: Input, out: &mut ReduceOutput) {
    match input {
        Input::Command(cmd) => handle_command(state, None, cmd, out),
        Input::OpRequest { op_id, cmd } => handle_command(state, Some(op_id), cmd, out),

        Input::MediaE2eeThreadsLoaded { op_id, threads } => {
            on_e2ee_threads_loaded(state, op_id, threads, out);
        }
        Input::MediaOutgoingFileRead {
            op_id,
            probe,
            now_ms,
        } => {
            on_outgoing_file_read(state, op_id, probe, now_ms, out);
        }
        Input::MediaImageDimensionsDone {
            op_id,
            width,
            height,
        } => {
            on_image_dimensions_done(state, op_id, width, height, out);
        }
        Input::MediaVideoMetadataDone { op_id, meta } => {
            on_video_metadata_done(state, op_id, meta, out);
        }
        Input::MediaUploadPhotoDone {
            op_id,
            result,
            now_ms,
        } => {
            on_upload_photo_done(state, op_id, result, now_ms, out);
        }
        Input::MediaUploadVideoDone {
            op_id,
            result,
            now_ms,
        } => {
            on_upload_video_done(state, op_id, result, now_ms, out);
        }
        Input::MediaClientIdAllocated { op_id, client_id } => {
            on_client_id_allocated(state, op_id, client_id, out);
        }
        Input::MediaUploadFileDone {
            op_id,
            result,
            now_ms,
        } => {
            on_upload_file_done(state, op_id, result, now_ms, out);
        }

        Input::MediaFileExistsChecked { purpose, exists } => {
            on_file_exists_checked(state, purpose, exists, out);
        }
        Input::MediaStoreMessageLoaded { flight_id, message } => {
            on_store_message_loaded(state, flight_id, message, out);
        }
        Input::MediaCacheLookupDone { flight_id, hit } => {
            on_cache_lookup_done(state, flight_id, hit, out);
        }
        Input::MediaLocalFileChecked {
            flight_id,
            allowed,
            path,
            is_video,
        } => {
            on_local_file_checked(state, flight_id, allowed, path, is_video, out);
        }
        Input::MediaLoaderFetchMediaDone { flight_id, outcome } => {
            on_loader_fetch_media_done(state, flight_id, outcome, out);
        }
        Input::MediaVideoPosterDone {
            flight_id,
            poster_path,
            from_cache,
        } => {
            on_video_poster_done(state, flight_id, poster_path, from_cache, out);
        }

        Input::MediaFileMessageLoaded { op_id, message } => {
            on_file_message_loaded(state, op_id, message, out);
        }
        Input::MediaLoaderFetchFileDone { op_id, outcome } => {
            on_loader_fetch_file_done(state, op_id, outcome, out);
        }
        Input::MediaFileStaged { op_id, staged_path } => {
            on_file_staged(state, op_id, staged_path, out);
        }

        Input::MediaSharedMediaLoaded {
            op_id,
            conv_id,
            kind,
            limit,
            outcome,
        } => {
            on_shared_media_loaded(state, op_id, &conv_id, kind, limit, outcome, out);
        }
        _ => {}
    }
}

fn handle_command(state: &mut CoreState, op_id: Option<u64>, cmd: Command, out: &mut ReduceOutput) {
    match cmd {
        Command::SendMedia {
            conv_id,
            paths,
            caption,
            now_ms: _,
        } => {
            if paths.is_empty() || conv_id.is_empty() {
                complete_op(
                    op_id,
                    OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
                    false,
                    out,
                );
                return;
            }
            let Some(op_id) = op_id else {
                return;
            };
            let is_group = is_group_id(&conv_id);
            let needs_e2ee_load = !is_group && !state.send.e2ee_threads_loaded;
            let is_e2ee = if is_group {
                false
            } else {
                state.send.e2ee_threads.contains(&conv_id)
            };
            state.media.pending_send_media.insert(
                op_id,
                PendingSendMedia {
                    op_id,
                    conv_id,
                    paths,
                    idx: 0,
                    is_group,
                    is_e2ee,
                    sent_any: false,
                    last_failure: None,
                    current_file_name: String::new(),
                    current_size: 0,
                    caption,
                },
            );
            if needs_e2ee_load {
                out.effects.push(Effect::MediaLoadPersistedE2eeThreads {
                    op_id,
                    my_uid: my_session_uid(state),
                });
            } else {
                advance_send_media(state, op_id, out);
            }
        }

        Command::SendFiles {
            conv_id,
            paths,
            now_ms,
        } => {
            if paths.is_empty() || conv_id.is_empty() {
                complete_op(
                    op_id,
                    OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
                    false,
                    out,
                );
                return;
            }
            let Some(op_id) = op_id else {
                return;
            };
            let max_bytes = outgoing_file_limit(state, &conv_id);
            let is_group = is_group_id(&conv_id);
            let needs_e2ee_load = !is_group && !state.send.e2ee_threads_loaded;
            let is_e2ee = if is_group {
                false
            } else {
                state.send.e2ee_threads.contains(&conv_id)
            };
            state.media.pending_send_files.insert(
                op_id,
                PendingSendFiles {
                    op_id,
                    conv_id,
                    paths,
                    idx: 0,
                    max_bytes,
                    is_group,
                    is_e2ee,
                    sent_any: false,
                    last_failure: None,
                    now_ms,
                    current_file_name: String::new(),
                    current_is_folder: false,
                    current_size: 0,
                    current_client_id: None,
                    cancelled_any: false,
                },
            );
            if needs_e2ee_load {
                out.effects.push(Effect::MediaLoadPersistedE2eeThreads {
                    op_id,
                    my_uid: my_session_uid(state),
                });
            } else {
                advance_send_files(state, op_id, out);
            }
        }

        Command::ResolveMedia {
            conv_id,
            msg_id,
            kind,
            force,
            now_ms,
            request_token,
        } => {
            let Some(op_id) = op_id else {
                return;
            };
            if request_token != 0 {
                // The cancel raced ahead of this request (UniFFI runs the request on the core
                // runtime, the cancel is sent directly): drop it before it queues.
                if let Some(pos) = state
                    .media
                    .cancelled_resolve_tokens
                    .iter()
                    .position(|&t| t == request_token)
                {
                    state.media.cancelled_resolve_tokens.remove(pos);
                    complete_op(
                        Some(op_id),
                        OpResult::MediaResolution(MediaResolution::Unavailable),
                        false,
                        out,
                    );
                    return;
                }
                state.media.resolve_tokens.insert(request_token, op_id);
            }
            handle_resolve_media(state, op_id, conv_id, msg_id, kind, force, now_ms, out);
        }

        Command::CancelMediaResolve { request_token } => {
            if let Some(target_op) = state.media.resolve_tokens.remove(&request_token) {
                cancel_media_resolve_waiter(state, target_op, out);
            } else if request_token != 0 {
                // Its request has not arrived yet, or already completed (a harmless entry:
                // tokens are never reused).
                let cancelled = &mut state.media.cancelled_resolve_tokens;
                cancelled.push_back(request_token);
                while cancelled.len() > crate::media::MEDIA_CANCELLED_TOKENS_CAP {
                    cancelled.pop_front();
                }
            }
        }

        Command::ResolveFile {
            conv_id,
            msg_id,
            name,
            url,
            force,
            request_token,
        } => {
            let Some(op_id) = op_id else {
                return;
            };
            handle_resolve_file(
                state,
                op_id,
                conv_id,
                msg_id,
                name,
                url,
                force,
                request_token,
                out,
            );
        }

        Command::SharedMedia {
            conv_id,
            kind,
            after_cursor,
            limit,
        } => {
            let Some(op_id) = op_id else {
                return;
            };
            out.effects.push(Effect::MediaQuerySharedMedia {
                op_id,
                conv_id,
                kind,
                after_cursor,
                limit,
            });
        }

        Command::RememberDownloadedFile { key, path } => {
            if state.media.downloaded_file_paths.get(&key) != Some(&path) {
                state.media.downloaded_file_paths.insert(key, path);
                out.dirty.insert(DirtyKey::DownloadedFilePaths);
            }
            complete_op(op_id, OpResult::Unit, false, out);
        }

        Command::ForgetDownloadedFile { key } => {
            if state.media.downloaded_file_paths.remove(&key).is_some() {
                out.dirty.insert(DirtyKey::DownloadedFilePaths);
            }
            complete_op(op_id, OpResult::Unit, false, out);
        }

        Command::CheckRememberedDownloadedFile { key } => {
            let Some(op_id) = op_id else {
                return;
            };
            let Some(path) = state.media.downloaded_file_paths.get(&key).cloned() else {
                complete_op(op_id.into(), OpResult::OptionalString(None), false, out);
                return;
            };
            out.effects.push(Effect::MediaCheckFileExists {
                path: path.clone(),
                purpose: FileExistsPurpose::DownloadedFile { op_id, key, path },
            });
        }

        Command::SeedDownloadedFilePaths(paths) => {
            state.media.downloaded_file_paths = paths;
            out.dirty.insert(DirtyKey::DownloadedFilePaths);
            complete_op(op_id, OpResult::Unit, false, out);
        }

        Command::ResendCancelledUpload {
            conv_id: _,
            cli_id,
            now_ms,
        } => {
            let Some(entry) = state.media.cancelled_uploads.remove(&cli_id) else {
                complete_op(
                    op_id,
                    OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
                    false,
                    out,
                );
                return;
            };
            out.dirty.insert(DirtyKey::CancelledUploads);
            remove_optimistic_file(state, &entry.conv_id, &cli_id, out);
            handle_command(
                state,
                op_id,
                Command::SendFiles {
                    conv_id: entry.conv_id,
                    paths: vec![entry.path],
                    now_ms,
                },
                out,
            );
        }

        Command::RecordSentGif {
            conv_id,
            msg_id,
            cli_id,
            url,
            now_ms,
        } => {
            let kind = Kind::Gif { url: Some(url) };
            let text = "[GIF]".to_owned();
            record_uploaded_message(
                state, &conv_id, msg_id, cli_id, kind, text, true, now_ms, out,
            );
            complete_op(op_id, OpResult::Unit, false, out);
        }

        Command::SeedMediaCloudFileLimit(limit) => {
            state.media.seeded_cloud_file_limit = limit;
            complete_op(op_id, OpResult::Unit, false, out);
        }

        Command::ResetMedia => {
            reset_media(state, out);
            complete_op(op_id, OpResult::Unit, false, out);
        }

        _ => {}
    }
}

// MARK: - Outgoing send_media / send_files

/// ADR-035 (user-decisions item 27): the official send limit from the server upload settings.
/// Paid means the zCloud plan is `Paid` (`CloudConfigv2.isPaidUser` @18662975 treats the grace
/// periods as not paid).
fn outgoing_file_limit(state: &CoreState, conv_id: &str) -> i64 {
    let (is_paid, multi_site) = limit_inputs(state, conv_id);
    state
        .session
        .upload_settings
        .file_size_limit(is_paid, multi_site)
}

/// `(paid, multi-site for this file)` of the limit formula.
fn limit_inputs(state: &CoreState, conv_id: &str) -> (bool, bool) {
    let is_paid = state
        .cloud
        .snapshot
        .plan
        .as_ref()
        .is_some_and(|p| p.kind == crate::cloud::CloudPlanKind::Paid);
    let is_my_cloud = state.session.self_conversation_id.as_deref() == Some(conv_id);
    let multi_site = state
        .session
        .upload_settings
        .uses_multi_site_for_file(is_my_cloud);
    (is_paid, multi_site)
}

/// Why `validate_outgoing_file_probe` refused, in its order (for the log line only).
fn refusal_reason(probe: &OutgoingFileProbe, max_bytes: i64) -> &'static str {
    if probe.is_dir && !probe.readable {
        "dir"
    } else if !probe.exists {
        "missing"
    } else if probe.size <= 0 {
        "empty"
    } else if max_bytes > 0 && probe.size > max_bytes {
        "too_large"
    } else {
        "unreadable"
    }
}

/// Live report 01/12: one shape-only line per refused outgoing file (sizes and settings, no name
/// or path).
fn refusal_log_line(
    state: &CoreState,
    send_path: &str,
    conv_id: &str,
    probe: &OutgoingFileProbe,
    limit: i64,
    reason: &str,
) -> String {
    const MIB: i64 = crate::upload_settings::ONE_MIB;
    let (is_paid, multi_site) = limit_inputs(state, conv_id);
    let s = &state.session.upload_settings;
    format!(
        "file refused: path={send_path} reason={reason} size_bytes={} size_mb={} limit_bytes={limit} \
         limit_mb={} limit_from={} max_file_size_mb={} zcloud_mb={} paid={is_paid} \
         multi_site={multi_site}",
        probe.size,
        probe.size / MIB,
        limit / MIB,
        if s.max_file_size_from_server {
            "server"
        } else {
            "default"
        },
        s.max_file_size_mb,
        s.multi_site.zcloud_upload_file_max_size / MIB,
    )
}

fn my_session_uid(state: &CoreState) -> String {
    state
        .session
        .profile
        .as_ref()
        .map_or_else(String::new, |p| p.user_id.clone())
}

fn on_e2ee_threads_loaded(
    state: &mut CoreState,
    op_id: u64,
    threads: Option<BTreeSet<String>>,
    out: &mut ReduceOutput,
) {
    // A load that outlived its send (logout/reset drained the op) must not inject that
    // account's threads into the next session.
    if !state.media.pending_send_files.contains_key(&op_id)
        && !state.media.pending_send_media.contains_key(&op_id)
    {
        return;
    }
    let Some(threads) = threads else {
        // Fail closed: the chat may be E2EE and nothing says otherwise. `e2ee_threads_loaded`
        // stays false so the next send tries the load again.
        state.media.pending_send_files.remove(&op_id);
        state.media.pending_send_media.remove(&op_id);
        out.effects.push(Effect::EngineLog(
            "sendMedia: persisted E2EE threads unreadable, send refused".to_owned(),
        ));
        out.effects.push(Effect::MediaReleaseOutgoingFile { op_id });
        complete_op(
            Some(op_id),
            OpResult::ComposerOutcome(ComposerOutcome::Failed(COMPOSER_GENERIC_FAILURE.to_owned())),
            false,
            out,
        );
        return;
    };
    state.send.e2ee_threads.extend(threads);
    state.send.e2ee_threads_loaded = true;
    if let Some(pending) = state.media.pending_send_files.get_mut(&op_id) {
        pending.is_e2ee = !pending.is_group && state.send.e2ee_threads.contains(&pending.conv_id);
        advance_send_files(state, op_id, out);
        return;
    }
    if let Some(pending) = state.media.pending_send_media.get_mut(&op_id) {
        pending.is_e2ee = !pending.is_group && state.send.e2ee_threads.contains(&pending.conv_id);
        advance_send_media(state, op_id, out);
    }
}

// The host keeps one staged outgoing file per `op_id`; each `MediaReadOutgoingFile` replaces it.
// Host effects run as separate spawned tasks, so a release emitted between two files of one op
// could land after the next read and drop the next file's bytes. Release only when the op ends
// (or on `reset_media`).
fn advance_send_media(state: &mut CoreState, op_id: u64, out: &mut ReduceOutput) {
    let Some(pending) = state.media.pending_send_media.get_mut(&op_id) else {
        return;
    };
    if pending.idx >= pending.paths.len() {
        let Some(finished) = state.media.pending_send_media.remove(&op_id) else {
            return;
        };
        out.effects.push(Effect::MediaReleaseOutgoingFile { op_id });
        let sent_any = finished.sent_any;
        // Like `send_files`: a specific failure reason (only E2EE photo/video sets one,
        // user-decisions item 25) is the failure text, or a card when other files went out.
        let outcome = if sent_any {
            if let Some(failure) = finished.last_failure {
                out.effects.push(Effect::Host(HostCall::ShowCard {
                    conv_id: Some(finished.conv_id),
                    text: failure,
                }));
            }
            ComposerOutcome::Done
        } else {
            ComposerOutcome::Failed(
                finished
                    .last_failure
                    .unwrap_or_else(|| COMPOSER_GENERIC_FAILURE.to_owned()),
            )
        };
        complete_op(
            Some(op_id),
            OpResult::ComposerOutcome(outcome),
            sent_any,
            out,
        );
        return;
    }

    let path = pending.paths[pending.idx].clone();
    let name = last_path_component(&path);
    pending.current_file_name = name.clone();
    pending.current_size = 0;
    pending.idx += 1;

    out.effects.push(Effect::MediaReadOutgoingFile {
        op_id,
        path,
        name,
        mode: OutgoingFileMode::Media,
    });
}

fn advance_send_files(state: &mut CoreState, op_id: u64, out: &mut ReduceOutput) {
    let Some(pending) = state.media.pending_send_files.get_mut(&op_id) else {
        return;
    };
    if pending.idx >= pending.paths.len() {
        let Some(finished) = state.media.pending_send_files.remove(&op_id) else {
            return;
        };
        out.effects.push(Effect::MediaReleaseOutgoingFile { op_id });
        if finished.sent_any {
            if let Some(failure) = finished.last_failure {
                out.effects.push(Effect::Host(HostCall::ShowCard {
                    conv_id: Some(finished.conv_id),
                    text: failure,
                }));
            }
            complete_op(
                Some(op_id),
                OpResult::ComposerOutcome(ComposerOutcome::Done),
                true,
                out,
            );
        } else if finished.last_failure.is_none() && finished.cancelled_any {
            // ADR-035: a cancel is the user's choice; its row already says "Đã hủy".
            complete_op(
                Some(op_id),
                OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
                false,
                out,
            );
        } else {
            complete_op(
                Some(op_id),
                OpResult::ComposerOutcome(ComposerOutcome::Failed(
                    finished
                        .last_failure
                        .unwrap_or_else(|| COMPOSER_GENERIC_FAILURE.to_owned()),
                )),
                false,
                out,
            );
        }
        return;
    }

    let path = pending.paths[pending.idx].clone();
    let name = last_path_component(&path);
    pending.current_file_name = name.clone();
    pending.current_size = 0;
    pending.current_client_id = None;
    pending.idx += 1;

    out.effects.push(Effect::MediaReadOutgoingFile {
        op_id,
        path,
        name,
        mode: OutgoingFileMode::File,
    });
}

fn on_outgoing_file_read(
    state: &mut CoreState,
    op_id: u64,
    probe: OutgoingFileProbe,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    let media_file_limit = state
        .media
        .pending_send_media
        .get(&op_id)
        .map(|p| (outgoing_file_limit(state, &p.conv_id), p.conv_id.clone()));
    if let Some((limit, conv)) = &media_file_limit {
        let refused = if !probe.exists || probe.is_dir || !probe.readable {
            Some(refusal_reason(&probe, 0))
        } else if *limit > 0 && probe.size > *limit {
            Some("too_large")
        } else {
            None
        };
        if let Some(reason) = refused {
            out.effects.push(Effect::EngineLog(refusal_log_line(
                state,
                "send_media",
                conv,
                &probe,
                *limit,
                reason,
            )));
        }
    }
    let media_file_limit = media_file_limit.map(|(limit, _)| limit);
    if let Some(pending) = state.media.pending_send_media.get_mut(&op_id) {
        if !probe.exists || probe.is_dir || !probe.readable {
            advance_send_media(state, op_id, out);
            return;
        }
        let path = pending.paths[pending.idx.saturating_sub(1)].clone();
        let name = pending.current_file_name.clone();
        let conv_id = pending.conv_id.clone();
        let is_e2ee = pending.is_e2ee;
        let size = probe.size;
        pending.current_size = size;

        let (is_image, is_video) = if let Some(hint) = probe.media_type.as_deref() {
            (hint == "image", hint == "video")
        } else {
            let img = is_image_extension(&name);
            let vid = !img && is_video_extension(&name);
            (img, vid)
        };

        if let Some(limit) = media_file_limit.filter(|&l| l > 0 && size > l) {
            // The official `_checkValidFile(e, !0)` runs on every dropped or picked file before
            // any upload, photos and videos included (`_uploadDragFile` char@5023747, photo
            // picker char@4975994; ADR-035 review #12, live 01/12).
            pending.last_failure = Some(crate::upload_settings::file_too_large_text(limit));
            advance_send_media(state, op_id, out);
        } else if is_image {
            out.effects.push(Effect::MediaImageDimensions {
                op_id,
                path,
                name,
                size,
            });
        } else if is_video {
            out.effects.push(Effect::MediaVideoMetadata {
                op_id,
                path,
                name,
                size,
            });
        } else {
            out.effects.push(Effect::MediaUploadFile {
                op_id,
                conv_id,
                file_name: name,
                size,
                client_id: None,
                is_e2ee,
                chunk_size: state.session.upload_settings.chunk_size(),
            });
        }
        return;
    }

    if let Some((name, max_bytes, conv)) = state
        .media
        .pending_send_files
        .get(&op_id)
        .map(|p| (p.current_file_name.clone(), p.max_bytes, p.conv_id.clone()))
        && let Some(text) = validate_outgoing_file_probe(&name, &probe, max_bytes)
    {
        out.effects.push(Effect::EngineLog(refusal_log_line(
            state,
            "send_files",
            &conv,
            &probe,
            max_bytes,
            refusal_reason(&probe, max_bytes),
        )));
        if let Some(pending) = state.media.pending_send_files.get_mut(&op_id) {
            pending.last_failure = Some(text);
        }
        advance_send_files(state, op_id, out);
        return;
    }
    if let Some(pending) = state.media.pending_send_files.get_mut(&op_id) {
        pending.current_is_folder = probe.is_dir;
        if probe.is_dir {
            // The host zips it at upload time (official `handleResultZipAndUnZip` name @3886569).
            pending.current_file_name.push_str(".zip");
        }
        pending.current_size = probe.size;
        pending.now_ms = now_ms;
        out.effects.push(Effect::MediaAllocClientId { op_id });
    }
}

fn on_image_dimensions_done(
    state: &mut CoreState,
    op_id: u64,
    width: i64,
    height: i64,
    out: &mut ReduceOutput,
) {
    let Some(pending) = state.media.pending_send_media.get(&op_id) else {
        return;
    };
    out.effects.push(Effect::MediaUploadPhoto {
        op_id,
        conv_id: pending.conv_id.clone(),
        file_name: pending.current_file_name.clone(),
        size: pending.current_size,
        width,
        height,
        is_e2ee: pending.is_e2ee,
        desc: pending.caption.clone(),
    });
}

fn on_video_metadata_done(
    state: &mut CoreState,
    op_id: u64,
    meta: crate::media::VideoMetadata,
    out: &mut ReduceOutput,
) {
    let Some(pending) = state.media.pending_send_media.get(&op_id) else {
        return;
    };
    out.effects.push(Effect::MediaUploadVideo {
        op_id,
        conv_id: pending.conv_id.clone(),
        file_name: pending.current_file_name.clone(),
        size: pending.current_size,
        duration_ms: meta.duration_ms,
        width: meta.width,
        height: meta.height,
        has_thumb: meta.has_thumb,
        is_e2ee: pending.is_e2ee,
    });
}

fn on_upload_photo_done(
    state: &mut CoreState,
    op_id: u64,
    result: Result<crate::media::UploadedPhotoResult, crate::media::UploadFileError>,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    let Some((conv_id, is_e2ee, caption)) = state
        .media
        .pending_send_media
        .get(&op_id)
        .map(|p| (p.conv_id.clone(), p.is_e2ee, p.caption.clone()))
    else {
        return;
    };

    match result {
        Ok(res) => {
            // A photo's description is its message text, as for a received one (`chat.photo` `title`).
            record_uploaded_message(
                state,
                &conv_id,
                res.msg_id,
                res.cli_msg_id,
                Kind::Photo {
                    url: non_empty_url(res.url),
                    width: res.width,
                    height: res.height,
                },
                caption,
                is_e2ee,
                now_ms,
                out,
            );
            if let Some(pending) = state.media.pending_send_media.get_mut(&op_id) {
                pending.sent_any = true;
            }
        }
        Err(err) => on_media_upload_failed(state, op_id, is_e2ee, &err, out),
    }
    advance_send_media(state, op_id, out);
}

fn on_upload_video_done(
    state: &mut CoreState,
    op_id: u64,
    result: Result<crate::media::UploadedVideoResult, crate::media::UploadFileError>,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    let Some((conv_id, is_e2ee)) = state
        .media
        .pending_send_media
        .get(&op_id)
        .map(|p| (p.conv_id.clone(), p.is_e2ee))
    else {
        return;
    };

    match result {
        Ok(res) => {
            // Wire video duration is always milliseconds, truncated to whole seconds
            // (main e38e729, `ZaloWireParser.videoDurationSeconds` / `olaz_wire` parser).
            let dur_sec = olaz_wire::video_duration_seconds(res.duration_ms);
            record_uploaded_message(
                state,
                &conv_id,
                res.msg_id,
                res.cli_msg_id,
                Kind::Video {
                    thumbnail: non_empty_url(res.thumb_url),
                    duration: dur_sec,
                    url: non_empty_url(res.url),
                },
                String::new(),
                is_e2ee,
                now_ms,
                out,
            );
            if let Some(pending) = state.media.pending_send_media.get_mut(&op_id) {
                pending.sent_any = true;
            }
        }
        Err(err) => on_media_upload_failed(state, op_id, is_e2ee, &err, out),
    }
    advance_send_media(state, op_id, out);
}

/// A photo or video upload failed: one shape-only engine.log line, and for E2EE sends the
/// specific reason the op ends with (user-decisions item 25, 30/11).
fn on_media_upload_failed(
    state: &mut CoreState,
    op_id: u64,
    is_e2ee: bool,
    err: &crate::media::UploadFileError,
    out: &mut ReduceOutput,
) {
    out.effects
        .push(Effect::EngineLog(format!("sendMedia failed: {err:?}")));
    if !is_e2ee {
        return;
    }
    if let Some(text) = crate::media::e2ee_media_failure_text(err)
        && let Some(pending) = state.media.pending_send_media.get_mut(&op_id)
    {
        pending.last_failure = Some(text);
    }
}

fn on_client_id_allocated(
    state: &mut CoreState,
    op_id: u64,
    client_id: i64,
    out: &mut ReduceOutput,
) {
    let Some((conv_id, file_name, text, file_size, is_group, is_e2ee, now_ms)) =
        state.media.pending_send_files.get(&op_id).map(|p| {
            (
                p.conv_id.clone(),
                p.current_file_name.clone(),
                p.current_text(),
                p.current_size,
                p.is_group,
                p.is_e2ee,
                p.now_ms,
            )
        })
    else {
        return;
    };

    let cli_id = client_id.to_string();
    if let Some(pending) = state.media.pending_send_files.get_mut(&op_id) {
        pending.current_client_id = Some(cli_id.clone());
    }

    let is_self = state.session.self_conversation_id.as_deref() == Some(conv_id.as_str());
    let (sender_id, sender_name, sender_avatar) = my_sender_fields(state);
    let optimistic = ChatMessage {
        id: cli_id.clone(),
        conversation_id: conv_id.clone(),
        sender_id,
        sender_name,
        sender_avatar,
        is_mine: true,
        kind: Kind::File {
            name: file_name.clone(),
            size: file_size,
            url: None,
        },
        text,
        date_ms: now_ms,
        status: Status::Sending,
        quote: None,
        reactions: Vec::new(),
        is_e2ee,
        mentions: Vec::new(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: outgoing_media_menu(is_group, is_self),
        fallback_urls: Vec::new(),
        client_id: cli_id.clone(),
        text_styles: Vec::new(),
        ttl_ms: state.send.auto_delete_ttl(&conv_id),
        urgency: 0,
    };

    let snap = state.identity_snapshot();
    state.messages.merge_message(optimistic, None, &snap);
    out.dirty.insert(DirtyKey::Messages);

    out.effects.push(Effect::MediaUploadFile {
        op_id,
        conv_id,
        file_name,
        size: file_size,
        client_id: Some(cli_id),
        is_e2ee,
        chunk_size: state.session.upload_settings.chunk_size(),
    });
}

fn on_upload_file_done(
    state: &mut CoreState,
    op_id: u64,
    result: Result<crate::media::UploadedFileResult, crate::media::UploadFileError>,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    // Branch 1: non-image/non-video fallback inside `send_media`.
    if let Some((conv_id, file_name, file_size, is_e2ee)) =
        state.media.pending_send_media.get(&op_id).map(|p| {
            (
                p.conv_id.clone(),
                p.current_file_name.clone(),
                p.current_size,
                p.is_e2ee,
            )
        })
    {
        match result {
            Ok(res) => {
                record_uploaded_message(
                    state,
                    &conv_id,
                    res.msg_id,
                    res.cli_msg_id,
                    Kind::File {
                        name: file_name.clone(),
                        size: file_size,
                        url: non_empty_url(res.url),
                    },
                    file_name,
                    is_e2ee,
                    now_ms,
                    out,
                );
                if let Some(pending) = state.media.pending_send_media.get_mut(&op_id) {
                    pending.sent_any = true;
                }
            }
            Err(err) => {
                out.effects
                    .push(Effect::EngineLog(format!("sendMedia failed: {err:?}")));
            }
        }
        advance_send_media(state, op_id, out);
        return;
    }

    // Branch 2: `send_files`.
    let Some((conv_id, file_name, text, file_size, is_e2ee, cli_id)) =
        state.media.pending_send_files.get(&op_id).map(|p| {
            (
                p.conv_id.clone(),
                p.current_file_name.clone(),
                p.current_text(),
                p.current_size,
                p.is_e2ee,
                p.current_client_id.clone().unwrap_or_default(),
            )
        })
    else {
        return;
    };

    if matches!(result, Err(crate::media::UploadFileError::Cancelled)) {
        mark_upload_cancelled(state, op_id, &conv_id, &cli_id, out);
        advance_send_files(state, op_id, out);
        return;
    }

    match result {
        Ok(res) => {
            let effective_cli = if res.cli_msg_id.is_empty() {
                cli_id
            } else {
                res.cli_msg_id
            };
            record_uploaded_message(
                state,
                &conv_id,
                res.msg_id,
                effective_cli,
                Kind::File {
                    name: file_name,
                    size: file_size,
                    url: non_empty_url(res.url),
                },
                text,
                is_e2ee,
                now_ms,
                out,
            );
            if let Some(pending) = state.media.pending_send_files.get_mut(&op_id) {
                pending.sent_any = true;
            }
        }
        Err(err) => {
            remove_optimistic_file(state, &conv_id, &cli_id, out);
            let msg = format_upload_file_error(&file_name, &err);
            out.effects
                .push(Effect::EngineLog(format!("sendFiles failed: {err:?}")));
            if let Some(pending) = state.media.pending_send_files.get_mut(&op_id) {
                pending.last_failure = Some(msg);
            }
        }
    }
    advance_send_files(state, op_id, out);
}

/// ADR-035 (official `Cancelled` file bubble @2237163): the row stays, marked failed, and the core
/// keeps its path for "Gửi lại". No failure card or text.
fn mark_upload_cancelled(
    state: &mut CoreState,
    op_id: u64,
    conv_id: &str,
    cli_id: &str,
    out: &mut ReduceOutput,
) {
    let Some(pending) = state.media.pending_send_files.get_mut(&op_id) else {
        return;
    };
    pending.cancelled_any = true;
    let Some(path) = pending.paths.get(pending.idx.saturating_sub(1)).cloned() else {
        return;
    };
    out.effects
        .push(Effect::EngineLog("sendFiles cancelled".to_owned()));
    if cli_id.is_empty() {
        return;
    }
    let row = state.messages.windows.get(conv_id).and_then(|list| {
        list.iter()
            .find(|m| m.id == cli_id || m.client_id == cli_id)
            .cloned()
    });
    if let Some(mut row) = row {
        row.status = Status::Failed;
        let snap = state.identity_snapshot();
        state.messages.merge_message(row, None, &snap);
        out.dirty.insert(DirtyKey::Messages);
    }
    state.media.cancelled_uploads.insert(
        cli_id.to_owned(),
        crate::media::CancelledUpload {
            conv_id: conv_id.to_owned(),
            path,
        },
    );
    out.dirty.insert(DirtyKey::CancelledUploads);
}

fn remove_optimistic_file(
    state: &mut CoreState,
    conv_id: &str,
    cli_id: &str,
    out: &mut ReduceOutput,
) {
    if cli_id.is_empty() {
        return;
    }
    let mut ids = BTreeSet::new();
    ids.insert(cli_id.to_owned());
    if let Some(list) = state.messages.windows.get(conv_id) {
        for m in list {
            if m.id == cli_id || m.client_id == cli_id {
                ids.insert(m.id.clone());
            }
        }
    }
    let ids_vec: Vec<String> = ids.into_iter().collect();
    state.messages.write_through_remove(conv_id, &ids_vec);
    out.dirty.insert(DirtyKey::Messages);
}

#[expect(
    clippy::too_many_arguments,
    reason = "Matches ZaloEngine.recordUploadedMessage parameters"
)]
pub(crate) fn record_uploaded_message(
    state: &mut CoreState,
    conv_id: &str,
    msg_id: String,
    cli_id: String,
    kind: Kind,
    text: String,
    is_e2ee: bool,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    let is_self = state.session.self_conversation_id.as_deref() == Some(conv_id);
    let is_group = is_group_id(conv_id);
    let (sender_id, sender_name, sender_avatar) = my_sender_fields(state);
    let msg = ChatMessage {
        id: msg_id,
        conversation_id: conv_id.to_owned(),
        sender_id,
        sender_name,
        sender_avatar,
        is_mine: true,
        kind,
        text,
        date_ms: now_ms,
        status: Status::Sent,
        quote: None,
        reactions: Vec::new(),
        is_e2ee,
        mentions: Vec::new(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: outgoing_media_menu(is_group, is_self),
        fallback_urls: Vec::new(),
        client_id: cli_id.clone(),
        text_styles: Vec::new(),
        ttl_ms: state.send.auto_delete_ttl(conv_id),
        urgency: 0,
    };

    let snap = state.identity_snapshot();
    let replacing = (!cli_id.is_empty()).then_some(cli_id.as_str());
    state.messages.merge_message(msg.clone(), replacing, &snap);
    out.dirty.insert(DirtyKey::Messages);

    if let Some(wire_stored) = encode_chat_message(&msg, &cli_id) {
        out.effects.push(Effect::Store(StoreOp::SaveMessages {
            rows: vec![to_db_stored(&wire_stored)],
            preserve_existing_reactions: false,
        }));
    }

    // Same conversation preview update as a sent text (no unread change).
    send::update_conversation_after_send(state, &msg, out);
}

fn my_sender_fields(state: &CoreState) -> (String, String, Option<String>) {
    let my_uid = state
        .session
        .profile
        .as_ref()
        .map_or_else(String::new, |p| p.user_id.clone());
    let my_name = state
        .session
        .profile
        .as_ref()
        .map_or_else(|| "Bạn".to_owned(), |p| p.display_name.clone());
    let my_avatar = state
        .session
        .profile
        .as_ref()
        .and_then(|p| p.avatar.clone())
        .filter(|s| is_valid_url_str(s));
    (my_uid, my_name, my_avatar)
}

fn outgoing_media_menu(is_group: bool, is_self: bool) -> MessageMenu {
    MessageMenu {
        forward: Availability::Available,
        recall: !is_self,
        delete: Some(if is_self {
            DeleteMode::Plain
        } else {
            DeleteMode::ForMe
        }),
        pin: is_group && !is_self,
        star: Some(StarMode::Star),
        starred: false,
        pinned: false,
        is_protected: false,
    }
}

fn non_empty_url(url: String) -> Option<String> {
    if url.is_empty() || !is_valid_url_str(&url) {
        None
    } else {
        Some(url)
    }
}

// MARK: - resolve_media (single-flight + 3-slot LIFO + settled TTL cache)

#[expect(
    clippy::too_many_arguments,
    reason = "Matches Command::ResolveMedia parameters"
)]
fn handle_resolve_media(
    state: &mut CoreState,
    op_id: u64,
    conv_id: String,
    msg_id: String,
    kind: MediaKind,
    force: bool,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    let key = format!("{conv_id}|{msg_id}|{}", kind.as_str());

    // If `force`, delete any previously known own local file before retrying.
    if force
        && let Some(SettledMedia {
            resolution: MediaResolution::File(bad_path),
            ..
        }) = state.media.settled.get(&key)
    {
        out.effects.push(Effect::MediaRemoveOwnLocalFile {
            path: bad_path.clone(),
        });
    }

    if let Some(known) = state.media.settled.get(&key)
        && known.until_ms > now_ms
    {
        match &known.resolution {
            MediaResolution::Unavailable | MediaResolution::File(_) if force => {}
            MediaResolution::File(path) => {
                let path_clone = path.clone();
                out.effects.push(Effect::MediaCheckFileExists {
                    path: path_clone.clone(),
                    purpose: FileExistsPurpose::SettledMedia {
                        op_id,
                        conv_id,
                        msg_id,
                        kind,
                        force,
                        now_ms,
                        path: path_clone,
                    },
                });
                return;
            }
            res => {
                let res = res.clone();
                forget_resolve_token(state, op_id);
                complete_op(Some(op_id), OpResult::MediaResolution(res), false, out);
                return;
            }
        }
    }

    enqueue_media_flight(state, op_id, key, conv_id, msg_id, kind, force, now_ms, out);
}

fn on_file_exists_checked(
    state: &mut CoreState,
    purpose: FileExistsPurpose,
    exists: bool,
    out: &mut ReduceOutput,
) {
    match purpose {
        FileExistsPurpose::SettledMedia {
            op_id,
            conv_id,
            msg_id,
            kind,
            force,
            now_ms,
            path,
        } => {
            if exists {
                forget_resolve_token(state, op_id);
                complete_op(
                    Some(op_id),
                    OpResult::MediaResolution(MediaResolution::File(path)),
                    false,
                    out,
                );
            } else {
                let key = format!("{conv_id}|{msg_id}|{}", kind.as_str());
                enqueue_media_flight(state, op_id, key, conv_id, msg_id, kind, force, now_ms, out);
            }
        }
        FileExistsPurpose::DownloadedFile { op_id, key, path } => {
            if exists {
                complete_op(
                    Some(op_id),
                    OpResult::OptionalString(Some(path)),
                    false,
                    out,
                );
            } else {
                if state.media.downloaded_file_paths.remove(&key).is_some() {
                    out.dirty.insert(DirtyKey::DownloadedFilePaths);
                }
                complete_op(Some(op_id), OpResult::OptionalString(None), false, out);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Single-flight enqueue parameters"
)]
fn enqueue_media_flight(
    state: &mut CoreState,
    op_id: u64,
    key: String,
    conv_id: String,
    msg_id: String,
    kind: MediaKind,
    force: bool,
    now_ms: i64,
    out: &mut ReduceOutput,
) {
    if let Some(existing) = state.media.flights.get_mut(&key) {
        existing.waiters.push(op_id);
        return;
    }

    let flight_id = state.media.alloc_flight_id();
    let flight = ActiveMediaFlight {
        flight_id,
        conv_id,
        msg_id,
        kind,
        force,
        now_ms,
        waiters: vec![op_id],
        phase: MediaFlightPhase::Queued,
    };
    state.media.flights.insert(key.clone(), flight);
    state.media.flight_id_to_key.insert(flight_id, key.clone());

    if state.media.running < state.media.max_concurrent {
        state.media.running += 1;
        start_media_flight(state, &key, out);
    } else {
        state.media.queue.push(key);
    }
}

/// Drops the host token of a `ResolveMedia` op that completes (the map stays bounded by waiters).
fn forget_resolve_token(state: &mut CoreState, op_id: u64) {
    if !state.media.resolve_tokens.is_empty() {
        state.media.resolve_tokens.retain(|_, op| *op != op_id);
    }
}

fn cancel_media_resolve_waiter(state: &mut CoreState, op_id: u64, out: &mut ReduceOutput) {
    let mut found_key: Option<String> = None;
    for (k, flight) in &mut state.media.flights {
        if let Some(pos) = flight.waiters.iter().position(|&w| w == op_id) {
            flight.waiters.remove(pos);
            found_key = Some(k.clone());
            break;
        }
    }
    let Some(key) = found_key else {
        return;
    };
    complete_op(
        Some(op_id),
        OpResult::MediaResolution(MediaResolution::Unavailable),
        false,
        out,
    );

    let should_drop_queued = state
        .media
        .flights
        .get(&key)
        .is_some_and(|f| f.waiters.is_empty() && matches!(f.phase, MediaFlightPhase::Queued));
    if should_drop_queued {
        if let Some(flight) = state.media.flights.remove(&key) {
            state.media.flight_id_to_key.remove(&flight.flight_id);
        }
        if let Some(pos) = state.media.queue.iter().position(|k| k == &key) {
            state.media.queue.remove(pos);
        }
    }
}

fn start_media_flight(state: &mut CoreState, key: &str, out: &mut ReduceOutput) {
    let Some((flight_id, conv_id, msg_id)) = state
        .media
        .flights
        .get(key)
        .map(|f| (f.flight_id, f.conv_id.clone(), f.msg_id.clone()))
    else {
        return;
    };

    // 1. Check in-memory window for `conv_id`.
    if !conv_id.is_empty()
        && let Some(hit) = state
            .messages
            .windows
            .get(&conv_id)
            .and_then(|list| list.iter().find(|m| m.id == msg_id))
            .cloned()
    {
        continue_media_flight_with_message(state, flight_id, Some(hit), out);
        return;
    }

    // 2. Check SQLite store for `(conv_id, msg_id)` if `conv_id` is non-empty.
    if !conv_id.is_empty() {
        if let Some(f) = state.media.flights.get_mut(key) {
            f.phase = MediaFlightPhase::LookupStore;
        }
        out.effects.push(Effect::MediaLookupMessageInStore {
            flight_id,
            conv_id,
            msg_id,
        });
        return;
    }

    // 3. Scan other in-memory windows.
    let fallback = find_message_across_all_windows(state, &msg_id);
    continue_media_flight_with_message(state, flight_id, fallback, out);
}

fn on_store_message_loaded(
    state: &mut CoreState,
    flight_id: u64,
    message: Option<ChatMessage>,
    out: &mut ReduceOutput,
) {
    let Some(key) = state.media.flight_id_to_key.get(&flight_id).cloned() else {
        return;
    };
    let Some(msg_id) = state.media.flights.get(&key).map(|f| f.msg_id.clone()) else {
        return;
    };
    let resolved = message.or_else(|| find_message_across_all_windows(state, &msg_id));
    continue_media_flight_with_message(state, flight_id, resolved, out);
}

fn find_message_across_all_windows(state: &CoreState, msg_id: &str) -> Option<ChatMessage> {
    for list in state.messages.windows.values() {
        if let Some(hit) = list.iter().find(|m| m.id == msg_id) {
            return Some(hit.clone());
        }
    }
    None
}

fn continue_media_flight_with_message(
    state: &mut CoreState,
    flight_id: u64,
    message: Option<ChatMessage>,
    out: &mut ReduceOutput,
) {
    let Some(key) = state.media.flight_id_to_key.get(&flight_id).cloned() else {
        return;
    };
    let Some((conv_id, msg_id, kind, force)) = state
        .media
        .flights
        .get(&key)
        .map(|f| (f.conv_id.clone(), f.msg_id.clone(), f.kind, f.force))
    else {
        return;
    };

    let Some(msg) = message else {
        finish_media_flight(state, flight_id, MediaResolution::Unavailable, out);
        return;
    };

    let candidates = match extract_media_candidates(kind, &msg) {
        Some(c) if !c.is_empty() => c,
        Some(_) => {
            finish_media_flight(state, flight_id, MediaResolution::Unavailable, out);
            return;
        }
        None => {
            finish_media_flight(state, flight_id, MediaResolution::Unsupported, out);
            return;
        }
    };

    let hash_prefix = stable_hash(&key);
    if !force {
        if let Some(f) = state.media.flights.get_mut(&key) {
            f.phase = MediaFlightPhase::CacheLookup {
                candidates,
                hash_prefix: hash_prefix.clone(),
            };
        }
        out.effects.push(Effect::MediaCacheLookup {
            flight_id,
            key,
            hash_prefix,
            conv_id,
            msg_id,
            kind,
        });
    } else {
        if let Some(f) = state.media.flights.get_mut(&key) {
            f.phase = MediaFlightPhase::CandidateLoop {
                candidates,
                hash_prefix,
                idx: 0,
                saw_permanent_gone: false,
                saw_transient_error: false,
            };
        }
        step_media_candidate_loop(state, flight_id, out);
    }
}

fn on_cache_lookup_done(
    state: &mut CoreState,
    flight_id: u64,
    hit: Option<crate::media::MediaCacheHit>,
    out: &mut ReduceOutput,
) {
    let Some(key) = state.media.flight_id_to_key.get(&flight_id).cloned() else {
        return;
    };
    let Some(kind) = state.media.flights.get(&key).map(|f| f.kind) else {
        return;
    };

    if let Some(hit) = hit {
        if kind == MediaKind::VideoThumb && hit.is_video {
            out.effects.push(Effect::MediaVideoPoster {
                flight_id,
                path: hit.path,
                from_cache: true,
            });
        } else {
            finish_media_flight(state, flight_id, MediaResolution::File(hit.path), out);
        }
        return;
    }

    if let Some(f) = state.media.flights.get_mut(&key) {
        let prev = std::mem::replace(&mut f.phase, MediaFlightPhase::Queued);
        if let MediaFlightPhase::CacheLookup {
            candidates,
            hash_prefix,
        } = prev
        {
            f.phase = MediaFlightPhase::CandidateLoop {
                candidates,
                hash_prefix,
                idx: 0,
                saw_permanent_gone: false,
                saw_transient_error: false,
            };
        }
    }
    step_media_candidate_loop(state, flight_id, out);
}

fn step_media_candidate_loop(state: &mut CoreState, flight_id: u64, out: &mut ReduceOutput) {
    let Some(key) = state.media.flight_id_to_key.get(&flight_id).cloned() else {
        return;
    };
    let Some(flight) = state.media.flights.get_mut(&key) else {
        return;
    };
    let kind = flight.kind;
    let force = flight.force;

    let MediaFlightPhase::CandidateLoop {
        candidates,
        hash_prefix,
        idx,
        saw_permanent_gone,
        saw_transient_error,
    } = &mut flight.phase
    else {
        return;
    };

    while *idx < candidates.len() {
        let url = candidates[*idx].clone();
        *idx += 1;
        match classify_candidate_scheme(&url) {
            CandidateScheme::File => {
                out.effects
                    .push(Effect::MediaCheckLocalFile { flight_id, url });
                return;
            }
            CandidateScheme::Http => {
                out.effects.push(Effect::MediaLoaderFetchMedia {
                    flight_id,
                    url,
                    kind,
                    hash_prefix: hash_prefix.clone(),
                    force,
                });
                return;
            }
            CandidateScheme::Other => {}
        }
    }

    let final_res = if *saw_permanent_gone && !*saw_transient_error {
        MediaResolution::Expired
    } else {
        MediaResolution::Unavailable
    };
    finish_media_flight(state, flight_id, final_res, out);
}

fn on_local_file_checked(
    state: &mut CoreState,
    flight_id: u64,
    allowed: bool,
    path: String,
    is_video: bool,
    out: &mut ReduceOutput,
) {
    let Some(key) = state.media.flight_id_to_key.get(&flight_id).cloned() else {
        return;
    };
    let Some(kind) = state.media.flights.get(&key).map(|f| f.kind) else {
        return;
    };

    if allowed {
        if kind == MediaKind::VideoThumb && is_video {
            out.effects.push(Effect::MediaVideoPoster {
                flight_id,
                path,
                from_cache: false,
            });
            return;
        }
        finish_media_flight(state, flight_id, MediaResolution::File(path), out);
        return;
    }

    step_media_candidate_loop(state, flight_id, out);
}

fn on_loader_fetch_media_done(
    state: &mut CoreState,
    flight_id: u64,
    outcome: MediaFetchOutcome,
    out: &mut ReduceOutput,
) {
    let Some(key) = state.media.flight_id_to_key.get(&flight_id).cloned() else {
        return;
    };
    let Some(kind) = state.media.flights.get(&key).map(|f| f.kind) else {
        return;
    };

    match outcome {
        MediaFetchOutcome::Cached { path, is_video } => {
            if kind == MediaKind::VideoThumb && is_video {
                out.effects.push(Effect::MediaVideoPoster {
                    flight_id,
                    path,
                    from_cache: false,
                });
            } else {
                finish_media_flight(state, flight_id, MediaResolution::File(path), out);
            }
        }
        MediaFetchOutcome::PermanentGone => {
            if let Some(f) = state.media.flights.get_mut(&key)
                && let MediaFlightPhase::CandidateLoop {
                    saw_permanent_gone, ..
                } = &mut f.phase
            {
                *saw_permanent_gone = true;
            }
            step_media_candidate_loop(state, flight_id, out);
        }
        MediaFetchOutcome::Transient => {
            if let Some(f) = state.media.flights.get_mut(&key)
                && let MediaFlightPhase::CandidateLoop {
                    saw_transient_error,
                    ..
                } = &mut f.phase
            {
                *saw_transient_error = true;
            }
            step_media_candidate_loop(state, flight_id, out);
        }
    }
}

fn on_video_poster_done(
    state: &mut CoreState,
    flight_id: u64,
    poster_path: Option<String>,
    from_cache: bool,
    out: &mut ReduceOutput,
) {
    if let Some(path) = poster_path {
        finish_media_flight(state, flight_id, MediaResolution::File(path), out);
    } else if from_cache {
        finish_media_flight(state, flight_id, MediaResolution::Unavailable, out);
    } else {
        // Matches Swift ZaloEngine+Media.swift lines 430 & 516: continues without setting sawTransientError.
        step_media_candidate_loop(state, flight_id, out);
    }
}

fn finish_media_flight(
    state: &mut CoreState,
    flight_id: u64,
    resolution: MediaResolution,
    out: &mut ReduceOutput,
) {
    let Some(key) = state.media.flight_id_to_key.remove(&flight_id) else {
        return;
    };
    let Some(flight) = state.media.flights.remove(&key) else {
        return;
    };

    let until_ms = match resolution {
        MediaResolution::Unavailable => flight.now_ms.saturating_add(MEDIA_UNAVAILABLE_TTL_MS),
        MediaResolution::File(_) | MediaResolution::Expired | MediaResolution::Unsupported => {
            i64::MAX
        }
    };
    state.media.settled.insert(
        key,
        SettledMedia {
            resolution: resolution.clone(),
            until_ms,
        },
    );
    if state.media.settled.len() > MEDIA_SETTLED_PRUNE_THRESHOLD {
        let now_ms = flight.now_ms;
        state.media.settled.retain(|_, v| v.until_ms > now_ms);
    }

    for waiter in flight.waiters {
        forget_resolve_token(state, waiter);
        complete_op(
            Some(waiter),
            OpResult::MediaResolution(resolution.clone()),
            false,
            out,
        );
    }

    // Release concurrency slot — LIFO (newest waiter served first).
    while let Some(next_key) = state.media.queue.pop() {
        if state.media.flights.contains_key(&next_key) {
            start_media_flight(state, &next_key, out);
            return;
        }
    }
    state.media.running = state.media.running.saturating_sub(1);
}

// MARK: - resolve_file

#[expect(
    clippy::too_many_arguments,
    reason = "Matches Command::ResolveFile parameters"
)]
fn handle_resolve_file(
    state: &mut CoreState,
    op_id: u64,
    conv_id: String,
    msg_id: String,
    name: String,
    url: Option<String>,
    force: bool,
    request_token: u64,
    out: &mut ReduceOutput,
) {
    let has_url = url.as_deref().is_some_and(|u| !u.is_empty());
    if !has_url && (!conv_id.is_empty() || !msg_id.is_empty()) {
        if !conv_id.is_empty()
            && let Some(hit) = state
                .messages
                .windows
                .get(&conv_id)
                .and_then(|list| list.iter().find(|m| m.id == msg_id))
                .cloned()
        {
            resolve_file_with_message(
                state,
                op_id,
                conv_id,
                msg_id,
                name,
                force,
                request_token,
                Some(hit),
                out,
            );
            return;
        }
        if !conv_id.is_empty() {
            state.media.pending_resolve_files.insert(
                op_id,
                PendingResolveFile {
                    op_id,
                    conv_id: conv_id.clone(),
                    msg_id: msg_id.clone(),
                    name,
                    force,
                    request_token,
                    cached_path: None,
                },
            );
            out.effects.push(Effect::MediaLookupFileMessageInStore {
                op_id,
                conv_id,
                msg_id,
            });
            return;
        }
        let fallback = find_message_across_all_windows(state, &msg_id);
        resolve_file_with_message(
            state,
            op_id,
            conv_id,
            msg_id,
            name,
            force,
            request_token,
            fallback,
            out,
        );
        return;
    }

    start_resolve_file_fetch(
        state,
        op_id,
        conv_id,
        msg_id,
        name,
        url,
        force,
        request_token,
        out,
    );
}

fn on_file_message_loaded(
    state: &mut CoreState,
    op_id: u64,
    message: Option<ChatMessage>,
    out: &mut ReduceOutput,
) {
    let Some(pending) = state.media.pending_resolve_files.remove(&op_id) else {
        return;
    };
    let resolved = message.or_else(|| find_message_across_all_windows(state, &pending.msg_id));
    resolve_file_with_message(
        state,
        op_id,
        pending.conv_id,
        pending.msg_id,
        pending.name,
        pending.force,
        pending.request_token,
        resolved,
        out,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "Carries resolve_file fields across lookup"
)]
fn resolve_file_with_message(
    state: &mut CoreState,
    op_id: u64,
    conv_id: String,
    msg_id: String,
    mut name: String,
    force: bool,
    request_token: u64,
    message: Option<ChatMessage>,
    out: &mut ReduceOutput,
) {
    let mut resolved_url: Option<String> = None;
    if let Some(msg) = message
        && let Kind::File {
            name: db_name,
            url: db_url,
            ..
        } = msg.kind
    {
        resolved_url = db_url;
        if name.is_empty() {
            name = db_name;
        }
    }
    start_resolve_file_fetch(
        state,
        op_id,
        conv_id,
        msg_id,
        name,
        resolved_url,
        force,
        request_token,
        out,
    );
}

#[expect(clippy::too_many_arguments, reason = "Starts loader_fetch_file effect")]
fn start_resolve_file_fetch(
    state: &mut CoreState,
    op_id: u64,
    conv_id: String,
    msg_id: String,
    name: String,
    url: Option<String>,
    force: bool,
    request_token: u64,
    out: &mut ReduceOutput,
) {
    let Some(remote_url) = url.filter(|u| !u.is_empty()) else {
        complete_op(
            Some(op_id),
            OpResult::FileResolution(FileResolution::Failed(
                "Tin nhắn không có đường dẫn tải tệp.".to_owned(),
            )),
            false,
            out,
        );
        return;
    };

    state.media.pending_resolve_files.insert(
        op_id,
        PendingResolveFile {
            op_id,
            conv_id,
            msg_id,
            name,
            force,
            request_token,
            cached_path: None,
        },
    );
    out.effects.push(Effect::MediaLoaderFetchFile {
        op_id,
        url: remote_url,
        force,
        request_token,
    });
}

fn on_loader_fetch_file_done(
    state: &mut CoreState,
    op_id: u64,
    outcome: FileFetchOutcome,
    out: &mut ReduceOutput,
) {
    let Some(pending) = state.media.pending_resolve_files.get_mut(&op_id) else {
        return;
    };

    match outcome {
        FileFetchOutcome::Error(err) => {
            state.media.pending_resolve_files.remove(&op_id);
            let res = if err.is_permanent_gone() {
                FileResolution::Expired
            } else {
                FileResolution::Failed(err.user_message())
            };
            complete_op(Some(op_id), OpResult::FileResolution(res), false, out);
        }
        FileFetchOutcome::Fetched {
            cached_path,
            container_ext,
        } => {
            let safe_full = sanitized_file_name(&pending.name, container_ext.as_deref());
            let (clean_stem, clean_ext) = split_sanitized_stem_ext(&safe_full);
            pending.cached_path = Some(cached_path.clone());
            out.effects.push(Effect::MediaStageFile {
                op_id,
                source_path: cached_path,
                stem: clean_stem,
                ext: clean_ext,
            });
        }
    }
}

fn on_file_staged(
    state: &mut CoreState,
    op_id: u64,
    staged_path: Option<String>,
    out: &mut ReduceOutput,
) {
    let Some(pending) = state.media.pending_resolve_files.remove(&op_id) else {
        return;
    };
    let final_path = staged_path.or(pending.cached_path).unwrap_or_default();
    complete_op(
        Some(op_id),
        OpResult::FileResolution(FileResolution::Ready(final_path)),
        false,
        out,
    );
}

// MARK: - shared_media

fn on_shared_media_loaded(
    state: &CoreState,
    op_id: u64,
    conv_id: &str,
    kind: SharedMediaKind,
    limit: usize,
    outcome: SharedMediaLoadOutcome,
    out: &mut ReduceOutput,
) {
    let result = match outcome {
        SharedMediaLoadOutcome::StoreOk(page) => Some(page),
        SharedMediaLoadOutcome::StoreError => None,
        SharedMediaLoadOutcome::NoStore => {
            let mem = state
                .messages
                .windows
                .get(conv_id)
                .map_or(&[][..], Vec::as_slice);
            Some(shared_media_memory(mem, kind, limit))
        }
    };
    complete_op(Some(op_id), OpResult::SharedMedia(result), false, out);
}

fn complete_op(op_id: Option<u64>, result: OpResult, after_store: bool, out: &mut ReduceOutput) {
    if let Some(op_id) = op_id {
        out.effects.push(Effect::CompleteOp {
            op_id,
            result,
            after_store,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reduce::reduce;

    fn seed_photo(state: &mut CoreState, conv_id: &str, msg_id: &str, url: &str) {
        state
            .messages
            .windows
            .entry(conv_id.to_owned())
            .or_default()
            .push(ChatMessage {
                id: msg_id.to_owned(),
                conversation_id: conv_id.to_owned(),
                sender_id: String::new(),
                sender_name: String::new(),
                sender_avatar: None,
                is_mine: false,
                kind: Kind::Photo {
                    url: Some(url.to_owned()),
                    width: 10,
                    height: 10,
                },
                text: String::new(),
                date_ms: 0,
                status: Status::Sent,
                quote: None,
                reactions: Vec::new(),
                is_e2ee: false,
                mentions: Vec::new(),
                card_buttons: Vec::new(),
                suggests_stickers: false,
                menu: MessageMenu::default(),
                fallback_urls: Vec::new(),
                client_id: String::new(),
                text_styles: Vec::new(),
                ttl_ms: 0,
                urgency: 0,
            });
    }

    #[test]
    fn media_resolver_throttles_lifo_dedupes_and_caches_unavailable_ttl() {
        let mut state = CoreState::default();
        state.media.max_concurrent = 2;
        for i in 1..=4 {
            seed_photo(
                &mut state,
                "c1",
                &format!("m{i}"),
                &format!("https://cdn.example/{i}.png"),
            );
        }

        // Launch m1, m2 (both start), then m3, m4 (queued LIFO).
        let out1 = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 1,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m1".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 1000,
                    request_token: 0,
                },
            },
        );
        assert!(matches!(
            out1.effects.as_slice(),
            [Effect::MediaCacheLookup { flight_id: 1, .. }]
        ));

        // Duplicate waiter on m1 attaches to existing flight without emitting a second effect.
        let out1_dup = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 10,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m1".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 1000,
                    request_token: 0,
                },
            },
        );
        assert!(out1_dup.effects.is_empty());

        let out2 = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m2".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 1000,
                    request_token: 0,
                },
            },
        );
        assert!(matches!(
            out2.effects.as_slice(),
            [Effect::MediaCacheLookup { flight_id: 2, .. }]
        ));

        let out3 = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 3,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m3".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 1000,
                    request_token: 33,
                },
            },
        );
        assert!(out3.effects.is_empty());

        let out4 = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 4,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m4".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 1000,
                    request_token: 0,
                },
            },
        );
        assert!(out4.effects.is_empty());
        assert_eq!(state.media.queued_count(), 2);

        // Cancel m3 while queued -> drops without starting.
        let out_cancel = reduce(
            &mut state,
            Input::Command(Command::CancelMediaResolve { request_token: 33 }),
        );
        assert!(matches!(
            out_cancel.effects.as_slice(),
            [Effect::CompleteOp {
                op_id: 3,
                result: OpResult::MediaResolution(MediaResolution::Unavailable),
                ..
            }]
        ));
        assert_eq!(state.media.queued_count(), 1);

        // Complete flight 1 with cache hit -> completes BOTH op 1 and op 10, AND starts m4 (LIFO).
        let out_done = reduce(
            &mut state,
            Input::MediaCacheLookupDone {
                flight_id: 1,
                hit: Some(crate::media::MediaCacheHit {
                    path: "/cache/1.png".into(),
                    is_video: false,
                }),
            },
        );
        assert_eq!(out_done.effects.len(), 3);
        assert!(matches!(
            out_done.effects[0],
            Effect::CompleteOp {
                op_id: 1,
                result: OpResult::MediaResolution(MediaResolution::File(_)),
                ..
            }
        ));
        assert!(matches!(
            out_done.effects[1],
            Effect::CompleteOp {
                op_id: 10,
                result: OpResult::MediaResolution(MediaResolution::File(_)),
                ..
            }
        ));
        assert!(matches!(
            out_done.effects[2],
            Effect::MediaCacheLookup {
                flight_id: 4,
                ref msg_id,
                ..
            } if msg_id == "m4"
        ));

        // Flight 2 fails transiently -> settles Unavailable for 30s.
        let _ = reduce(
            &mut state,
            Input::MediaCacheLookupDone {
                flight_id: 2,
                hit: None,
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaLoaderFetchMediaDone {
                flight_id: 2,
                outcome: MediaFetchOutcome::Transient,
            },
        );
        assert_eq!(
            state.media.known("c1|m2|photo"),
            Some(&MediaResolution::Unavailable)
        );

        // Re-request within 30s without force -> returns cached Unavailable immediately.
        let out_ttl = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 20,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m2".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 20_000,
                    request_token: 0,
                },
            },
        );
        assert!(matches!(
            out_ttl.effects.as_slice(),
            [Effect::CompleteOp {
                op_id: 20,
                result: OpResult::MediaResolution(MediaResolution::Unavailable),
                ..
            }]
        ));

        // Re-request after 30s -> starts fresh flight.
        let out_expired_ttl = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 21,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m2".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 35_000,
                    request_token: 0,
                },
            },
        );
        assert!(matches!(
            out_expired_ttl.effects.as_slice(),
            [Effect::MediaCacheLookup { .. }]
        ));
    }

    #[test]
    fn send_files_waits_for_persisted_e2ee_threads_on_cold_start_and_skips_groups() {
        let mut state = CoreState::default();
        assert!(!state.send.e2ee_threads_loaded);

        // Cold-start 1-1 send must wait for persisted e2eeThreadsV1 before reading/uploading.
        let out_load = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 100,
                cmd: Command::SendFiles {
                    conv_id: "3001003".into(),
                    paths: vec!["/tmp/cold.pdf".into()],
                    now_ms: 1_700_000_001_000,
                },
            },
        );
        assert!(matches!(
            out_load.effects.as_slice(),
            [Effect::MediaLoadPersistedE2eeThreads { op_id: 100, .. }]
        ));

        // Once persisted threads arrive, send proceeds and marks the upload E2EE.
        let mut persisted = BTreeSet::new();
        persisted.insert("3001003".to_owned());
        let out_resume = reduce(
            &mut state,
            Input::MediaE2eeThreadsLoaded {
                op_id: 100,
                threads: Some(persisted),
            },
        );
        assert!(state.send.e2ee_threads_loaded);
        assert!(matches!(
            out_resume.effects.as_slice(),
            [Effect::MediaReadOutgoingFile {
                op_id: 100,
                mode: OutgoingFileMode::File,
                ..
            }]
        ));
        let out_probe = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 100,
                now_ms: 1_700_000_000_000,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 128,
                    media_type: None,
                },
            },
        );
        assert!(matches!(
            out_probe.effects.as_slice(),
            [Effect::MediaAllocClientId { op_id: 100 }]
        ));
        let out_upload = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 100,
                client_id: 5001200000001,
            },
        );
        assert!(out_upload.effects.iter().any(|e| matches!(
            e,
            Effect::MediaUploadFile {
                op_id: 100,
                is_e2ee: true,
                ..
            }
        )));

        // Group send on a fresh cold state must never wait for E2EE threads and stays non-E2EE.
        let mut group_state = CoreState::default();
        let out_group = reduce(
            &mut group_state,
            Input::OpRequest {
                op_id: 101,
                cmd: Command::SendFiles {
                    conv_id: "g5001003".into(),
                    paths: vec!["/tmp/group.pdf".into()],
                    now_ms: 1_700_000_002_000,
                },
            },
        );
        assert!(matches!(
            out_group.effects.as_slice(),
            [Effect::MediaReadOutgoingFile {
                op_id: 101,
                mode: OutgoingFileMode::File,
                ..
            }]
        ));
        assert!(!group_state.send.e2ee_threads_loaded);
    }

    #[test]
    fn send_media_routes_photo_video_and_file_as_e2ee_after_cold_start_load() {
        let mut state = CoreState::default();

        // Cold-start 1-1 send_media waits for persisted e2eeThreadsV1.
        let out_load = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 200,
                cmd: Command::SendMedia {
                    conv_id: "3001001".into(),
                    paths: vec![
                        "/tmp/p.jpg".into(),
                        "/tmp/v.mp4".into(),
                        "/tmp/d.pdf".into(),
                    ],
                    caption: String::new(),
                    now_ms: 1_700_000_010_000,
                },
            },
        );
        assert!(matches!(
            out_load.effects.as_slice(),
            [Effect::MediaLoadPersistedE2eeThreads { op_id: 200, .. }]
        ));

        let mut persisted = BTreeSet::new();
        persisted.insert("3001001".to_owned());
        let out_read_photo = reduce(
            &mut state,
            Input::MediaE2eeThreadsLoaded {
                op_id: 200,
                threads: Some(persisted),
            },
        );
        assert!(matches!(
            out_read_photo.effects.as_slice(),
            [Effect::MediaReadOutgoingFile {
                op_id: 200,
                mode: OutgoingFileMode::Media,
                ..
            }]
        ));

        // 1) Photo -> MediaUploadPhoto { is_e2ee: true } -> recorded ChatMessage.is_e2ee == true
        let _ = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 200,
                now_ms: 1_700_000_000_000,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 512,
                    media_type: Some("image".into()),
                },
            },
        );
        let out_up_photo = reduce(
            &mut state,
            Input::MediaImageDimensionsDone {
                op_id: 200,
                width: 800,
                height: 600,
            },
        );
        assert!(matches!(
            out_up_photo.effects.as_slice(),
            [Effect::MediaUploadPhoto {
                op_id: 200,
                is_e2ee: true,
                ..
            }]
        ));
        let _ = reduce(
            &mut state,
            Input::MediaUploadPhotoDone {
                op_id: 200,
                now_ms: 1_700_000_000_000,
                result: Ok(crate::media::UploadedPhotoResult {
                    url: "https://cdn.example/p.jpg?e2esession=abc".into(),
                    msg_id: "m_photo_e2ee".into(),
                    cli_msg_id: "c_photo_e2ee".into(),
                    width: 800,
                    height: 600,
                }),
            },
        );

        // 2) Video -> MediaUploadVideo { is_e2ee: true } -> recorded ChatMessage.is_e2ee == true
        let _ = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 200,
                now_ms: 1_700_000_000_000,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 4096,
                    media_type: Some("video".into()),
                },
            },
        );
        let out_up_video = reduce(
            &mut state,
            Input::MediaVideoMetadataDone {
                op_id: 200,
                meta: crate::media::VideoMetadata {
                    duration_ms: 3000,
                    width: 1280,
                    height: 720,
                    has_thumb: true,
                },
            },
        );
        assert!(matches!(
            out_up_video.effects.as_slice(),
            [Effect::MediaUploadVideo {
                op_id: 200,
                is_e2ee: true,
                ..
            }]
        ));
        let _ = reduce(
            &mut state,
            Input::MediaUploadVideoDone {
                op_id: 200,
                now_ms: 1_700_000_000_000,
                result: Ok(crate::media::UploadedVideoResult {
                    url: "https://cdn.example/v.mp4?e2esession=def".into(),
                    thumb_url: "https://cdn.example/t.jpg?e2esession=ghi".into(),
                    msg_id: "m_video_e2ee".into(),
                    cli_msg_id: "c_video_e2ee".into(),
                    width: 1280,
                    height: 720,
                    duration_ms: 3000,
                }),
            },
        );

        // 3) Fallback file inside send_media -> MediaUploadFile { is_e2ee: true }
        let out_up_file = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 200,
                now_ms: 1_700_000_000_000,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 1024,
                    media_type: Some("file".into()),
                },
            },
        );
        assert!(matches!(
            out_up_file.effects.as_slice(),
            [Effect::MediaUploadFile {
                op_id: 200,
                is_e2ee: true,
                ..
            }]
        ));
        let _ = reduce(
            &mut state,
            Input::MediaUploadFileDone {
                op_id: 200,
                now_ms: 1_700_000_000_000,
                result: Ok(crate::media::UploadedFileResult {
                    url: "https://cdn.example/d.pdf?e2esession=jkl".into(),
                    msg_id: "m_file_e2ee".into(),
                    cli_msg_id: "c_file_e2ee".into(),
                }),
            },
        );

        let msgs = state.messages.windows.get("3001001");
        assert_eq!(msgs.map(Vec::len), Some(3));
        assert!(msgs.is_some_and(|list| list.iter().all(|m| m.is_e2ee)));

        // 4) Group send_media never waits for E2EE threads and stays is_e2ee: false.
        let mut group_state = CoreState::default();
        let out_group = reduce(
            &mut group_state,
            Input::OpRequest {
                op_id: 201,
                cmd: Command::SendMedia {
                    conv_id: "g5001001".into(),
                    paths: vec!["/tmp/g.jpg".into()],
                    caption: String::new(),
                    now_ms: 1_700_000_011_000,
                },
            },
        );
        assert!(matches!(
            out_group.effects.as_slice(),
            [Effect::MediaReadOutgoingFile {
                op_id: 201,
                mode: OutgoingFileMode::Media,
                ..
            }]
        ));
    }

    /// Main e4fc986 ("avoid caching cancelled photo resolutions") fixed the Swift
    /// `MediaResolver`, which U15 replaced with this single-flight resolver for chat media.
    /// A waiter that leaves a running flight gets `Unavailable` back, but that reply is never
    /// a verdict: nothing is settled, the flight keeps running, the next visible row joins it,
    /// and the genuine result settles (no manual retry or 30 s wait).
    #[test]
    fn cancelled_waiter_on_running_flight_is_not_remembered_as_a_verdict() {
        let mut state = CoreState::default();
        seed_photo(&mut state, "c1", "m1", "https://cdn.example/1.png");
        let request = |op_id: u64| Input::OpRequest {
            op_id,
            cmd: Command::ResolveMedia {
                conv_id: "c1".into(),
                msg_id: "m1".into(),
                kind: MediaKind::Photo,
                force: false,
                now_ms: 1000,
                request_token: op_id + 100,
            },
        };

        let out_start = reduce(&mut state, request(1));
        assert!(matches!(
            out_start.effects.as_slice(),
            [Effect::MediaCacheLookup { flight_id: 1, .. }]
        ));

        // The row leaves the screen while its lookup is running.
        let out_cancel = reduce(
            &mut state,
            Input::Command(Command::CancelMediaResolve { request_token: 101 }),
        );
        assert!(matches!(
            out_cancel.effects.as_slice(),
            [Effect::CompleteOp {
                op_id: 1,
                result: OpResult::MediaResolution(MediaResolution::Unavailable),
                ..
            }]
        ));
        assert_eq!(state.media.known("c1|m1|photo"), None);

        // The next visible row joins the running flight instead of reading a stale verdict.
        let out_join = reduce(&mut state, request(2));
        assert!(out_join.effects.is_empty());

        let out_done = reduce(
            &mut state,
            Input::MediaCacheLookupDone {
                flight_id: 1,
                hit: Some(crate::media::MediaCacheHit {
                    path: "/cache/1.png".into(),
                    is_video: false,
                }),
            },
        );
        assert!(matches!(
            out_done.effects.as_slice(),
            [Effect::CompleteOp {
                op_id: 2,
                result: OpResult::MediaResolution(MediaResolution::File(_)),
                ..
            }]
        ));
        assert_eq!(
            state.media.known("c1|m1|photo"),
            Some(&MediaResolution::File("/cache/1.png".into()))
        );

        // A later lookup reuses the file (after the existence check), never an Unavailable.
        let out_later = reduce(&mut state, request(3));
        assert!(matches!(
            out_later.effects.as_slice(),
            [Effect::MediaCheckFileExists { .. }]
        ));
    }

    /// Main e38e729: wire video duration is milliseconds truncated to whole seconds
    /// (`ZaloWireParser.videoDurationSeconds`), also for the uploaded-video row.
    #[test]
    fn send_media_uploaded_video_duration_truncates_milliseconds() {
        let mut state = CoreState::default();
        let out_load = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 300,
                cmd: Command::SendMedia {
                    conv_id: "3001003".into(),
                    paths: vec!["/tmp/v.mp4".into()],
                    caption: String::new(),
                    now_ms: 1_700_000_020_000,
                },
            },
        );
        assert!(matches!(
            out_load.effects.as_slice(),
            [Effect::MediaLoadPersistedE2eeThreads { op_id: 300, .. }]
        ));
        let _ = reduce(
            &mut state,
            Input::MediaE2eeThreadsLoaded {
                op_id: 300,
                threads: Some(BTreeSet::new()),
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 300,
                now_ms: 1_700_000_000_000,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 4096,
                    media_type: Some("video".into()),
                },
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaVideoMetadataDone {
                op_id: 300,
                meta: crate::media::VideoMetadata {
                    duration_ms: 2600,
                    width: 1280,
                    height: 720,
                    has_thumb: true,
                },
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaUploadVideoDone {
                op_id: 300,
                now_ms: 1_700_000_000_000,
                result: Ok(crate::media::UploadedVideoResult {
                    url: "https://cdn.example/v.mp4".into(),
                    thumb_url: "https://cdn.example/t.jpg".into(),
                    msg_id: "m_video_dur".into(),
                    cli_msg_id: "c_video_dur".into(),
                    width: 1280,
                    height: 720,
                    duration_ms: 2600,
                }),
            },
        );
        let row = state
            .messages
            .windows
            .get("3001003")
            .and_then(|w| w.iter().find(|m| m.id == "m_video_dur"));
        assert!(matches!(
            row.map(|m| &m.kind),
            Some(Kind::Video { duration: 2, .. })
        ));
    }

    fn has_release(out: &ReduceOutput) -> bool {
        out.effects
            .iter()
            .any(|e| matches!(e, Effect::MediaReleaseOutgoingFile { .. }))
    }

    /// Review fix (PR #49): host effects are spawned separately, so a per-file
    /// `MediaReleaseOutgoingFile` could run after the next file's read and drop its staged
    /// bytes (0-byte upload). Within one op no release is emitted between files; exactly one
    /// release comes with the op's completion.
    #[test]
    fn multi_file_send_media_releases_staged_file_only_at_op_end() {
        let mut state = CoreState::default();
        let read = |size: i64, media_type: &str| Input::MediaOutgoingFileRead {
            op_id: 400,
            now_ms: 1_700_000_000_000,
            probe: OutgoingFileProbe {
                exists: true,
                is_dir: false,
                readable: true,
                size,
                media_type: Some(media_type.into()),
            },
        };
        let outs = vec![
            reduce(
                &mut state,
                Input::OpRequest {
                    op_id: 400,
                    cmd: Command::SendMedia {
                        conv_id: "g3001004".into(),
                        paths: vec![
                            "/tmp/a.jpg".into(),
                            "/tmp/missing.jpg".into(),
                            "/tmp/b.mp4".into(),
                            "/tmp/c.pdf".into(),
                        ],
                        caption: String::new(),
                        now_ms: 1_700_000_030_000,
                    },
                },
            ),
            reduce(&mut state, read(512, "image")),
            reduce(
                &mut state,
                Input::MediaImageDimensionsDone {
                    op_id: 400,
                    width: 10,
                    height: 10,
                },
            ),
            reduce(
                &mut state,
                Input::MediaUploadPhotoDone {
                    op_id: 400,
                    now_ms: 1_700_000_000_000,
                    result: Ok(crate::media::UploadedPhotoResult {
                        url: "https://cdn.example/a.jpg".into(),
                        msg_id: "m_a".into(),
                        cli_msg_id: "c_a".into(),
                        width: 10,
                        height: 10,
                    }),
                },
            ),
            // The second file cannot be read; the op moves on without releasing.
            reduce(
                &mut state,
                Input::MediaOutgoingFileRead {
                    op_id: 400,
                    now_ms: 1_700_000_000_000,
                    probe: OutgoingFileProbe {
                        exists: false,
                        is_dir: false,
                        readable: false,
                        size: 0,
                        media_type: None,
                    },
                },
            ),
            reduce(&mut state, read(4096, "video")),
            reduce(
                &mut state,
                Input::MediaVideoMetadataDone {
                    op_id: 400,
                    meta: crate::media::VideoMetadata {
                        duration_ms: 1000,
                        width: 10,
                        height: 10,
                        has_thumb: false,
                    },
                },
            ),
            reduce(
                &mut state,
                Input::MediaUploadVideoDone {
                    op_id: 400,
                    now_ms: 1_700_000_000_000,
                    result: Err(crate::media::UploadFileError::Other("upload failed".into())),
                },
            ),
            reduce(&mut state, read(1024, "file")),
        ];
        for (i, out) in outs.iter().enumerate() {
            assert!(!has_release(out), "release emitted mid-op at step {i}");
        }
        // The read after an upload goes out with no release alongside it.
        assert!(
            outs[3]
                .effects
                .iter()
                .any(|e| matches!(e, Effect::MediaReadOutgoingFile { op_id: 400, .. }))
        );

        let out_last = reduce(
            &mut state,
            Input::MediaUploadFileDone {
                op_id: 400,
                now_ms: 1_700_000_000_000,
                result: Ok(crate::media::UploadedFileResult {
                    url: "https://cdn.example/c.pdf".into(),
                    msg_id: "m_c".into(),
                    cli_msg_id: "c_c".into(),
                }),
            },
        );
        let releases = out_last
            .effects
            .iter()
            .filter(|e| matches!(e, Effect::MediaReleaseOutgoingFile { op_id: 400 }))
            .count();
        assert_eq!(releases, 1);
        assert!(out_last.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 400,
                result: OpResult::ComposerOutcome(ComposerOutcome::Done),
                ..
            }
        )));
    }

    /// Review fix (PR #49): the Swift caller cancels by `request_token`. A queued flight whose
    /// only waiter left is dropped and never starts (old `MediaResolver` behavior); tokens of
    /// completed ops are forgotten.
    #[test]
    fn cancel_by_request_token_drops_a_queued_flight() {
        let mut state = CoreState::default();
        state.media.max_concurrent = 1;
        seed_photo(&mut state, "c1", "m1", "https://cdn.example/1.png");
        seed_photo(&mut state, "c1", "m2", "https://cdn.example/2.png");
        let request = |op_id: u64, msg_id: &str, request_token: u64| Input::OpRequest {
            op_id,
            cmd: Command::ResolveMedia {
                conv_id: "c1".into(),
                msg_id: msg_id.into(),
                kind: MediaKind::Photo,
                force: false,
                now_ms: 1000,
                request_token,
            },
        };

        let out_a = reduce(&mut state, request(1, "m1", 11));
        assert!(matches!(
            out_a.effects.as_slice(),
            [Effect::MediaCacheLookup { flight_id: 1, .. }]
        ));
        let out_b = reduce(&mut state, request(2, "m2", 12));
        assert!(out_b.effects.is_empty());
        assert_eq!(state.media.queued_count(), 1);

        // Unknown token: nothing happens.
        let out_unknown = reduce(
            &mut state,
            Input::Command(Command::CancelMediaResolve { request_token: 99 }),
        );
        assert!(out_unknown.effects.is_empty());

        let out_cancel = reduce(
            &mut state,
            Input::Command(Command::CancelMediaResolve { request_token: 12 }),
        );
        assert!(matches!(
            out_cancel.effects.as_slice(),
            [Effect::CompleteOp {
                op_id: 2,
                result: OpResult::MediaResolution(MediaResolution::Unavailable),
                ..
            }]
        ));
        assert_eq!(state.media.queued_count(), 0);
        assert_eq!(state.media.known("c1|m2|photo"), None);

        // Flight A finishes: m2 never starts and the slot is free again.
        let out_done = reduce(
            &mut state,
            Input::MediaCacheLookupDone {
                flight_id: 1,
                hit: Some(crate::media::MediaCacheHit {
                    path: "/cache/1.png".into(),
                    is_video: false,
                }),
            },
        );
        assert!(matches!(
            out_done.effects.as_slice(),
            [Effect::CompleteOp { op_id: 1, .. }]
        ));
        assert_eq!(state.media.running, 0);
        assert!(state.media.resolve_tokens.is_empty());
    }

    /// Review fix (PR #49): when the persisted E2EE threads cannot be read on a cold-start 1-1
    /// send, the send fails closed with the generic text instead of going out unencrypted, and
    /// the next send tries the load again.
    #[test]
    fn unreadable_persisted_e2ee_threads_fail_the_send_closed() {
        let mut state = CoreState::default();
        let send = |op_id: u64| Input::OpRequest {
            op_id,
            cmd: Command::SendMedia {
                conv_id: "3001006".into(),
                paths: vec!["/tmp/p.jpg".into()],
                caption: String::new(),
                now_ms: 1_700_000_040_000,
            },
        };
        let out_load = reduce(&mut state, send(500));
        assert!(matches!(
            out_load.effects.as_slice(),
            [Effect::MediaLoadPersistedE2eeThreads { op_id: 500, .. }]
        ));
        let out_none = reduce(
            &mut state,
            Input::MediaE2eeThreadsLoaded {
                op_id: 500,
                threads: None,
            },
        );
        assert!(
            !out_none
                .effects
                .iter()
                .any(|e| matches!(e, Effect::MediaReadOutgoingFile { .. }))
        );
        assert!(out_none.effects.iter().any(|e| matches!(
            e,
            Effect::CompleteOp {
                op_id: 500,
                result: OpResult::ComposerOutcome(ComposerOutcome::Failed(text)),
                ..
            } if text == COMPOSER_GENERIC_FAILURE
        )));
        assert!(!state.send.e2ee_threads_loaded);
        assert!(state.media.pending_send_media.is_empty());

        // The next send asks again.
        let out_retry = reduce(&mut state, send(501));
        assert!(matches!(
            out_retry.effects.as_slice(),
            [Effect::MediaLoadPersistedE2eeThreads { op_id: 501, .. }]
        ));
    }

    /// Review fix (PR #49): a load that outlives its send (logout/reset drained the op) must not
    /// inject the old account's threads.
    #[test]
    fn e2ee_threads_loaded_for_a_drained_op_is_ignored() {
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 510,
                cmd: Command::SendFiles {
                    conv_id: "3001007".into(),
                    paths: vec!["/tmp/d.pdf".into()],
                    now_ms: 1_700_000_050_000,
                },
            },
        );
        let _ = reduce(&mut state, Input::Command(Command::ResetMedia));
        let mut old = BTreeSet::new();
        old.insert("3001007".to_owned());
        let out = reduce(
            &mut state,
            Input::MediaE2eeThreadsLoaded {
                op_id: 510,
                threads: Some(old),
            },
        );
        assert!(out.effects.is_empty());
        assert!(!state.send.e2ee_threads_loaded);
        assert!(state.send.e2ee_threads.is_empty());
    }

    /// Review fix (PR #49): each file's optimistic row is stamped when that file was read, and
    /// each sent row when its upload finished (old Swift per-file `nowMs()`), not with the
    /// send's start time.
    #[test]
    fn send_files_stamps_each_file_at_its_own_step_time() {
        let mut state = CoreState::default();
        let file_read = |now_ms: i64| Input::MediaOutgoingFileRead {
            op_id: 600,
            probe: OutgoingFileProbe {
                exists: true,
                is_dir: false,
                readable: true,
                size: 10,
                media_type: None,
            },
            now_ms,
        };
        let uploaded = |n: u32, now_ms: i64| Input::MediaUploadFileDone {
            op_id: 600,
            result: Ok(crate::media::UploadedFileResult {
                url: format!("https://cdn.example/f{n}.pdf"),
                msg_id: format!("m_f{n}"),
                cli_msg_id: String::new(),
            }),
            now_ms,
        };
        let date_of = |state: &CoreState, id: &str| {
            state
                .messages
                .windows
                .get("g3001009")
                .and_then(|w| w.iter().find(|m| m.id == id))
                .map(|m| m.date_ms)
        };
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 600,
                cmd: Command::SendFiles {
                    conv_id: "g3001009".into(),
                    paths: vec!["/tmp/f1.pdf".into(), "/tmp/f2.pdf".into()],
                    now_ms: 1_000,
                },
            },
        );
        let _ = reduce(&mut state, file_read(2_000));
        let _ = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 600,
                client_id: 7001,
            },
        );
        assert_eq!(date_of(&state, "7001"), Some(2_000));
        let _ = reduce(&mut state, uploaded(1, 3_000));
        assert_eq!(date_of(&state, "m_f1"), Some(3_000));

        let _ = reduce(&mut state, file_read(4_000));
        let _ = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 600,
                client_id: 7002,
            },
        );
        assert_eq!(date_of(&state, "7002"), Some(4_000));
        let _ = reduce(&mut state, uploaded(2, 5_000));
        assert_eq!(date_of(&state, "m_f2"), Some(5_000));
        assert_eq!(date_of(&state, "m_f1"), Some(3_000));
    }

    /// Logging out cancels a pending media send once and releases its staged file once
    /// (`reset_media` ran twice after a merge; PR #49 review).
    #[test]
    fn log_out_cancels_a_pending_media_send_once() {
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 700,
                cmd: Command::SendMedia {
                    conv_id: "g3001010".into(),
                    paths: vec!["/tmp/p.jpg".into()],
                    caption: String::new(),
                    now_ms: 1_700_000_060_000,
                },
            },
        );
        let out = reduce(&mut state, Input::Command(Command::LogOut));
        let cancels = out
            .effects
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::CompleteOp {
                        op_id: 700,
                        result: OpResult::ComposerOutcome(ComposerOutcome::Cancelled),
                        ..
                    }
                )
            })
            .count();
        let releases = out
            .effects
            .iter()
            .filter(|e| matches!(e, Effect::MediaReleaseOutgoingFile { op_id: 700 }))
            .count();
        assert_eq!((cancels, releases), (1, 1));
    }

    /// Each upload failure gives one engine.log line, from the core, and it carries shapes only
    /// (the Swift host no longer writes its own copy; PR #49 review).
    #[test]
    fn upload_file_failure_logs_one_shape_only_line() {
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 800,
                cmd: Command::SendFiles {
                    conv_id: "g3001011".into(),
                    paths: vec!["/tmp/f.pdf".into()],
                    now_ms: 1_700_000_070_000,
                },
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 800,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 10,
                    media_type: None,
                },
                now_ms: 1_700_000_070_001,
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 800,
                client_id: 7101,
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaUploadFileDone {
                op_id: 800,
                result: Err(crate::media::UploadFileError::Session {
                    code: -108,
                    message: "server says private words".into(),
                }),
                now_ms: 1_700_000_070_002,
            },
        );
        let logs: Vec<&String> = out
            .effects
            .iter()
            .filter_map(|e| match e {
                Effect::EngineLog(line) => Some(line),
                _ => None,
            })
            .collect();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].starts_with("sendFiles failed: "));
        assert!(!logs[0].contains("private words"));
    }

    fn media_read(op_id: u64, media_type: &str) -> Input {
        Input::MediaOutgoingFileRead {
            op_id,
            probe: OutgoingFileProbe {
                exists: true,
                is_dir: false,
                readable: true,
                size: 64,
                media_type: Some(media_type.into()),
            },
            now_ms: 1_700_000_080_000,
        }
    }

    fn start_send_media(state: &mut CoreState, op_id: u64, conv_id: &str, e2ee: bool, n: usize) {
        state.send.e2ee_threads_loaded = true;
        if e2ee {
            state.send.e2ee_threads.insert(conv_id.to_owned());
        }
        let paths = (0..n).map(|i| format!("/tmp/m{i}")).collect();
        let _ = reduce(
            state,
            Input::OpRequest {
                op_id,
                cmd: Command::SendMedia {
                    conv_id: conv_id.into(),
                    paths,
                    caption: String::new(),
                    now_ms: 1_700_000_080_000,
                },
            },
        );
    }

    fn fail_photo(
        state: &mut CoreState,
        op_id: u64,
        err: crate::media::UploadFileError,
    ) -> ReduceOutput {
        let _ = reduce(state, media_read(op_id, "image"));
        let _ = reduce(
            state,
            Input::MediaImageDimensionsDone {
                op_id,
                width: 1,
                height: 1,
            },
        );
        reduce(
            state,
            Input::MediaUploadPhotoDone {
                op_id,
                result: Err(err),
                now_ms: 1_700_000_080_001,
            },
        )
    }

    fn outcome_of(out: &ReduceOutput, op_id: u64) -> Option<ComposerOutcome> {
        out.effects.iter().find_map(|e| match e {
            Effect::CompleteOp {
                op_id: id,
                result: OpResult::ComposerOutcome(o),
                ..
            } if *id == op_id => Some(o.clone()),
            _ => None,
        })
    }

    fn card_of(out: &ReduceOutput) -> Option<String> {
        out.effects.iter().find_map(|e| match e {
            Effect::Host(HostCall::ShowCard { text, .. }) => Some(text.clone()),
            _ => None,
        })
    }

    const NO_SESSION: &str = "Chưa có phiên mã hóa đầu cuối với người nhận.";

    /// User-decisions item 25 (30/11): an E2EE photo that fails for a specific reason ends the
    /// send with that reason, not the generic text; the log line carries shapes only.
    #[test]
    fn e2ee_photo_failure_shows_the_specific_reason() {
        let mut state = CoreState::default();
        start_send_media(&mut state, 900, "3001012", true, 1);
        let out = fail_photo(
            &mut state,
            900,
            crate::media::UploadFileError::Session {
                code: -1,
                message: NO_SESSION.into(),
            },
        );
        assert_eq!(
            outcome_of(&out, 900),
            Some(ComposerOutcome::Failed(NO_SESSION.to_owned()))
        );
        let log = out.effects.iter().find_map(|e| match e {
            Effect::EngineLog(line) => Some(line.clone()),
            _ => None,
        });
        assert!(
            log.as_deref()
                .is_some_and(|l| l.starts_with("sendMedia failed: "))
        );
        assert!(log.as_deref().is_some_and(|l| !l.contains("phiên")));
    }

    /// Official `_sendPhoto` sends `desc: title`: the caption goes to the photo upload (E2EE
    /// encrypts it with the other values) and becomes the sent photo's text.
    #[test]
    fn photo_caption_is_sent_as_desc_and_kept_as_text() {
        let mut state = CoreState::default();
        state.send.e2ee_threads_loaded = true;
        state.send.e2ee_threads.insert("3001020".to_owned());
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 910,
                cmd: Command::SendMedia {
                    conv_id: "3001020".into(),
                    paths: vec!["/tmp/m0".into()],
                    caption: "Ảnh hôm qua".into(),
                    now_ms: 1_700_000_080_000,
                },
            },
        );
        let _ = reduce(&mut state, media_read(910, "image"));
        let out = reduce(
            &mut state,
            Input::MediaImageDimensionsDone {
                op_id: 910,
                width: 4,
                height: 3,
            },
        );
        assert!(matches!(
            out.effects.as_slice(),
            [Effect::MediaUploadPhoto { is_e2ee: true, desc, .. }] if desc == "Ảnh hôm qua"
        ));
        let _ = reduce(
            &mut state,
            Input::MediaUploadPhotoDone {
                op_id: 910,
                now_ms: 1_700_000_080_001,
                result: Ok(crate::media::UploadedPhotoResult {
                    url: "https://cdn.example/p.jpg".into(),
                    msg_id: "m_cap".into(),
                    cli_msg_id: "c_cap".into(),
                    width: 4,
                    height: 3,
                }),
            },
        );
        let sent = state
            .messages
            .windows
            .get("3001020")
            .and_then(|list| list.iter().find(|m| m.id == "m_cap").cloned());
        assert_eq!(sent.map(|m| m.text), Some("Ảnh hôm qua".to_owned()));
    }

    /// Item 25 for video: an E2EE video failing on the network after a photo went out shows the
    /// reason as a card and the send is done, the same surface `send_files` uses.
    #[test]
    fn e2ee_video_failure_after_a_sent_photo_shows_a_card() {
        let mut state = CoreState::default();
        start_send_media(&mut state, 901, "3001013", true, 2);
        let _ = reduce(&mut state, media_read(901, "image"));
        let _ = reduce(
            &mut state,
            Input::MediaImageDimensionsDone {
                op_id: 901,
                width: 1,
                height: 1,
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaUploadPhotoDone {
                op_id: 901,
                result: Ok(crate::media::UploadedPhotoResult {
                    url: "https://cdn.example/p.jpg".into(),
                    msg_id: "m_p".into(),
                    cli_msg_id: "c_p".into(),
                    width: 1,
                    height: 1,
                }),
                now_ms: 1_700_000_080_002,
            },
        );
        let _ = reduce(&mut state, media_read(901, "video"));
        let _ = reduce(
            &mut state,
            Input::MediaVideoMetadataDone {
                op_id: 901,
                meta: crate::media::VideoMetadata {
                    duration_ms: 1000,
                    width: 1,
                    height: 1,
                    has_thumb: true,
                },
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaUploadVideoDone {
                op_id: 901,
                result: Err(crate::media::UploadFileError::Network),
                now_ms: 1_700_000_080_003,
            },
        );
        assert_eq!(outcome_of(&out, 901), Some(ComposerOutcome::Done));
        assert_eq!(
            card_of(&out).as_deref(),
            Some("Không có kết nối mạng. Vui lòng kiểm tra và thử lại.")
        );
    }

    /// Non-E2EE photo failures and E2EE failures without a specific text keep the generic
    /// failure (item 25 only adds the specific E2EE reason).
    #[test]
    fn non_e2ee_or_unspecific_media_failures_keep_the_generic_text() {
        let mut state = CoreState::default();
        start_send_media(&mut state, 902, "3001014", false, 1);
        let out = fail_photo(
            &mut state,
            902,
            crate::media::UploadFileError::Session {
                code: -1,
                message: NO_SESSION.into(),
            },
        );
        assert_eq!(
            outcome_of(&out, 902),
            Some(ComposerOutcome::Failed(COMPOSER_GENERIC_FAILURE.to_owned()))
        );
        assert_eq!(card_of(&out), None);

        let mut state = CoreState::default();
        start_send_media(&mut state, 903, "3001015", true, 1);
        let out = fail_photo(
            &mut state,
            903,
            crate::media::UploadFileError::Other(String::new()),
        );
        assert_eq!(
            outcome_of(&out, 903),
            Some(ComposerOutcome::Failed(COMPOSER_GENERIC_FAILURE.to_owned()))
        );
    }

    /// Review residual (PR #49): a cancel that reaches the core before its `ResolveMedia`
    /// still drops it; the remembered set stays bounded.
    #[test]
    fn cancel_before_its_request_still_drops_the_lookup() {
        let mut state = CoreState::default();
        seed_photo(&mut state, "c1", "m1", "https://cdn.example/1.png");
        let _ = reduce(
            &mut state,
            Input::Command(Command::CancelMediaResolve { request_token: 41 }),
        );
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 40,
                cmd: Command::ResolveMedia {
                    conv_id: "c1".into(),
                    msg_id: "m1".into(),
                    kind: MediaKind::Photo,
                    force: false,
                    now_ms: 1000,
                    request_token: 41,
                },
            },
        );
        assert!(matches!(
            out.effects.as_slice(),
            [Effect::CompleteOp {
                op_id: 40,
                result: OpResult::MediaResolution(MediaResolution::Unavailable),
                ..
            }]
        ));
        assert_eq!(state.media.running, 0);
        assert!(state.media.cancelled_resolve_tokens.is_empty());
        assert_eq!(state.media.known("c1|m1|photo"), None);

        for token in 1..=(crate::media::MEDIA_CANCELLED_TOKENS_CAP as u64 + 10) {
            let _ = reduce(
                &mut state,
                Input::Command(Command::CancelMediaResolve {
                    request_token: 1_000 + token,
                }),
            );
        }
        assert_eq!(
            state.media.cancelled_resolve_tokens.len(),
            crate::media::MEDIA_CANCELLED_TOKENS_CAP
        );
    }

    /// ADR-035 (user-decisions item 27): the official limit replaces Olaz's old
    /// `max(cloud.plan.fileLimit, 100 MB)` (live check 30/11 refused 150 MB on a free plan).
    /// Default 300 MB; the server's `max_size_share_file_v3` overrides; a paid plan reaches the
    /// zCloud maximum only on the multi-site path; the refusal text is the official toast.
    #[test]
    fn send_files_limit_is_the_official_server_limit() {
        let read = |op_id: u64, size: i64| Input::MediaOutgoingFileRead {
            op_id,
            probe: OutgoingFileProbe {
                exists: true,
                is_dir: false,
                readable: true,
                size,
                media_type: None,
            },
            now_ms: 1_700_000_090_000,
        };
        let send = |op_id: u64| Input::OpRequest {
            op_id,
            cmd: Command::SendFiles {
                conv_id: "g3001016".into(),
                paths: vec!["/tmp/big.zip".into()],
                now_ms: 1_700_000_090_000,
            },
        };
        let mib = 1_048_576_i64;
        let settings = |state: &mut CoreState, payload: serde_json::Value| {
            let _ = reduce(
                state,
                Input::ServerSettingsReceived {
                    source: olaz_net::ServerSettingsSource::LoginInfo,
                    payload: payload.as_object().cloned().unwrap_or_default(),
                },
            );
        };

        // No server setting, free plan or none: 150 MB goes to the upload, 301 MB is refused.
        for plan in [None, Some(crate::cloud::CloudPlan::default_free(0))] {
            let mut state = CoreState::default();
            state.cloud.snapshot.plan = plan;
            let _ = reduce(&mut state, send(1000));
            let out = reduce(&mut state, read(1000, 150 * mib));
            assert!(matches!(
                out.effects.as_slice(),
                [Effect::MediaAllocClientId { op_id: 1000 }]
            ));
            let _ = reduce(&mut state, send(1001));
            let out = reduce(&mut state, read(1001, 301 * mib));
            assert_eq!(
                outcome_of(&out, 1001),
                Some(ComposerOutcome::Failed(
                    "Không thể gửi file có kích thước vượt giới hạn 300 MB.".to_owned()
                ))
            );
        }

        // The server limit applies whatever the cloud plan says.
        let mut state = CoreState::default();
        let mut paid = crate::cloud::CloudPlan::default_free(0);
        paid.kind = crate::cloud::CloudPlanKind::Paid;
        paid.file_limit = 1_073_741_824;
        state.cloud.snapshot.plan = Some(paid);
        settings(
            &mut state,
            serde_json::json!({"data": {"settings": {"sharefile": {"max_size_share_file_v3": 100}}}}),
        );
        let _ = reduce(&mut state, send(1002));
        let out = reduce(&mut state, read(1002, 150 * mib));
        assert_eq!(
            outcome_of(&out, 1002),
            Some(ComposerOutcome::Failed(
                "Không thể gửi file có kích thước vượt giới hạn 100 MB.".to_owned()
            ))
        );

        // Paid on the multi-site path: the zCloud maximum (1 GB).
        settings(
            &mut state,
            serde_json::json!({"data": {"settings": {"features": {"multi_site_upload": {"enable_multi_site_api": true}}}}}),
        );
        let _ = reduce(&mut state, send(1003));
        let out = reduce(&mut state, read(1003, 1025 * mib));
        assert_eq!(
            outcome_of(&out, 1003),
            Some(ComposerOutcome::Failed(
                "Không thể gửi file có kích thước vượt giới hạn 1 GB.".to_owned()
            ))
        );
        let _ = reduce(&mut state, send(1004));
        let out = reduce(&mut state, read(1004, 900 * mib));
        assert!(matches!(
            out.effects.as_slice(),
            [Effect::MediaAllocClientId { op_id: 1004 }]
        ));
    }

    /// ADR-035 D4 (official `Cancelled` bubble @2237163): a cancelled upload keeps its row as
    /// failed, shows no failure text, and "Gửi lại" drops that row and sends the file again.
    #[test]
    fn a_sent_encrypted_gif_is_shown_and_stored() {
        let mut state = CoreState::default();
        let cmd = Command::RecordSentGif {
            conv_id: "7".into(),
            msg_id: "55".into(),
            cli_id: "1".into(),
            url: "https://g/a.gif".into(),
            now_ms: 1_700_000_100_000,
        };
        let out = reduce(&mut state, Input::OpRequest { op_id: 1, cmd });
        let row = &state.messages.windows["7"][0];
        assert!(row.is_mine && row.is_e2ee && matches!(row.kind, Kind::Gif { .. }));
        assert!(
            out.effects
                .iter()
                .any(|e| matches!(e, Effect::Store(StoreOp::SaveMessages { .. })))
        );
    }

    #[test]
    fn cancelled_upload_keeps_the_row_and_resend_sends_the_file_again() {
        let conv = "g3001020";
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2000,
                cmd: Command::SendFiles {
                    conv_id: conv.into(),
                    paths: vec!["/tmp/big.zip".into()],
                    now_ms: 1_700_000_100_000,
                },
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 2000,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 150 * 1_048_576,
                    media_type: None,
                },
                now_ms: 1_700_000_100_000,
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 2000,
                client_id: 5_001_300_000_001,
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaUploadFileDone {
                op_id: 2000,
                result: Err(crate::media::UploadFileError::Cancelled),
                now_ms: 1_700_000_100_500,
            },
        );
        assert_eq!(outcome_of(&out, 2000), Some(ComposerOutcome::Cancelled));
        assert_eq!(card_of(&out), None);
        assert!(out.dirty.contains(&DirtyKey::CancelledUploads));
        let row = state
            .messages
            .windows
            .get(conv)
            .and_then(|l| l.iter().find(|m| m.id == "5001300000001").cloned());
        assert_eq!(row.map(|m| m.status), Some(Status::Failed));
        assert!(state.media.cancelled_uploads.contains_key("5001300000001"));

        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2001,
                cmd: Command::ResendCancelledUpload {
                    conv_id: conv.into(),
                    cli_id: "5001300000001".into(),
                    now_ms: 1_700_000_200_000,
                },
            },
        );
        assert!(state.media.cancelled_uploads.is_empty());
        assert!(
            state
                .messages
                .windows
                .get(conv)
                .is_none_or(|l| l.iter().all(|m| m.id != "5001300000001"))
        );
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::MediaReadOutgoingFile { op_id: 2001, path, .. } if path == "/tmp/big.zip"
        )));
        // A second "Gửi lại" on the same row does nothing.
        let out = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2002,
                cmd: Command::ResendCancelledUpload {
                    conv_id: conv.into(),
                    cli_id: "5001300000001".into(),
                    now_ms: 1_700_000_200_001,
                },
            },
        );
        assert_eq!(outcome_of(&out, 2002), Some(ComposerOutcome::Cancelled));
    }

    /// ADR-035 review #12: the official `checkValidFile` covers every file send, so a non-image,
    /// non-video file sent through `send_media` gets the same limit and refusal text.
    #[test]
    fn send_media_file_branch_applies_the_official_limit() {
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2100,
                cmd: Command::SendMedia {
                    conv_id: "g3001030".into(),
                    paths: vec!["/tmp/huge.iso".into()],
                    caption: String::new(),
                    now_ms: 1_700_000_300_000,
                },
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 2100,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 301 * 1_048_576,
                    media_type: Some("file".into()),
                },
                now_ms: 1_700_000_300_000,
            },
        );
        assert!(
            !out.effects
                .iter()
                .any(|e| matches!(e, Effect::MediaUploadFile { .. })),
            "nothing is uploaded"
        );
        assert_eq!(
            outcome_of(&out, 2100),
            Some(ComposerOutcome::Failed(
                "Không thể gửi file có kích thước vượt giới hạn 300 MB.".to_owned()
            ))
        );
    }

    /// Live 01/12: a `.mov` over 1 GB dropped on a chat went to `video/file/upload` and the server
    /// refused every chunk. The official client runs `_checkValidFile(e, !0)` on every dropped or
    /// picked file before any upload (`_uploadDragFile` char@5023747, photo picker char@4975994),
    /// videos and photos included: the same limit and text as a file, and nothing is read,
    /// measured or uploaded.
    #[test]
    fn send_media_refuses_an_over_limit_video_or_photo_before_any_upload() {
        let mb = 1_048_576_i64;
        let live_login = serde_json::json!({
            "error_code": 0,
            "data": {"settings": {"sharefile": {"max_size_share_file_v3": 1024, "chunk_size_file": 256000}}}
        });
        for (op_id, path, media_type) in [
            (2150_u64, "/tmp/clip.mov", Some("video")),
            (2151, "/tmp/clip.mp4", None),
            (2152, "/tmp/scan.png", Some("image")),
        ] {
            let mut state = CoreState::default();
            let _ = reduce(
                &mut state,
                Input::ServerSettingsReceived {
                    source: olaz_net::ServerSettingsSource::LoginInfo,
                    payload: live_login.as_object().cloned().unwrap_or_default(),
                },
            );
            // A loaded list (another chat is E2EE), so this 1-1 send reads at once.
            let _ = reduce(
                &mut state,
                Input::Command(Command::SetE2eeThreads(
                    std::iter::once("3009999".to_owned()).collect(),
                )),
            );
            let _ = reduce(
                &mut state,
                Input::OpRequest {
                    op_id,
                    cmd: Command::SendMedia {
                        conv_id: "3001060".into(),
                        paths: vec![path.into()],
                        caption: String::new(),
                        now_ms: 1_700_000_500_000,
                    },
                },
            );
            let out = reduce(
                &mut state,
                Input::MediaOutgoingFileRead {
                    op_id,
                    probe: OutgoingFileProbe {
                        exists: true,
                        is_dir: false,
                        readable: true,
                        size: 1536 * mb,
                        media_type: media_type.map(str::to_owned),
                    },
                    now_ms: 1_700_000_500_000,
                },
            );
            assert!(
                !out.effects.iter().any(|e| matches!(
                    e,
                    Effect::MediaVideoMetadata { .. }
                        | Effect::MediaImageDimensions { .. }
                        | Effect::MediaUploadFile { .. }
                        | Effect::MediaUploadPhoto { .. }
                        | Effect::MediaUploadVideo { .. }
                )),
                "{path}: nothing is measured or uploaded"
            );
            assert_eq!(
                outcome_of(&out, op_id),
                Some(ComposerOutcome::Failed(
                    "Không thể gửi file có kích thước vượt giới hạn 1 GB.".to_owned()
                )),
                "{path}"
            );
            let logs: Vec<&String> = out
                .effects
                .iter()
                .filter_map(|e| match e {
                    Effect::EngineLog(line) if line.starts_with("file refused:") => Some(line),
                    _ => None,
                })
                .collect();
            assert_eq!(logs.len(), 1, "{path}: one refusal line");
            assert!(logs[0].contains("reason=too_large"), "{}", logs[0]);
            assert!(
                !logs[0].contains("clip") && !logs[0].contains("scan"),
                "{}",
                logs[0]
            );
        }
    }

    /// ADR-035 review #1: "Gửi lại" decides E2EE when it resends. A file cancelled in a plain
    /// 1-1 chat that has become E2EE since goes up encrypted (`is_e2ee: true`), never plaintext.
    #[test]
    fn resend_after_the_chat_became_e2ee_uploads_encrypted() {
        let conv = "3001040";
        let cli = "5001400000001";
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::Command(Command::SetE2eeThreads(std::collections::BTreeSet::new())),
        );
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2200,
                cmd: Command::SendFiles {
                    conv_id: conv.into(),
                    paths: vec!["/tmp/plan.pdf".into()],
                    now_ms: 1_700_000_400_000,
                },
            },
        );
        let read = |op_id: u64| Input::MediaOutgoingFileRead {
            op_id,
            probe: OutgoingFileProbe {
                exists: true,
                is_dir: false,
                readable: true,
                size: 2048,
                media_type: None,
            },
            now_ms: 1_700_000_400_000,
        };
        let _ = reduce(&mut state, read(2200));
        let out = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 2200,
                client_id: 5_001_400_000_001,
            },
        );
        assert!(
            out.effects
                .iter()
                .any(|e| matches!(e, Effect::MediaUploadFile { is_e2ee: false, .. }))
        );
        let _ = reduce(
            &mut state,
            Input::MediaUploadFileDone {
                op_id: 2200,
                result: Err(crate::media::UploadFileError::Cancelled),
                now_ms: 1_700_000_400_100,
            },
        );

        // The peer turns on E2EE; the host seeds the threads before "Gửi lại".
        let _ = reduce(
            &mut state,
            Input::Command(Command::SetE2eeThreads(
                std::iter::once(conv.to_owned()).collect(),
            )),
        );
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2201,
                cmd: Command::ResendCancelledUpload {
                    conv_id: conv.into(),
                    cli_id: cli.into(),
                    now_ms: 1_700_000_500_000,
                },
            },
        );
        let _ = reduce(&mut state, read(2201));
        let out = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 2201,
                client_id: 5_001_400_000_002,
            },
        );
        assert!(
            out.effects
                .iter()
                .any(|e| matches!(e, Effect::MediaUploadFile { is_e2ee: true, .. })),
            "{:?}",
            out.effects
        );
    }

    /// Live report 01/12: a ~400 MB drag-and-drop was refused with "… vượt giới hạn 1 GB." on an
    /// account whose login settings are `sharefile.max_size_share_file_v3=1024`,
    /// `chunk_size_file=256000`, no `multi_site_upload`. With those exact settings 400 MB must
    /// pass on every send path, with or without a cloud plan.
    #[test]
    fn four_hundred_mb_passes_with_the_live_account_settings_on_every_path() {
        let mb = 1_048_576_i64;
        let live_login = serde_json::json!({
            "error_code": 0,
            "data": {"settings": {"sharefile": {"max_size_share_file_v3": 1024, "chunk_size_file": 256000}}}
        });
        let probe = |size: i64, media_type: Option<&str>| OutgoingFileProbe {
            exists: true,
            is_dir: false,
            readable: true,
            size,
            media_type: media_type.map(str::to_owned),
        };
        for plan in [
            None,
            Some(crate::cloud::CloudPlan::default_free(0)),
            Some({
                let mut p = crate::cloud::CloudPlan::default_free(0);
                p.kind = crate::cloud::CloudPlanKind::Paid;
                p
            }),
        ] {
            for conv in ["3001050", "g3001050"] {
                let mut state = CoreState::default();
                state.cloud.snapshot.plan = plan.clone();
                let _ = reduce(
                    &mut state,
                    Input::Command(Command::SetE2eeThreads(std::collections::BTreeSet::new())),
                );
                let _ = reduce(
                    &mut state,
                    Input::ServerSettingsReceived {
                        source: olaz_net::ServerSettingsSource::LoginInfo,
                        payload: live_login.as_object().cloned().unwrap_or_default(),
                    },
                );
                assert_eq!(state.session.upload_settings.max_file_size_mb, 1024);

                // send_files (attach button and Finder drag-and-drop of a non-media file).
                let _ = reduce(
                    &mut state,
                    Input::OpRequest {
                        op_id: 2300,
                        cmd: Command::SendFiles {
                            conv_id: conv.into(),
                            paths: vec!["/Users/x/Downloads/big.zip".into()],
                            now_ms: 1_700_000_600_000,
                        },
                    },
                );
                let out = reduce(
                    &mut state,
                    Input::MediaOutgoingFileRead {
                        op_id: 2300,
                        probe: probe(400 * mb, None),
                        now_ms: 1_700_000_600_000,
                    },
                );
                assert!(
                    matches!(
                        out.effects.as_slice(),
                        [Effect::MediaAllocClientId { op_id: 2300 }]
                    ),
                    "send_files {conv} {:?}: {:?}",
                    plan.as_ref().map(|p| p.kind),
                    outcome_of(&out, 2300)
                );

                // send_media's file branch ("Ảnh hoặc Video" picker with a plain file).
                let _ = reduce(
                    &mut state,
                    Input::OpRequest {
                        op_id: 2301,
                        cmd: Command::SendMedia {
                            conv_id: conv.into(),
                            paths: vec!["/Users/x/Downloads/big.zip".into()],
                            caption: String::new(),
                            now_ms: 1_700_000_600_000,
                        },
                    },
                );
                let out = reduce(
                    &mut state,
                    Input::MediaOutgoingFileRead {
                        op_id: 2301,
                        probe: probe(400 * mb, Some("file")),
                        now_ms: 1_700_000_600_000,
                    },
                );
                assert!(
                    out.effects
                        .iter()
                        .any(|e| matches!(e, Effect::MediaUploadFile { op_id: 2301, .. })),
                    "send_media {conv}: {:?}",
                    outcome_of(&out, 2301)
                );
            }
        }
    }

    /// Live report 01/12: every refused outgoing file writes one shape-only line (path, reason,
    /// sizes in bytes and MB, the limit and where it came from), so a refusal is diagnosable.
    #[test]
    fn every_refusal_writes_a_shape_only_log_line() {
        let mb = 1_048_576_i64;
        let refusal_lines = |out: &ReduceOutput| -> Vec<String> {
            out.effects
                .iter()
                .filter_map(|e| match e {
                    Effect::EngineLog(l) if l.starts_with("file refused:") => Some(l.clone()),
                    _ => None,
                })
                .collect()
        };
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::ServerSettingsReceived {
                source: olaz_net::ServerSettingsSource::LoginInfo,
                payload: serde_json::json!({"data": {"settings": {"sharefile": {"max_size_share_file_v3": 1024}}}})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            },
        );
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2400,
                cmd: Command::SendFiles {
                    conv_id: "g3001060".into(),
                    paths: vec!["/tmp/a.bin".into(), "/tmp/folder".into()],
                    now_ms: 1_700_000_700_000,
                },
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 2400,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 1100 * mb,
                    media_type: None,
                },
                now_ms: 1_700_000_700_000,
            },
        );
        assert_eq!(
            refusal_lines(&out),
            vec![
                "file refused: path=send_files reason=too_large size_bytes=1153433600 size_mb=1100 \
                 limit_bytes=1073741824 limit_mb=1024 limit_from=server max_file_size_mb=1024 \
                 zcloud_mb=1024 paid=false multi_site=false"
                    .to_owned()
            ]
        );
        let out = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 2400,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: true,
                    readable: false,
                    size: 0,
                    media_type: None,
                },
                now_ms: 1_700_000_700_000,
            },
        );
        let lines = refusal_lines(&out);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("file refused: path=send_files reason=dir size_bytes=0 "));

        // send_media's file branch, with the client default limit.
        let mut state = CoreState::default();
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2401,
                cmd: Command::SendMedia {
                    conv_id: "g3001060".into(),
                    paths: vec!["/tmp/b.iso".into()],
                    caption: String::new(),
                    now_ms: 1_700_000_700_000,
                },
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 2401,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: false,
                    readable: true,
                    size: 301 * mb,
                    media_type: Some("file".into()),
                },
                now_ms: 1_700_000_700_000,
            },
        );
        let lines = refusal_lines(&out);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("file refused: path=send_media reason=too_large "));
        assert!(lines[0].contains(" limit_mb=300 limit_from=default "));
    }

    /// A folder is uploaded as "<name>.zip"; the host zips it.
    #[test]
    fn a_folder_is_sent_as_a_zip() {
        let mut state = CoreState::default();
        state.send.e2ee_threads_loaded = true;
        let _ = reduce(
            &mut state,
            Input::OpRequest {
                op_id: 2500,
                cmd: Command::SendFiles {
                    conv_id: "3001060".into(),
                    paths: vec!["/tmp/Báo cáo".into()],
                    now_ms: 1_700_000_700_000,
                },
            },
        );
        let _ = reduce(
            &mut state,
            Input::MediaOutgoingFileRead {
                op_id: 2500,
                probe: OutgoingFileProbe {
                    exists: true,
                    is_dir: true,
                    readable: true,
                    size: 4096,
                    media_type: None,
                },
                now_ms: 1_700_000_700_000,
            },
        );
        let out = reduce(
            &mut state,
            Input::MediaClientIdAllocated {
                op_id: 2500,
                client_id: 77,
            },
        );
        let uploaded = out.effects.iter().find_map(|e| match e {
            Effect::MediaUploadFile { file_name, .. } => Some(file_name.as_str()),
            _ => None,
        });
        assert_eq!(uploaded, Some("Báo cáo.zip"));
        let row = &state.messages.windows["3001060"][0];
        assert!(matches!(&row.kind, Kind::File { name, .. } if name == "Báo cáo.zip"));
        assert_eq!(row.text, "[Thư mục] Báo cáo");

        let _ = reduce(
            &mut state,
            Input::MediaUploadFileDone {
                op_id: 2500,
                result: Ok(crate::media::UploadedFileResult {
                    url: "https://f.example/1".into(),
                    msg_id: "900".into(),
                    cli_msg_id: "77".into(),
                }),
                now_ms: 1_700_000_701_000,
            },
        );
        let row = &state.messages.windows["3001060"][0];
        assert_eq!(
            (row.id.as_str(), row.text.as_str()),
            ("900", "[Thư mục] Báo cáo")
        );
    }
}
