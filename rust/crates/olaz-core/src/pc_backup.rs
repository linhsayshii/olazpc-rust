//! "Sao lưu tin nhắn từ máy tính": puts this computer's messages on Zalo's server for the phone to restore.
//!
//! Cmd 631 (session), build the encrypted file, cmd 630 (its metadata), chunked upload, cmd 633 (tell the phone). It
//! replaces the backup already on the server. Port of `ZaloEngine+PCBackup.swift`, off the actor like
//! [`crate::phone_sync`]; the file format is in `olaz_sync::backup`. Olaz macOS still runs the Swift version.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use olaz_api::ZaloApi;
use olaz_net::Transport;
use olaz_store::Store;
use olaz_sync::backup::{BackupWriter, GlobalIds, referenced_uids, sync_message};
use olaz_sync::plan::partition_name;
use olaz_wire::{ChatMessage, Quote, clean_group_id};
use serde_json::{Map, Value};
use tokio::time::sleep;

use crate::actor::CoreHandle;
use crate::messages::decode_db_stored;
use crate::phone_sync::group_global_ids;
use crate::runner::{SharedStoreSlot, WsDriver};

const CMD_METADATA: u16 = 630;
const CMD_SESSION: u16 = 631;
const CMD_STATUS: u16 = 632;
const CMD_SIGNAL: u16 = 633;
const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// `error_code` of cmd 632 for an account without a backup.
const NO_BACKUP: i64 = 1001;

/// Official `backup_msg` default: 3 MiB.
const CHUNK: u64 = 3_145_728;
/// Waits before the second, third and fourth try of a chunk.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(10),
    Duration::from_secs(10),
];
/// Answers to a chunk that the official client tries again.
const TRY_AGAIN: [i64; 2] = [112, 220];
const PAGE: i64 = 500;

/// The backup on Zalo's server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    pub size: i64,
    pub created_ms: Option<i64>,
    pub expires_ms: Option<i64>,
    pub device_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackupSummary {
    pub conversations: usize,
    pub messages: usize,
    pub size: u64,
    /// Conversations left out because Zalo gave them no global id (the official client drops those too).
    pub skipped: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BackupError {
    #[error("Không có kết nối tới máy chủ Zalo. Vui lòng thử lại sau.")]
    NotConnected,
    #[error("Máy chủ từ chối yêu cầu ({cmd}, mã {code}).")]
    Server { cmd: u16, code: i64 },
    #[error("Không có tin nhắn nào để sao lưu.")]
    Empty,
    #[error("Tải bản sao lưu lên thất bại (mã {0}).")]
    Upload(i64),
    /// The store could not be read, or the file not written.
    #[error("Không đọc hoặc ghi được dữ liệu trên máy.")]
    Disk,
}

/// `(error_code, data)` of a request; `data` may arrive as a JSON string.
async fn ask(
    ws: &dyn WsDriver,
    cmd: u16,
    body: Map<String, Value>,
) -> Result<(i64, Map<String, Value>), BackupError> {
    if !ws.is_authed().await {
        return Err(BackupError::NotConnected);
    }
    let answer = ws.send_request(cmd, 0, 1, None, body, ANSWER_LIMIT).await;
    let mut answer = answer.ok_or(BackupError::NotConnected)?;
    let code = olaz_json::int64(answer.get("error_code")).unwrap_or(-1);
    let data = match answer.remove("data") {
        Some(Value::Object(data)) => data,
        Some(Value::String(text)) => olaz_json::parse_object_str(&text).unwrap_or_default(),
        _ => Map::new(),
    };
    Ok((code, data))
}

/// [`ask`], where anything but `error_code` 0 and `err` 0 is an error.
async fn demand(
    ws: &dyn WsDriver,
    cmd: u16,
    body: Map<String, Value>,
) -> Result<Map<String, Value>, BackupError> {
    let (code, data) = ask(ws, cmd, body).await?;
    let err = olaz_json::int64(data.get("err")).unwrap_or(0);
    match if code == 0 { err } else { code } {
        0 => Ok(data),
        code => Err(BackupError::Server { cmd, code }),
    }
}

/// The server's backup for this account, `None` when there is none.
pub async fn backup_status(ws: &dyn WsDriver) -> Result<Option<BackupInfo>, BackupError> {
    let cmd = CMD_STATUS;
    let (code, data) = ask(ws, cmd, Map::new()).await?;
    if code == NO_BACKUP {
        return Ok(None);
    }
    let Some(meta) = data.get("metadata").and_then(Value::as_object) else {
        return Err(BackupError::Server { cmd, code });
    };
    if code != 0 {
        return Err(BackupError::Server { cmd, code });
    }
    let time = |key: &str| olaz_json::int64(meta.get(key)).filter(|ms| *ms > 0);
    Ok(Some(BackupInfo {
        size: olaz_json::int64(meta.get("size")).unwrap_or(0),
        created_ms: time("created_time"),
        expires_ms: time("expired_time"),
        device_name: olaz_json::string(meta.get("pc_device_name")),
    }))
}

/// Deletes the file when the backup ends or is dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Makes a backup and uploads it. `scratch` is where the file is built, in a folder of the account: one run at a time,
/// and the file is removed afterwards. `progress` gets 0...1 and the line to show. Dropping the future cancels.
pub async fn create_backup<T: Transport + 'static>(
    api: &ZaloApi<T>,
    ws: &dyn WsDriver,
    store: &SharedStoreSlot,
    core: &CoreHandle,
    scratch: &Path,
    progress: impl Fn(f64, &str),
) -> Result<BackupSummary, BackupError> {
    progress(0.0, "Đang chuẩn bị…");
    let session = demand(ws, CMD_SESSION, Map::new()).await?;
    let bkid = olaz_json::string(session.get("bkid"));
    let nonce = olaz_json::string(session.get("server_nonce"));
    let refused = BackupError::Server {
        cmd: CMD_SESSION,
        code: -1,
    };
    if bkid.is_empty() || nonce.is_empty() {
        return Err(refused);
    }
    let state = core
        .full_snapshot()
        .await
        .ok_or(BackupError::NotConnected)?;
    let store = store.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let store = store.ok_or(BackupError::NotConnected)?;
    let me = core.identity_snapshot().my_uid.clone();

    let file = File::create(scratch).map_err(|_| BackupError::Disk)?;
    let _scratch = Scratch(scratch.to_owned());
    let mut writer = BackupWriter::new(BufWriter::new(file), &nonce).map_err(|_| refused)?;

    let self_conv_id = state.session.self_conversation_id.unwrap_or_default();
    let groups = group_global_ids(&state.groups.details_json);
    let mut users: HashMap<String, String> = state.contacts.friend_global_ids.into_iter().collect();
    let mut conversations = state.conversations.conversations;
    conversations.retain(|c| c.id != self_conv_id);
    let people = conversations.iter().filter(|c| !c.is_group);
    let mut wanted: HashSet<String> = people.map(|c| c.id.clone()).collect();
    wanted.insert(me.clone());
    find_global_ids(api, &mut users, wanted).await?;
    let my_global_id = users.get(&me).cloned().unwrap_or_default();

    let mut skipped = 0;
    for (index, conv) in conversations.iter().enumerate() {
        let done = index as f64 / conversations.len() as f64;
        progress(0.9 * done, "Đang tạo bản sao lưu…");
        let global_id = match conv.is_group {
            true => groups.get(&clean_group_id(&conv.id)),
            false => users.get(&conv.id),
        };
        let Some(partition) = global_id.map(|id| partition_name(id, conv.is_group)) else {
            skipped += 1;
            continue;
        };
        let (store, conv_id) = (store.clone(), conv.id.clone());
        let read = tokio::task::spawn_blocking(move || full_history(&store, &conv_id));
        let history = read.await.map_err(|_| BackupError::Disk)??;

        // Who wrote a quoted message, by its server or client id.
        let mut senders = HashMap::new();
        for m in &history {
            let uid = if m.is_mine { &me } else { &m.sender_id };
            for id in [&m.id, &m.client_id]
                .into_iter()
                .filter(|id| !id.is_empty())
            {
                senders.insert(id.clone(), uid.clone());
            }
        }
        let writer_of = |q: &Quote| {
            senders
                .get(&q.msg_id)
                .or_else(|| senders.get(&q.cli_msg_id))
        };
        let quoted: Vec<Option<String>> = history
            .iter()
            .map(|m| m.quote.as_ref().and_then(writer_of).cloned())
            .collect();
        let wanted = history.iter().zip(&quoted);
        let wanted = wanted.flat_map(|(m, quoted)| referenced_uids(m, quoted.as_deref()));
        find_global_ids(api, &mut users, wanted.collect()).await?;

        let ids = GlobalIds {
            my_uid: &me,
            my_global_id: &my_global_id,
            users: &users,
        };
        let messages: Vec<_> = history
            .iter()
            .zip(&quoted)
            .filter_map(|(m, quoted)| sync_message(m, &ids, quoted.as_deref()))
            .collect();
        let write =
            tokio::task::spawn_blocking(move || writer.add(&partition, &messages).map(|()| writer));
        let written = write.await.map_err(|_| BackupError::Disk)?;
        writer = written.map_err(|_| BackupError::Disk)?;
    }
    if writer.messages == 0 {
        return Err(BackupError::Empty);
    }
    let summary = BackupSummary {
        conversations: writer.conversations,
        messages: writer.messages,
        size: writer.size,
        skipped,
    };
    let device = api.client().snapshot().computer_name;
    let metadata = writer.finish(&bkid, &device);
    demand(ws, CMD_METADATA, metadata.map_err(|_| BackupError::Disk)?).await?;

    let mut file = File::open(scratch).map_err(|_| BackupError::Disk)?;
    let total = summary.size.div_ceil(CHUNK);
    for id in 1..=total {
        let mut chunk = Vec::new();
        let read = file.by_ref().take(CHUNK).read_to_end(&mut chunk);
        read.map_err(|_| BackupError::Disk)?;
        upload(api, &bkid, (id, total), summary.size, &chunk).await?;
        let done = id as f64 / total as f64;
        progress(0.9 + 0.1 * done, "Đang tải bản sao lưu lên…");
    }
    demand(ws, CMD_SIGNAL, Map::new()).await?;
    progress(1.0, "Đã tạo bản sao lưu");
    Ok(summary)
}

async fn upload<T: Transport>(
    api: &ZaloApi<T>,
    bkid: &str,
    (id, total): (u64, u64),
    size: u64,
    chunk: &[u8],
) -> Result<(), BackupError> {
    let mut waits = RETRIES.iter();
    loop {
        let answer = api.upload_backup_chunk(bkid, id, total, size, chunk).await;
        let code = match answer {
            Ok(0) => return Ok(()),
            Ok(code) if !TRY_AGAIN.contains(&code) => return Err(BackupError::Upload(code)),
            Ok(code) => code,
            Err(_) => -1,
        };
        let wait = waits.next().ok_or(BackupError::Upload(code))?;
        sleep(*wait).await;
    }
}

/// Adds the global ids of `wanted` that are not in `users`. People Zalo gives none stay out.
async fn find_global_ids<T: Transport>(
    api: &ZaloApi<T>,
    users: &mut HashMap<String, String>,
    wanted: HashSet<String>,
) -> Result<(), BackupError> {
    let missing: Vec<String> = wanted
        .into_iter()
        .filter(|uid| !matches!(uid.as_str(), "" | "0" | "-1") && !users.contains_key(uid))
        .collect();
    // An error here means signed out: a backup without these people must not replace a good one.
    let found = api.encrypt_global_ids(&missing).await;
    users.extend(found.map_err(|_| BackupError::NotConnected)?);
    Ok(())
}

/// Every stored message of a conversation, oldest first. The store is free for others between pages.
/// shortcut: more than a page of messages in one millisecond are cut to that page; page by (time, id) if that happens.
fn full_history(store: &Mutex<Store>, conv_id: &str) -> Result<Vec<ChatMessage>, BackupError> {
    let mut rows = HashMap::new();
    let mut before = i64::MAX;
    loop {
        let store = store.lock().unwrap_or_else(PoisonError::into_inner);
        let page = store.messages(conv_id, Some(before), PAGE);
        drop(store);
        let page = page.map_err(|_| BackupError::Disk)?;
        let Some(oldest) = page.iter().map(|row| row.ts_ms).min() else {
            break;
        };
        let known = rows.len();
        rows.extend(page.into_iter().map(|row| (row.id.clone(), row)));
        // Once more from the oldest millisecond, which the page may have cut; then past it.
        before = oldest + i64::from(rows.len() > known);
    }
    let mut history: Vec<_> = rows.values().filter_map(decode_db_stored).collect();
    history.sort_by(|a, b| (a.date_ms, &a.id).cmp(&(b.date_ms, &b.id)));
    Ok(history)
}
