//! Chunked file upload on the default `asyncfile` path, as Zalo PC 26.11.10 does it (ADR-035).
//!
//! Official reference, `pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js` (char offsets; ADR-035
//! lists the byte offsets):
//! - endpoint `DLcZ.getInfoUploadFileFromData` (@4545442): `/api/message/asyncfile/upload` type 2,
//!   `/api/group/asyncfile/upload` type 11, multipart field `chunkContent`;
//! - params `W.buildSendChunksInfo` (@3972544): `totalChunk, fileName, clientId, totalSize, imei,
//!   chunkId, toid|grid`; the E2EE handler adds `isE2EE: 1` (@3957252);
//! - parts `Aoo2.I` (@3954875): 20 MiB windows, part n+1 starts when every chunk of part n is
//!   acknowledged (`UYGI.uploadFile` @10568999);
//! - chunk queue `ie40` (@16230976): 12 concurrent chunks, 60 s timeout, `in2_112` retried once
//!   after 10 s, a lost connection retried once after 20 s, a timeout fails the upload (the server
//!   key `enable_retry_timeout` that would grow it has no client default);
//! - answers `POak.sendChunk` (@8562745): inner `error_code` 0 or 1; last chunk = `finished` with
//!   `fileId`; 1 with `fileId` = already uploaded; every chunk acknowledged without `finished` =
//!   `ECLIENT_NO_FINISH_FLAG`, the upload restarts once from chunk 1 (`_handleUploadError`);
//! - completion `POak.__waitAsyncFileInfo` (@8567432): wait for the WebSocket `file_done`; after
//!   [30, 35, 40, 45, 50, 60][min(size / 30 MiB, 5)] s re-POST the first chunk posted in the
//!   session (`eQV0.trackLastPostData` keeps the first), whose answer carries `url`; after 120 s
//!   re-POST once more, then give up.
//!
//! The bytes stay behind [`UploadIo`]: the caller reads (and for E2EE encrypts) the file and
//! performs the HTTP, so nothing here touches a file or a socket.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::stream::{self, StreamExt};
use olaz_json::{int64, string};
use olaz_net::{ApiRequest, MultipartPart, NetError, NetworkErrorKind};
use serde_json::{Map, Value};

/// `ie40` default slots.
pub const MAX_CONCURRENT_CHUNKS: usize = 12;
/// `upload_file_timeout_start_time` default.
pub const CHUNK_TIMEOUT: Duration = Duration::from_secs(60);
/// `upload_file_timeout_wait_ctrl_event` default.
pub const WAIT_CTRL_EVENT: Duration = Duration::from_secs(120);
/// `upload_file_timeout_replay_last_chunk` default and its 30 MiB size step.
pub const REPLAY_DELAYS_SECS: [u64; 6] = [30, 35, 40, 45, 50, 60];
pub const REPLAY_SIZE_STEP: u64 = 31_457_280;
/// `ie40`: delay before the one retry of an `in2_112` answer.
pub const SERVER_RETRY_DELAY: Duration = Duration::from_secs(10);
/// `ie40`: delay before the one retry after a lost connection.
pub const NETWORK_RETRY_DELAY: Duration = Duration::from_secs(20);
/// `in2_112`: the only inner code retried.
pub const RETRIED_SERVER_CODE: i64 = 112;

/// One 20 MiB window of chunks (`Aoo2.I.build`), 1-based inclusive chunk ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartInfo {
    pub part_id: u32,
    pub start_chunk: u64,
    pub end_chunk: u64,
}

impl PartInfo {
    #[must_use]
    pub const fn chunk_count(&self) -> u64 {
        self.end_chunk + 1 - self.start_chunk
    }
}

/// `Aoo2.I.build`: chunks = ceil(size / chunk); chunks per part = floor(part / chunk), at least 1.
#[must_use]
pub fn plan_parts(total_size: u64, chunk_size: u64, part_size: u64) -> Vec<PartInfo> {
    if total_size == 0 || chunk_size == 0 {
        return Vec::new();
    }
    let chunks = total_size.div_ceil(chunk_size);
    let per_part = (part_size / chunk_size).max(1);
    let mut parts = Vec::new();
    let mut start = 1;
    let mut part_id = 1;
    while start <= chunks {
        let end = (start + per_part - 1).min(chunks);
        parts.push(PartInfo {
            part_id,
            start_chunk: start,
            end_chunk: end,
        });
        part_id += 1;
        start = end + 1;
    }
    parts
}

/// `__waitAsyncFileInfo`: when the first chunk is re-POSTed for the URL.
#[must_use]
pub fn replay_delay(total_size: u64) -> Duration {
    let idx = usize::try_from(total_size / REPLAY_SIZE_STEP)
        .unwrap_or(usize::MAX)
        .min(REPLAY_DELAYS_SECS.len() - 1);
    Duration::from_secs(REPLAY_DELAYS_SECS[idx])
}

/// Sizes and timers of one upload; every value is a parameter so tests stay small and fast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadPlan {
    pub chunk_size: u64,
    pub part_size: u64,
    pub max_concurrent: usize,
    pub chunk_timeout: Duration,
    pub replay_after: Duration,
    pub wait_ctrl: Duration,
}

impl UploadPlan {
    /// The official values for a file of `total_size` bytes with the server's chunk size.
    #[must_use]
    pub fn official(total_size: u64, chunk_size: u64, part_size: u64) -> Self {
        Self {
            chunk_size,
            part_size,
            max_concurrent: MAX_CONCURRENT_CHUNKS,
            chunk_timeout: CHUNK_TIMEOUT,
            replay_after: replay_delay(total_size),
            wait_ctrl: WAIT_CTRL_EVENT,
        }
    }
}

/// Who and what is uploaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadTarget {
    /// User id or group id without the `g` prefix.
    pub thread_id: String,
    pub is_group: bool,
    pub file_name: String,
    pub mime_type: String,
    pub total_size: u64,
    pub client_id: i64,
    pub is_e2ee: bool,
}

/// `asyncfile/upload` request for chunk `chunk_id` of `total_chunk`.
#[must_use]
pub fn build_chunk_request(
    target: &UploadTarget,
    imei: &str,
    total_chunk: u64,
    chunk_id: u64,
) -> ApiRequest {
    let mut payload = Map::new();
    payload.insert("totalChunk".to_owned(), Value::from(total_chunk));
    payload.insert("fileName".to_owned(), Value::from(target.file_name.clone()));
    payload.insert("clientId".to_owned(), Value::from(target.client_id));
    payload.insert("totalSize".to_owned(), Value::from(target.total_size));
    payload.insert("imei".to_owned(), Value::from(imei));
    payload.insert("chunkId".to_owned(), Value::from(chunk_id));
    if target.is_e2ee {
        payload.insert("isE2EE".to_owned(), Value::from(1));
    }
    let (path, kind) = if target.is_group {
        payload.insert("grid".to_owned(), Value::from(target.thread_id.clone()));
        ("/api/group/asyncfile/upload", "11")
    } else {
        payload.insert("toid".to_owned(), Value::from(target.thread_id.clone()));
        ("/api/message/asyncfile/upload", "2")
    };
    ApiRequest::new("file", path)
        .query("type", kind)
        .payload(Value::Object(payload))
}

/// What one chunk answer says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChunkAck {
    Accepted,
    /// Last chunk (`finished` with `fileId`), or a file the server already had (code 1).
    Done {
        file_id: String,
        url: Option<String>,
    },
}

/// Reads a decrypted chunk answer. `Err(code)` for any code but 0 and 1.
///
/// # Errors
/// The answer's `error_code` when it is neither 0 nor 1.
pub fn parse_chunk_answer(answer: &Map<String, Value>) -> Result<ChunkAck, i64> {
    let code = int64(answer.get("error_code")).unwrap_or(0);
    if code != 0 && code != 1 {
        return Err(code);
    }
    let data = answer.get("data").and_then(Value::as_object);
    let file_id = data.map(|d| string(d.get("fileId"))).unwrap_or_default();
    let url = data.map(answer_url).filter(|u| !u.is_empty());
    let finished = data
        .and_then(|d| d.get("finished"))
        .and_then(|v| olaz_json::bool_value(Some(v)))
        .unwrap_or(false);
    if !file_id.is_empty() && (finished || code == 1) {
        return Ok(ChunkAck::Done { file_id, url });
    }
    Ok(ChunkAck::Accepted)
}

/// Why an upload failed. Carries codes and kinds only, never bytes or URLs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadError {
    /// The file could not be read (or encrypted).
    Read,
    Network(NetError),
    /// A chunk answer with an `error_code` other than 0 and 1.
    Server {
        code: i64,
    },
    /// Every chunk acknowledged twice and no answer said `finished`.
    NoFinishFlag,
    /// `file_done` never came and the replays carried no URL.
    NoUrl,
}

/// Counters for the shape-only log line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadStats {
    pub parts: u32,
    pub chunks: u64,
    pub retries: u32,
    pub restarts: u32,
    pub replays: u32,
    pub url_from: UrlSource,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UrlSource {
    #[default]
    None,
    ChunkAnswer,
    FileDone,
    Replay,
}

/// Successful upload: the file id and its (ciphertext, for E2EE) URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadedFile {
    pub file_id: String,
    pub url: String,
    pub stats: UploadStats,
}

/// File access, HTTP, `file_done` and timers of one upload.
#[async_trait]
pub trait UploadIo: Send + Sync {
    /// Rewinds to the start of the file. An E2EE source starts a new key here, as the official
    /// restart re-enters `uploadFile` (`Vy3F.uploadOptions`).
    async fn begin(&mut self) -> Result<(), UploadError>;
    /// The next `count` chunks of `chunk_size` bytes in file order (the last may be shorter).
    /// An E2EE source returns them encrypted.
    async fn read_chunks(
        &mut self,
        count: u64,
        chunk_size: u64,
    ) -> Result<Vec<Vec<u8>>, UploadError>;
    /// One multipart POST with failover; the decrypted answer even when `error_code != 0`.
    async fn post(
        &self,
        req: &ApiRequest,
        part: &MultipartPart,
        timeout: Duration,
    ) -> Result<Map<String, Value>, NetError>;
    /// The URL from the WebSocket `file_done` of `file_id`, or `None` after `timeout`.
    async fn wait_file_done(&self, file_id: &str, timeout: Duration) -> Option<String>;
    async fn sleep(&self, duration: Duration);
    /// Acknowledged bytes so far.
    fn progress(&self, sent: u64, total: u64);
}

/// Uploads `target` through `io` with `plan`; returns the file id and URL.
///
/// # Errors
/// See [`UploadError`].
pub async fn upload_file_chunked<I: UploadIo>(
    io: &mut I,
    target: &UploadTarget,
    imei: &str,
    plan: &UploadPlan,
) -> Result<UploadedFile, UploadError> {
    let parts = plan_parts(target.total_size, plan.chunk_size, plan.part_size);
    let Some(last_part) = parts.last() else {
        return Err(UploadError::Read);
    };
    let total_chunk = last_part.end_chunk;
    let mut stats = UploadStats {
        parts: last_part.part_id,
        chunks: total_chunk,
        ..UploadStats::default()
    };

    let mut attempt = 0;
    let (done, first_post) = loop {
        io.begin().await?;
        let mut first_post: Option<(ApiRequest, MultipartPart)> = None;
        let mut done: Option<(String, Option<String>)> = None;
        let mut sent: u64 = 0;
        io.progress(0, target.total_size);
        for part in &parts {
            let chunks = io.read_chunks(part.chunk_count(), plan.chunk_size).await?;
            let mut items = Vec::with_capacity(chunks.len());
            for (offset, data) in chunks.into_iter().enumerate() {
                let chunk_id = part.start_chunk + offset as u64;
                let req = build_chunk_request(target, imei, total_chunk, chunk_id);
                let len = data.len() as u64;
                let mp = MultipartPart {
                    field_name: "chunkContent".to_owned(),
                    file_name: target.file_name.clone(),
                    mime_type: target.mime_type.clone(),
                    data,
                };
                if first_post.is_none() {
                    first_post = Some((req.clone(), mp.clone()));
                }
                items.push((req, mp, len));
            }
            let io_ref: &I = io;
            let mut results = stream::iter(items)
                .map(|(req, mp, len)| async move {
                    post_chunk(io_ref, &req, &mp, plan.chunk_timeout)
                        .await
                        .map(|(ack, retries)| (ack, retries, len))
                })
                .buffer_unordered(plan.max_concurrent.max(1));
            while let Some(result) = results.next().await {
                let (ack, retries, len) = result?;
                stats.retries += retries;
                sent += len;
                io_ref.progress(sent.min(target.total_size), target.total_size);
                if let ChunkAck::Done { file_id, url } = ack {
                    done = Some((file_id, url));
                }
            }
        }
        if let Some(done) = done {
            break (done, first_post);
        }
        if attempt > 0 {
            return Err(UploadError::NoFinishFlag);
        }
        attempt += 1;
        stats.restarts += 1;
    };

    let (file_id, url) = done;
    if let Some(url) = url {
        stats.url_from = UrlSource::ChunkAnswer;
        return Ok(UploadedFile {
            file_id,
            url,
            stats,
        });
    }
    let waits = [
        plan.replay_after,
        plan.wait_ctrl.saturating_sub(plan.replay_after),
    ];
    for wait in waits {
        if let Some(url) = io.wait_file_done(&file_id, wait).await {
            stats.url_from = UrlSource::FileDone;
            return Ok(UploadedFile {
                file_id,
                url,
                stats,
            });
        }
        if let Some((req, mp)) = &first_post {
            stats.replays += 1;
            if let Ok(answer) = io.post(req, mp, plan.chunk_timeout).await
                && let Some(url) = replay_url(&answer, &file_id)
            {
                stats.url_from = UrlSource::Replay;
                return Ok(UploadedFile {
                    file_id,
                    url,
                    stats,
                });
            }
        }
    }
    Err(UploadError::NoUrl)
}

/// `POak.getDataFromRes` for a file: `url` of the same `fileId` (or of any id when absent).
fn replay_url(answer: &Map<String, Value>, file_id: &str) -> Option<String> {
    let code = int64(answer.get("error_code")).unwrap_or(0);
    if code != 0 && code != 1 {
        return None;
    }
    let data = answer.get("data").and_then(Value::as_object)?;
    let url = answer_url(data);
    let id = string(data.get("fileId"));
    (!url.is_empty() && (id.is_empty() || id == file_id)).then_some(url)
}

/// `url` (official `POak.getDataFromRes`), else `fileUrl` (seen by the earlier Swift loop).
fn answer_url(data: &Map<String, Value>) -> String {
    let url = string(data.get("url"));
    if url.is_empty() {
        string(data.get("fileUrl"))
    } else {
        url
    }
}

/// One chunk with the `ie40` retry rules; returns the answer and how many retries it took.
async fn post_chunk<I: UploadIo>(
    io: &I,
    req: &ApiRequest,
    part: &MultipartPart,
    timeout: Duration,
) -> Result<(ChunkAck, u32), UploadError> {
    let mut server_retry = true;
    let mut network_retry = true;
    let mut retries = 0;
    loop {
        match io.post(req, part, timeout).await {
            Ok(answer) => match parse_chunk_answer(&answer) {
                Ok(ack) => return Ok((ack, retries)),
                Err(RETRIED_SERVER_CODE) if server_retry => {
                    server_retry = false;
                    retries += 1;
                    io.sleep(SERVER_RETRY_DELAY).await;
                }
                Err(code) => return Err(UploadError::Server { code }),
            },
            Err(
                e @ NetError::Network {
                    kind: NetworkErrorKind::Timeout,
                    ..
                },
            ) => return Err(UploadError::Network(e)),
            Err(NetError::Network { .. }) if network_retry => {
                network_retry = false;
                retries += 1;
                io.sleep(NETWORK_RETRY_DELAY).await;
            }
            Err(e) => return Err(UploadError::Network(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use olaz_crypto::{decode_aes, percent_decode};
    use olaz_json::parse_any;
    use olaz_net::http::{RawResponse, RequestSpec};
    use olaz_net::mock::MockTransport;
    use olaz_net::{LoginAccount, SessionClient, ZaloDomains};
    use serde_json::json;

    use super::*;

    const KEY: &[u8; 16] = b"0123456789abcdef";

    type Reply = Result<RawResponse, NetError>;

    fn reply(value: &Value) -> Reply {
        Ok(RawResponse::new(200, value.to_string().into_bytes()))
    }

    fn mock_client(
        handler: impl FnMut(&RequestSpec) -> Reply + Send + 'static,
    ) -> SessionClient<MockTransport> {
        let client = SessionClient::new(
            MockTransport::from_fn(handler),
            "imei-1".to_owned(),
            "Mac".to_owned(),
        )
        .with_clock(|| 1_700_000_000_123);
        client.update_credentials(
            LoginAccount {
                user_id: "100".to_owned(),
                ..LoginAccount::default()
            },
            KEY.to_vec(),
            "sek.1.2".to_owned(),
            Some(ZaloDomains::default()),
        );
        client
    }

    fn params_of(req: &RequestSpec) -> Value {
        let enc = percent_decode(req.query_value("params").unwrap());
        parse_any(decode_aes(KEY, &enc).unwrap().as_bytes()).unwrap()
    }

    struct TestIo {
        client: SessionClient<MockTransport>,
        file: Vec<u8>,
        pos: usize,
        begins: u32,
        file_done: Mutex<VecDeque<Option<String>>>,
        waits: Mutex<Vec<Duration>>,
        sleeps: Mutex<Vec<Duration>>,
        progress: Mutex<Vec<(u64, u64)>>,
        in_flight: Mutex<(usize, usize)>,
    }

    impl TestIo {
        fn new(client: SessionClient<MockTransport>, len: usize) -> Self {
            Self {
                client,
                file: (0..len).map(|i| (i % 251) as u8).collect(),
                pos: 0,
                begins: 0,
                file_done: Mutex::new(VecDeque::new()),
                waits: Mutex::new(Vec::new()),
                sleeps: Mutex::new(Vec::new()),
                progress: Mutex::new(Vec::new()),
                in_flight: Mutex::new((0, 0)),
            }
        }
    }

    #[async_trait]
    impl UploadIo for TestIo {
        async fn begin(&mut self) -> Result<(), UploadError> {
            self.pos = 0;
            self.begins += 1;
            Ok(())
        }
        async fn read_chunks(
            &mut self,
            count: u64,
            chunk_size: u64,
        ) -> Result<Vec<Vec<u8>>, UploadError> {
            let mut out = Vec::new();
            for _ in 0..count {
                let end = (self.pos + chunk_size as usize).min(self.file.len());
                out.push(self.file[self.pos..end].to_vec());
                self.pos = end;
            }
            Ok(out)
        }
        async fn post(
            &self,
            req: &ApiRequest,
            part: &MultipartPart,
            timeout: Duration,
        ) -> Result<Map<String, Value>, NetError> {
            {
                let mut f = self.in_flight.lock().unwrap();
                f.0 += 1;
                f.1 = f.1.max(f.0);
            }
            // Let the other chunk futures start before this one answers.
            tokio::task::yield_now().await;
            let r = self
                .client
                .post_multipart_unchecked(req, part, Some(timeout))
                .await;
            self.in_flight.lock().unwrap().0 -= 1;
            r
        }
        async fn wait_file_done(&self, _file_id: &str, timeout: Duration) -> Option<String> {
            self.waits.lock().unwrap().push(timeout);
            self.file_done.lock().unwrap().pop_front().flatten()
        }
        async fn sleep(&self, duration: Duration) {
            self.sleeps.lock().unwrap().push(duration);
        }
        fn progress(&self, sent: u64, total: u64) {
            self.progress.lock().unwrap().push((sent, total));
        }
    }

    fn target(len: u64, is_group: bool, is_e2ee: bool) -> UploadTarget {
        UploadTarget {
            thread_id: "3000".to_owned(),
            is_group,
            file_name: "a.bin".to_owned(),
            mime_type: "application/octet-stream".to_owned(),
            total_size: len,
            client_id: 5_000_000_000_001,
            is_e2ee,
        }
    }

    fn plan(chunk: u64, part: u64) -> UploadPlan {
        UploadPlan {
            chunk_size: chunk,
            part_size: part,
            max_concurrent: 3,
            chunk_timeout: Duration::from_secs(60),
            replay_after: Duration::from_secs(30),
            wait_ctrl: Duration::from_secs(120),
        }
    }

    fn chunk_id(req: &RequestSpec) -> u64 {
        params_of(req)["chunkId"].as_u64().unwrap()
    }

    #[test]
    fn parts_follow_the_official_builder() {
        assert_eq!(plan_parts(0, 4, 16), vec![]);
        assert_eq!(
            plan_parts(50, 4, 16),
            vec![
                PartInfo {
                    part_id: 1,
                    start_chunk: 1,
                    end_chunk: 4
                },
                PartInfo {
                    part_id: 2,
                    start_chunk: 5,
                    end_chunk: 8
                },
                PartInfo {
                    part_id: 3,
                    start_chunk: 9,
                    end_chunk: 12
                },
                PartInfo {
                    part_id: 4,
                    start_chunk: 13,
                    end_chunk: 13
                },
            ]
        );
        // 290 MiB with the default 256000-byte chunk: 81 chunks per 20 MiB part.
        let parts = plan_parts(290 * 1_048_576, 256_000, 20 * 1_048_576);
        assert_eq!(parts[0].chunk_count(), 81);
        assert_eq!(
            parts.last().unwrap().end_chunk,
            (290 * 1_048_576_u64).div_ceil(256_000)
        );
        assert_eq!(replay_delay(10), Duration::from_secs(30));
        assert_eq!(replay_delay(120 * 1_048_576), Duration::from_secs(50));
        assert_eq!(replay_delay(150 * 1_048_576), Duration::from_secs(60));
        assert_eq!(replay_delay(290 * 1_048_576), Duration::from_secs(60));
    }

    #[test]
    fn chunk_answers() {
        assert_eq!(
            parse_chunk_answer(json!({"error_code": 0, "data": {}}).as_object().unwrap()),
            Ok(ChunkAck::Accepted)
        );
        assert_eq!(
            parse_chunk_answer(
                json!({"error_code": 0, "data": {"finished": 1, "fileId": "77"}})
                    .as_object()
                    .unwrap()
            ),
            Ok(ChunkAck::Done {
                file_id: "77".to_owned(),
                url: None
            })
        );
        assert_eq!(
            parse_chunk_answer(
                json!({"error_code": 1, "data": {"fileId": "77", "url": "u"}})
                    .as_object()
                    .unwrap()
            ),
            Ok(ChunkAck::Done {
                file_id: "77".to_owned(),
                url: Some("u".to_owned())
            })
        );
        assert_eq!(
            parse_chunk_answer(json!({"error_code": 112}).as_object().unwrap()),
            Err(112)
        );
    }

    #[tokio::test]
    async fn uploads_parts_in_order_with_the_window_and_waits_for_file_done() {
        let client = mock_client(|req| {
            let p = params_of(req);
            let id = p["chunkId"].as_u64().unwrap();
            if id == 13 {
                reply(&json!({"error_code": 0, "data": {"finished": 1, "fileId": "f1"}}))
            } else {
                reply(&json!({"error_code": 0, "data": {"fileId": "f1"}}))
            }
        });
        let mut io = TestIo::new(client, 50);
        io.file_done
            .lock()
            .unwrap()
            .push_back(Some("https://f.example.invalid/x".to_owned()));
        let up = upload_file_chunked(&mut io, &target(50, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap();
        assert_eq!(up.file_id, "f1");
        assert_eq!(up.url, "https://f.example.invalid/x");
        assert_eq!(up.stats.url_from, UrlSource::FileDone);
        assert_eq!((up.stats.parts, up.stats.chunks), (4, 13));
        let reqs = io.client.transport().requests();
        assert_eq!(reqs.len(), 13);
        // Part n+1 never starts before part n is done.
        let ids: Vec<u64> = reqs.iter().map(chunk_id).collect();
        for (i, id) in ids.iter().enumerate() {
            let part = (id - 1) / 4;
            assert!(
                ids[..i].iter().all(|prev| (prev - 1) / 4 <= part),
                "{ids:?}"
            );
        }
        assert!(io.in_flight.lock().unwrap().1 <= 3);
        let first = &reqs[0];
        assert!(first.url.contains("/api/message/asyncfile/upload"));
        assert_eq!(first.query_value("type"), Some("2"));
        let p = params_of(first);
        assert_eq!(p["totalChunk"], json!(13));
        assert_eq!(p["totalSize"], json!(50));
        assert_eq!(p["toid"], json!("3000"));
        assert!(p.get("isE2EE").is_none());
        assert!(p.get("checksum").is_none());
        assert_eq!(*io.progress.lock().unwrap().last().unwrap(), (50, 50));
        assert_eq!(*io.waits.lock().unwrap(), vec![Duration::from_secs(30)]);
    }

    #[tokio::test]
    async fn group_e2ee_params_and_url_from_the_chunk_answer() {
        let client = mock_client(|_| {
            reply(
                &json!({"error_code": 0, "data": {"finished": true, "fileId": "f2", "url": "u2"}}),
            )
        });
        let mut io = TestIo::new(client, 3);
        let up = upload_file_chunked(&mut io, &target(3, true, true), "imei-1", &plan(4, 16))
            .await
            .unwrap();
        assert_eq!(
            (up.url.as_str(), up.stats.url_from),
            ("u2", UrlSource::ChunkAnswer)
        );
        let req = &io.client.transport().requests()[0];
        assert!(req.url.contains("/api/group/asyncfile/upload"));
        assert_eq!(req.query_value("type"), Some("11"));
        let p = params_of(req);
        assert_eq!(p["grid"], json!("3000"));
        assert_eq!(p["isE2EE"], json!(1));
    }

    #[tokio::test]
    async fn no_finish_flag_restarts_once_then_fails() {
        let client = mock_client(|_| reply(&json!({"error_code": 0, "data": {"fileId": "f3"}})));
        let mut io = TestIo::new(client, 10);
        let err = upload_file_chunked(&mut io, &target(10, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap_err();
        assert_eq!(err, UploadError::NoFinishFlag);
        assert_eq!(io.begins, 2);
        assert_eq!(
            io.client.transport().requests().len(),
            6,
            "every chunk sent again"
        );
    }

    #[tokio::test]
    async fn retry_rules_112_once_network_once_timeout_never() {
        // A lost connection first fails over across every `file` host; only then is it retried.
        let hosts = ZaloDomains::default().candidates("file").len() as u32;
        let calls = std::sync::Arc::new(Mutex::new(0_u32));
        let c = std::sync::Arc::clone(&calls);
        let client = mock_client(move |_| {
            let mut n = c.lock().unwrap();
            *n += 1;
            if *n == 1 {
                reply(&json!({"error_code": 112}))
            } else if *n <= 1 + hosts {
                Err(NetError::network(NetworkErrorKind::ConnectionLost, "x"))
            } else {
                reply(
                    &json!({"error_code": 0, "data": {"finished": 1, "fileId": "f4", "url": "u"}}),
                )
            }
        });
        let mut io = TestIo::new(client, 3);
        let up = upload_file_chunked(&mut io, &target(3, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap();
        assert_eq!(up.stats.retries, 2);
        assert_eq!(
            *io.sleeps.lock().unwrap(),
            vec![SERVER_RETRY_DELAY, NETWORK_RETRY_DELAY]
        );

        let client = mock_client(|_| reply(&json!({"error_code": 112})));
        let mut io = TestIo::new(client, 3);
        let err = upload_file_chunked(&mut io, &target(3, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap_err();
        assert_eq!(err, UploadError::Server { code: 112 });

        let client = mock_client(|_| Err(NetError::network(NetworkErrorKind::Timeout, "t")));
        let mut io = TestIo::new(client, 3);
        let err = upload_file_chunked(&mut io, &target(3, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            UploadError::Network(NetError::Network {
                kind: NetworkErrorKind::Timeout,
                ..
            })
        ));
        assert!(io.sleeps.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn replays_the_first_posted_chunk_then_gives_up_at_the_cap() {
        let calls = std::sync::Arc::new(Mutex::new(Vec::<u64>::new()));
        let c = std::sync::Arc::clone(&calls);
        let client = mock_client(move |req| {
            let id = params_of(req)["chunkId"].as_u64().unwrap();
            let mut seen = c.lock().unwrap();
            seen.push(id);
            if seen.len() <= 3 {
                if id == 3 {
                    return reply(
                        &json!({"error_code": 0, "data": {"finished": 1, "fileId": "f5"}}),
                    );
                }
                return reply(&json!({"error_code": 0, "data": {}}));
            }
            // Replays: the first carries no URL, the second does.
            if seen.len() == 4 {
                reply(&json!({"error_code": 0, "data": {"fileId": "f5"}}))
            } else {
                reply(&json!({"error_code": 1, "data": {"fileId": "f5", "url": "u5"}}))
            }
        });
        let mut io = TestIo::new(client, 10);
        let up = upload_file_chunked(&mut io, &target(10, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap();
        assert_eq!(
            (up.url.as_str(), up.stats.url_from, up.stats.replays),
            ("u5", UrlSource::Replay, 2)
        );
        let seen = calls.lock().unwrap().clone();
        assert_eq!(
            &seen[3..],
            &[1, 1],
            "both replays resend chunk 1, the first posted"
        );
        assert_eq!(
            *io.waits.lock().unwrap(),
            vec![Duration::from_secs(30), Duration::from_secs(90)]
        );

        let client = mock_client(|_| {
            reply(&json!({"error_code": 0, "data": {"finished": 1, "fileId": "f6"}}))
        });
        let mut io = TestIo::new(client, 3);
        let err = upload_file_chunked(&mut io, &target(3, false, false), "imei-1", &plan(4, 16))
            .await
            .unwrap_err();
        assert_eq!(err, UploadError::NoUrl);
    }
}
