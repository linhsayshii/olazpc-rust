//! `CoreHttp.upload_file_chunked`: the official `asyncfile` chunk upload (ADR-035) for the Swift
//! file-upload host. Rust reads the file from its path (and encrypts it for E2EE), so no file
//! bytes cross FFI; Swift keeps the security-scoped access open, answers `file_done` waits from
//! its WebSocket (the core's when one runs) and sends the message afterwards.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use md5::{Digest, Md5};
use olaz_api::{
    NetworkWait, UploadError, UploadIo, UploadPlan, UploadTarget, UrlSource, upload_file_chunked,
};
use olaz_core::upload_settings::PART_SIZE;
use olaz_media::{GcmEncryptStream, e2ee_session_token};
use olaz_net::{ApiRequest, MultipartPart, NetError, ReqwestTransport, SessionClient};
use rand::RngCore;
use serde_json::{Map, Value};

use crate::error::CoreError;
use crate::http::CoreHttp;
use crate::media::{MediaCancel, MediaProgress};
use crate::runtime::runtime;

/// Result of [`CoreEngine::upload_file_chunked`]. `e2ee_session` is `key(32) + iv(12) + tag(16)`
/// (base64 it for the `e2esession` URL parameter); the counters feed a shape-only log line.
#[derive(Clone, uniffi::Record)]
pub struct ChunkedUploadRecord {
    pub file_id: String,
    pub url: String,
    pub e2ee_session: Option<Vec<u8>>,
    /// MD5 of the plaintext file (the message's `checksum`).
    pub md5_hex: String,
    pub parts: u32,
    pub chunks: u64,
    pub retries: u32,
    pub restarts: u32,
    pub replays: u32,
    /// `answer`, `file_done` or `replay`.
    pub url_from: String,
    /// Shape of the first chunk answer (`code=… keys=[…] finished=…`, no values), for the log.
    pub first_answer: String,
}

impl std::fmt::Debug for ChunkedUploadRecord {
    // Never print the file id, the URL or the E2EE key (ADR-008).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkedUploadRecord")
            .field("has_e2ee_session", &self.e2ee_session.is_some())
            .field("parts", &self.parts)
            .field("chunks", &self.chunks)
            .field("retries", &self.retries)
            .field("restarts", &self.restarts)
            .field("replays", &self.replays)
            .field("url_from", &self.url_from)
            .finish_non_exhaustive()
    }
}

/// What Swift saw while an upload chunk waited for the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkWaitRecord {
    AlreadyUp,
    Restored,
    TimedOut,
}

impl From<NetworkWaitRecord> for NetworkWait {
    fn from(r: NetworkWaitRecord) -> Self {
        match r {
            NetworkWaitRecord::AlreadyUp => Self::AlreadyUp,
            NetworkWaitRecord::Restored => Self::Restored,
            NetworkWaitRecord::TimedOut => Self::TimedOut,
        }
    }
}

struct E2eeState {
    key: [u8; 32],
    iv: [u8; 12],
    stream: Option<GcmEncryptStream>,
    tag: Option<[u8; 16]>,
}

/// What the blocking reader owns between parts.
struct Reader {
    file: File,
    md5: Md5,
    e2ee: Option<E2eeState>,
    read: u64,
}

/// Answers the waits of an upload (implemented in Swift over its WebSocket).
#[uniffi::export(with_foreign)]
#[async_trait]
pub trait UploadWaiter: Send + Sync {
    /// The URL of `file_id` once its `file_done` arrived, or `None` after `timeout_secs`.
    async fn wait_file_done(&self, file_id: String, timeout_secs: f64) -> Option<String>;
    /// Waits up to `timeout_secs` for the network (the WebSocket authenticated) after a chunk
    /// lost its connection (official `pushWaitNetwork`).
    async fn wait_network(&self, timeout_secs: f64) -> NetworkWaitRecord;
    /// The shape of the first chunk answer (`code=… keys=[…] finished=…`, no values), for the
    /// engine log of the live check.
    fn first_answer(&self, shape: String);
}

struct FfiUploadIo {
    client: Arc<SessionClient<ReqwestTransport>>,
    waiter: Option<Arc<dyn UploadWaiter>>,
    path: PathBuf,
    total: u64,
    is_e2ee: bool,
    reader: Option<Reader>,
    /// Filled when the last byte has been read.
    md5_hex: Option<String>,
    e2ee_done: Option<([u8; 32], [u8; 12], [u8; 16])>,
    progress: Option<Arc<dyn MediaProgress>>,
}

fn new_e2ee() -> E2eeState {
    let mut key = [0_u8; 32];
    let mut iv = [0_u8; 12];
    let mut rng = rand::rng();
    rng.fill_bytes(&mut key);
    rng.fill_bytes(&mut iv);
    let stream = GcmEncryptStream::new(&key, &iv).ok();
    E2eeState {
        key,
        iv,
        stream,
        tag: None,
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Reads `count` chunks; hashes the plaintext and encrypts for E2EE. Runs on the blocking pool.
fn read_part(
    mut reader: Reader,
    count: u64,
    chunk_size: u64,
    total: u64,
) -> (Reader, Result<Vec<Vec<u8>>, UploadError>) {
    let mut chunks = Vec::new();
    for _ in 0..count {
        let want = chunk_size.min(total.saturating_sub(reader.read));
        let Ok(want_usize) = usize::try_from(want) else {
            return (reader, Err(UploadError::Read));
        };
        if want_usize == 0 {
            break;
        }
        let mut buf = vec![0_u8; want_usize];
        if reader.file.read_exact(&mut buf).is_err() {
            return (reader, Err(UploadError::Read));
        }
        reader.md5.update(&buf);
        if let Some(e2ee) = reader.e2ee.as_mut() {
            let Some(stream) = e2ee.stream.as_mut() else {
                return (reader, Err(UploadError::Read));
            };
            stream.update(&mut buf);
        }
        reader.read += want;
        chunks.push(buf);
    }
    if reader.read == total
        && let Some(e2ee) = reader.e2ee.as_mut()
        && let Some(stream) = e2ee.stream.take()
    {
        e2ee.tag = Some(stream.finish());
    }
    (reader, Ok(chunks))
}

#[async_trait]
impl UploadIo for FfiUploadIo {
    async fn begin(&mut self) -> Result<(), UploadError> {
        let path = self.path.clone();
        let file = tokio::task::spawn_blocking(move || File::open(path))
            .await
            .map_err(|_| UploadError::Read)?
            .map_err(|_| UploadError::Read)?;
        self.reader = Some(Reader {
            file,
            md5: Md5::new(),
            e2ee: self.is_e2ee.then(new_e2ee),
            read: 0,
        });
        self.md5_hex = None;
        self.e2ee_done = None;
        Ok(())
    }

    async fn read_chunks(
        &mut self,
        count: u64,
        chunk_size: u64,
    ) -> Result<Vec<Vec<u8>>, UploadError> {
        let reader = self.reader.take().ok_or(UploadError::Read)?;
        let total = self.total;
        let (mut reader, chunks) =
            tokio::task::spawn_blocking(move || read_part(reader, count, chunk_size, total))
                .await
                .map_err(|_| UploadError::Read)?;
        if reader.read == total {
            self.md5_hex = Some(hex(&std::mem::take(&mut reader.md5).finalize()));
            if let Some(e2ee) = reader.e2ee.as_ref()
                && let Some(tag) = e2ee.tag
            {
                self.e2ee_done = Some((e2ee.key, e2ee.iv, tag));
            }
        }
        self.reader = Some(reader);
        chunks
    }

    async fn post(
        &self,
        req: &ApiRequest,
        part: &MultipartPart,
        timeout: Duration,
    ) -> Result<Map<String, Value>, NetError> {
        self.client
            .post_multipart_unchecked(req, part, Some(timeout))
            .await
    }

    async fn wait_file_done(&self, file_id: &str, timeout: Duration) -> Option<String> {
        let started = std::time::Instant::now();
        let url = match &self.waiter {
            Some(waiter) => {
                waiter
                    .wait_file_done(file_id.to_owned(), timeout.as_secs_f64())
                    .await
            }
            None => None,
        };
        if url.is_none() {
            // A waiter that gave up early (no live WebSocket) must not shorten the official
            // timers: the replays happen at their time.
            let left = timeout.saturating_sub(started.elapsed());
            if !left.is_zero() {
                tokio::time::sleep(left).await;
            }
        }
        url
    }

    async fn wait_for_network(&self, timeout: Duration) -> NetworkWait {
        match &self.waiter {
            Some(waiter) => waiter.wait_network(timeout.as_secs_f64()).await.into(),
            None => NetworkWait::AlreadyUp,
        }
    }

    fn first_answer(&self, shape: &str) {
        if let Some(waiter) = &self.waiter {
            waiter.first_answer(shape.to_owned());
        }
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    fn progress(&self, sent: u64, total: u64) {
        if let Some(cb) = &self.progress
            && total > 0
        {
            #[expect(clippy::cast_precision_loss, reason = "a progress fraction")]
            cb.on_progress(sent as f64 / total as f64);
        }
    }
}

fn upload_error(err: UploadError) -> CoreError {
    match err {
        UploadError::Network(e) => e.into(),
        UploadError::Server { code } => CoreError::Session {
            code,
            message: String::new(),
            is_auth: code == 600 || code == -102,
        },
        UploadError::Read => CoreError::Internal {
            message: "upload: read".to_owned(),
        },
        UploadError::NoFinishFlag => CoreError::Internal {
            message: "upload: no finish flag".to_owned(),
        },
        UploadError::NoUrl => CoreError::Internal {
            message: "upload: no url".to_owned(),
        },
    }
}

/// Aborts the spawned task when the awaiting future is dropped.
struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[uniffi::export]
impl CoreHttp {
    /// Uploads the file at `path` to `conv_id` on the official `asyncfile` path (ADR-035) and
    /// returns its file id and URL. `chunk_size` comes from the core's upload settings
    /// (`Effect::MediaUploadFile`). E2EE files are encrypted while read (LINEAR AES-256-GCM).
    /// `waiter` answers the WebSocket and network waits (without one, only the chunk replays can
    /// bring the URL, and a lost connection is retried at once). `cancel` aborts every chunk in flight and returns `CoreError::Cancelled`.
    #[expect(clippy::too_many_arguments, reason = "one host call's parameters")]
    pub async fn upload_file_chunked(
        &self,
        path: String,
        conv_id: String,
        file_name: String,
        mime_type: String,
        size: i64,
        client_id: i64,
        is_e2ee: bool,
        chunk_size: i64,
        progress: Option<Arc<dyn MediaProgress>>,
        waiter: Option<Arc<dyn UploadWaiter>>,
        cancel: Arc<MediaCancel>,
    ) -> Result<ChunkedUploadRecord, CoreError> {
        let total = u64::try_from(size).unwrap_or(0);
        let chunk = u64::try_from(chunk_size).unwrap_or(0);
        if total == 0 || chunk == 0 {
            return Err(CoreError::Internal {
                message: "upload: empty file or chunk".to_owned(),
            });
        }
        let is_group = olaz_wire::is_group_id(&conv_id);
        let thread_id = if is_group {
            olaz_wire::clean_group_id(&conv_id)
        } else {
            olaz_wire::strip_user_prefix(&conv_id)
        };
        let target = UploadTarget {
            thread_id,
            is_group,
            file_name,
            mime_type,
            total_size: total,
            client_id,
            is_e2ee,
        };
        let plan = UploadPlan::official(total, chunk, u64::try_from(PART_SIZE).unwrap_or(0));
        let client = Arc::clone(self.session_client());
        let imei = client.imei();
        let mut io = FfiUploadIo {
            client,
            waiter,
            path: PathBuf::from(path),
            total,
            is_e2ee,
            reader: None,
            md5_hex: None,
            e2ee_done: None,
            progress,
        };
        let rt = runtime()?;
        let handle = rt.spawn(async move {
            let work = async {
                let up = upload_file_chunked(&mut io, &target, &imei, &plan)
                    .await
                    .map_err(upload_error)?;
                let md5_hex = io.md5_hex.clone().ok_or_else(|| CoreError::Internal {
                    message: "upload: checksum".to_owned(),
                })?;
                let e2ee_session = if is_e2ee {
                    let (key, iv, tag) = io.e2ee_done.ok_or_else(|| CoreError::Internal {
                        message: "upload: e2ee tag".to_owned(),
                    })?;
                    Some(e2ee_session_token(&key, &iv, &tag))
                } else {
                    None
                };
                Ok(ChunkedUploadRecord {
                    file_id: up.file_id,
                    url: up.url,
                    e2ee_session,
                    md5_hex,
                    parts: up.stats.parts,
                    chunks: up.stats.chunks,
                    retries: up.stats.retries,
                    restarts: up.stats.restarts,
                    replays: up.stats.replays,
                    url_from: match up.stats.url_from {
                        UrlSource::ChunkAnswer => "answer",
                        UrlSource::FileDone => "file_done",
                        UrlSource::Replay => "replay",
                        UrlSource::None => "none",
                    }
                    .to_owned(),
                    first_answer: up.stats.first_answer.unwrap_or_default(),
                })
            };
            tokio::select! {
                result = work => result,
                () = cancel.cancelled() => Err(CoreError::Cancelled),
            }
        });
        let _guard = AbortOnDrop(handle.abort_handle());
        join_result(handle.await)
    }
}

/// A cancelled task is a cancel; a panicked one is an internal error, never "Đã hủy".
fn join_result<T>(
    joined: Result<Result<T, CoreError>, tokio::task::JoinError>,
) -> Result<T, CoreError> {
    match joined {
        Ok(result) => result,
        Err(e) if e.is_cancelled() => Err(CoreError::Cancelled),
        Err(_) => Err(CoreError::Internal {
            message: "upload: task failed".to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn reader_hashes_plaintext_and_encrypts_one_gcm_stream_across_parts() {
        let dir = std::env::temp_dir().join(format!("olaz-ffi-up-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.bin");
        let plain: Vec<u8> = (0..10_000_u32).map(|i| (i * 13 % 256) as u8).collect();
        std::fs::write(&path, &plain).unwrap();
        let total = plain.len() as u64;

        let mut reader = Reader {
            file: File::open(&path).unwrap(),
            md5: Md5::new(),
            e2ee: Some(new_e2ee()),
            read: 0,
        };
        let (key, iv) = {
            let e = reader.e2ee.as_ref().unwrap();
            (e.key, e.iv)
        };
        let mut cipher = Vec::new();
        // Parts of 3 chunks of 1500 bytes: 4500 + 4500 + 1000.
        for _ in 0..3 {
            let (r, chunks) = read_part(reader, 3, 1500, total);
            reader = r;
            for c in chunks.unwrap() {
                cipher.extend_from_slice(&c);
            }
        }
        assert_eq!(reader.read, total);
        assert_eq!(cipher.len(), plain.len());
        let tag = reader.e2ee.as_ref().unwrap().tag.unwrap();
        let (one_shot, token) = olaz_media::encrypt_e2ee_file(&plain, &key, &iv).unwrap();
        assert_eq!(cipher, one_shot);
        assert_eq!(e2ee_session_token(&key, &iv, &tag), token);
        assert_eq!(
            hex(&reader.md5.finalize()),
            olaz_crypto::md5_hex(&plain),
            "checksum is the MD5 of the plaintext"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_fails_when_the_file_is_shorter_than_announced() {
        let dir = std::env::temp_dir().join(format!("olaz-ffi-up-short-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.bin");
        std::fs::write(&path, [1_u8; 100]).unwrap();
        let reader = Reader {
            file: File::open(&path).unwrap(),
            md5: Md5::new(),
            e2ee: None,
            read: 0,
        };
        let (_, chunks) = read_part(reader, 2, 64, 200);
        assert_eq!(chunks.unwrap_err(), UploadError::Read);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct EarlyNone;

    #[async_trait]
    impl UploadWaiter for EarlyNone {
        async fn wait_file_done(&self, _file_id: String, _timeout_secs: f64) -> Option<String> {
            None
        }
        async fn wait_network(&self, _timeout_secs: f64) -> NetworkWaitRecord {
            NetworkWaitRecord::Restored
        }
        fn first_answer(&self, _shape: String) {}
    }

    fn io_with(waiter: Option<Arc<dyn UploadWaiter>>) -> FfiUploadIo {
        FfiUploadIo {
            client: Arc::new(SessionClient::new(
                ReqwestTransport::new().unwrap(),
                "imei".to_owned(),
                "Mac".to_owned(),
            )),
            waiter,
            path: PathBuf::from("/nonexistent"),
            total: 1,
            is_e2ee: false,
            reader: None,
            md5_hex: None,
            e2ee_done: None,
            progress: None,
        }
    }

    #[tokio::test]
    async fn an_early_empty_file_done_answer_still_waits_out_the_deadline() {
        let io = io_with(Some(Arc::new(EarlyNone)));
        let started = std::time::Instant::now();
        assert_eq!(
            io.wait_file_done("f", Duration::from_millis(120)).await,
            None
        );
        assert!(started.elapsed() >= Duration::from_millis(110));
        assert_eq!(
            io.wait_for_network(Duration::from_secs(1)).await,
            olaz_api::NetworkWait::Restored
        );
        assert_eq!(
            io_with(None).wait_for_network(Duration::from_secs(1)).await,
            olaz_api::NetworkWait::AlreadyUp
        );
    }

    #[tokio::test]
    async fn a_panicking_upload_task_is_internal_not_cancelled() {
        let panicked = tokio::spawn(async { panic!("boom") }).await;
        assert!(matches!(
            join_result::<()>(panicked.map(|()| Ok(()))),
            Err(CoreError::Internal { .. })
        ));
        let task = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        task.abort();
        assert!(matches!(
            join_result::<()>(task.await.map(|()| Ok(()))),
            Err(CoreError::Cancelled)
        ));
    }

    #[test]
    fn the_record_debug_hides_the_url_and_the_key() {
        let rec = ChunkedUploadRecord {
            file_id: "70001".to_owned(),
            url: "https://cdn.example.invalid/secret".to_owned(),
            e2ee_session: Some(vec![7; 60]),
            md5_hex: "abc".to_owned(),
            parts: 1,
            chunks: 2,
            retries: 0,
            restarts: 0,
            replays: 0,
            url_from: "answer".to_owned(),
            first_answer: "code=0 keys=[fileId] finished=absent".to_owned(),
        };
        let text = format!("{rec:?}");
        assert!(!text.contains("cdn.example"), "{text}");
        assert!(!text.contains("7, 7"), "{text}");
        assert!(!text.contains("70001"), "{text}");
        assert!(text.contains("has_e2ee_session: true"), "{text}");
    }
}
