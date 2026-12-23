//! Uploads and sends a photo, a video or a file, plain or encrypted (Mac: `ZaloMediaUpload*.swift`). No GTK here.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use olaz_api::{NetworkWait, UploadError, UploadIo, UploadPlan, UploadTarget, ZaloApi, upload_file_chunked};
use olaz_core::media::{UploadFileError, UploadedFileResult, UploadedPhotoResult, UploadedVideoResult};
use olaz_core::runner::WsDriver;
use olaz_core::upload_settings::PART_SIZE;
use olaz_e2ee::E2ee;
use olaz_e2ee::media::{SealedFile, SealedPhoto, SealedVideo, with_session};
use olaz_json::string;
use olaz_media::OutgoingFile;
use olaz_net::{ApiRequest, MultipartPart, NetError, NetworkErrorKind, Transport};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio::time::sleep;

type Data = Map<String, Value>;

/// `photo_original/upload` takes 1 MiB at a time.
const PHOTO_CHUNK: usize = 1024 * 1024;
/// Chunk size of the one retry after `asyncfile/upload` answered 112 (it refuses some sizes, among them its own default).
const RETRY_CHUNK: u64 = 512_000;
const PHOTO_URLS: [&str; 4] = ["normalUrl", "hdUrl", "rawUrl", "oriUrl"];
const THUMB_URLS: [&str; 5] = ["rawUrl", "oriUrl", "hdUrl", "normalUrl", "thumbUrl"];
/// A video goes up in pieces of 1 MiB, one after the other.
const VIDEO_CHUNK: u64 = 1024 * 1024;
const POSTER_URLS: [&str; 6] = ["thumbUrl", "url", "normalUrl", "hdUrl", "fileUrl", "oriUrl"];

pub struct Photo {
    pub conv_id: String,
    pub file_name: String,
    pub data: Vec<u8>,
    /// A small JPEG for an encrypted chat, where the server cannot make one.
    pub thumb: Option<Vec<u8>>,
    pub width: i64,
    pub height: i64,
    pub desc: String,
    pub ttl: i64,
}

pub struct File {
    pub conv_id: String,
    pub path: PathBuf,
    pub file_name: String,
    pub size: u64,
    /// `fdata` and file count of a zipped folder.
    pub folder: Option<(String, u64)>,
    pub client_id: Option<i64>,
    pub chunk_size: u64,
    pub ttl: i64,
    pub row: Option<Row>,
}

/// The row of a file on its way: asked whether the user stopped it, and told how far it is (0 to 1).
pub struct Row {
    pub stop: watch::Receiver<bool>,
    pub tell: Box<dyn Fn(f64) + Send + Sync>,
}

pub struct Video {
    pub conv_id: String,
    pub path: PathBuf,
    pub file_name: String,
    pub size: u64,
    /// A JPEG of its start.
    pub poster: Option<Vec<u8>>,
    pub duration_ms: i64,
    pub width: i64,
    pub height: i64,
    pub ttl: i64,
}

/// The encrypted side of a send: the state and this account's id.
pub type Secret<'a> = Option<(&'a E2ee, &'a str)>;

pub struct Uploader<T: Transport> {
    pub api: Arc<ZaloApi<T>>,
    pub ws: Arc<dyn WsDriver>,
}

/// The plain id and whether it is a group's.
fn thread(conv_id: &str) -> (String, bool) {
    if olaz_wire::is_group_id(conv_id) {
        (olaz_wire::clean_group_id(conv_id), true)
    } else {
        (olaz_wire::strip_user_prefix(conv_id), false)
    }
}

fn first_url(data: &Data, keys: &[&str]) -> String {
    keys.iter().map(|k| string(data.get(*k))).find(|u| !u.is_empty()).unwrap_or_default()
}

fn or(value: String, other: &str) -> String {
    if value.is_empty() { other.to_owned() } else { value }
}

fn id_value(id: &str) -> Value {
    id.parse::<i64>().map_or_else(|_| id.into(), Value::from)
}

/// Lowercase, without the dot; empty when there is none.
pub fn extension(name: &str) -> String {
    std::path::Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn video_mime(name: &str) -> &'static str {
    match extension(name).as_str() {
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "m4v" => "video/x-m4v",
        "3gp" => "video/3gpp",
        _ => "application/octet-stream",
    }
}

fn image_mime(name: &str) -> &'static str {
    match extension(name).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    }
}

/// The id of the sent message, wherever the answer carries it.
fn message_id(answer: &Data, client_id: i64) -> String {
    let data = answer.get("data").and_then(Value::as_object);
    let nested = data.and_then(|d| d.get("data")).and_then(Value::as_object);
    [data, nested, Some(answer)]
        .into_iter()
        .flatten()
        .flat_map(|d| ["msgId", "globalMsgId", "minGlobalMsgId"].map(|k| string(d.get(k)).trim().to_owned()))
        .find(|id| !id.is_empty() && id != "0")
        .unwrap_or_else(|| client_id.to_string())
}

fn is_auth(e: &NetError) -> bool {
    matches!(e, NetError::Session(s) if s.is_auth_error())
}

fn failed(e: NetError) -> UploadFileError {
    match e {
        NetError::Session(s) => UploadFileError::Session { code: s.code, message: s.message },
        NetError::Network { .. } => UploadFileError::Network,
        NetError::Cancelled => UploadFileError::Cancelled,
        other => UploadFileError::Other(other.to_string()),
    }
}

fn refused(message: impl Into<String>) -> UploadFileError {
    UploadFileError::Session { code: -1, message: message.into() }
}

fn not_ready() -> UploadFileError {
    refused("Chưa có phiên mã hóa đầu cuối với người nhận.")
}

/// Fresh for every file: a key is never used twice.
fn new_key() -> ([u8; 32], [u8; 12]) {
    (rand::random(), rand::random())
}

fn seal(plain: &[u8]) -> Result<(Vec<u8>, String), UploadFileError> {
    let (key, iv) = new_key();
    let (cipher, token) =
        olaz_media::encrypt_e2ee_file(plain, &key, &iv).map_err(|_| refused("Không thể mã hóa ảnh đầu cuối."))?;
    Ok((cipher, olaz_media::session_text(&token)))
}

impl<T: Transport + 'static> Uploader<T> {
    fn client_id(&self) -> i64 {
        self.api.client().next_client_id()
    }

    /// Sends a photo. With `secret` it is encrypted here first and never goes out in the clear.
    pub async fn photo(&self, p: Photo, secret: Secret<'_>) -> Result<UploadedPhotoResult, UploadFileError> {
        let client_id = self.client_id();
        let (url, msg_id) = match secret {
            None => self.plain_photo(&p, client_id).await?,
            Some((e2ee, uid)) => {
                if olaz_wire::is_group_id(&p.conv_id) || !e2ee.ready(uid, &p.conv_id).await {
                    return Err(not_ready());
                }
                let sealed = self.sealed_photo(&p, client_id).await?;
                let sent = e2ee.send_photo(uid, &p.conv_id, &client_id.to_string(), p.ttl, &p.desc, &sealed).await;
                (with_session(&sealed.hd_url, &sealed.key), sent.map_err(refused)?.msg_id)
            }
        };
        let cli_msg_id = client_id.to_string();
        Ok(UploadedPhotoResult { url, msg_id: or(msg_id, &cli_msg_id), cli_msg_id, width: p.width, height: p.height })
    }

    /// Uploads the chunks in order and stops at the first refusal. Returns the `data` that carries a link, with the
    /// photo id of any answer in it.
    async fn photo_chunks(
        &self,
        conv_id: &str,
        name: &str,
        mime: &str,
        data: &[u8],
        client_id: i64,
        sealed_as: Option<&str>,
    ) -> Result<Data, NetError> {
        let (id, group) = thread(conv_id);
        let (path, kind, to) = if group {
            ("/api/group/photo_original/upload", "11", "grid")
        } else {
            ("/api/message/photo_original/upload", "2", "toid")
        };
        let (mut found, mut photo_id) = (Data::new(), String::new());
        for (i, chunk) in data.chunks(PHOTO_CHUNK).enumerate() {
            let mut payload = json!({
                "totalChunk": data.len().div_ceil(PHOTO_CHUNK), "chunkId": i + 1, "totalSize": data.len(),
                "fileName": name, "clientId": client_id, "imei": self.api.client().imei(),
                "isE2EE": i32::from(sealed_as.is_some()), "jxl": 0, to: id,
            });
            if let Some(kind) = sealed_as {
                payload["eeType"] = kind.into();
            }
            let request = ApiRequest::new("file", path).query("type", kind).payload(payload);
            let part = MultipartPart {
                field_name: "chunkContent".to_owned(),
                file_name: name.to_owned(),
                mime_type: mime.to_owned(),
                data: chunk.to_vec(),
            };
            let mut answer = self.api.client().post_multipart(&request, &part).await?;
            let Some(Value::Object(d)) = answer.remove("data") else { continue };
            photo_id = or(string(d.get("photoId")), &photo_id);
            if !first_url(&d, &PHOTO_URLS).is_empty() || !first_url(&d, &["thumbUrl"]).is_empty() {
                found = d;
            }
        }
        if string(found.get("photoId")).is_empty() && !photo_id.is_empty() {
            found.insert("photoId".to_owned(), photo_id.into());
        }
        Ok(found)
    }

    async fn plain_photo(&self, p: &Photo, client_id: i64) -> Result<(String, String), UploadFileError> {
        let (id, group) = thread(&p.conv_id);
        let mime = image_mime(&p.file_name);
        let common = |extra: Value| {
            let mut body = json!({
                "clientId": client_id, "desc": p.desc, "width": p.width, "height": p.height, "ttl": p.ttl,
                "imei": self.api.client().imei(),
            });
            if group {
                body["grid"] = id.as_str().into();
                body["visibility"] = 0.into();
            } else {
                body["toid"] = id.as_str().into();
            }
            if let (Value::Object(body), Value::Object(extra)) = (&mut body, extra) {
                body.extend(extra);
            }
            body
        };
        match self.photo_chunks(&p.conv_id, &p.file_name, mime, &p.data, client_id, None).await {
            Err(e) if is_auth(&e) => return Err(failed(e)),
            Err(e) => eprintln!("olaz: photo chunks refused, sending in one request ({})", kind_of(&e)),
            Ok(up) => {
                let normal = first_url(&up, &["normalUrl", "hdUrl", "oriUrl"]);
                let photo_id = or(string(up.get("photoId")), &string(up.get("clientFileId")));
                if !normal.is_empty() && !photo_id.is_empty() {
                    let hd = or(string(up.get("hdUrl")), &normal);
                    let body = common(json!({
                        "photoId": id_value(&photo_id), "rawUrl": normal, "oriUrl": normal, "normalUrl": normal,
                        "hdUrl": hd, "thumbUrl": or(string(up.get("thumbUrl")), &normal), "hdSize": p.data.len(),
                        "zsource": -1, "jcp": "{\"convertible\":true}",
                    }));
                    let path =
                        if group { "/api/group/photo_original/send" } else { "/api/message/photo_original/send" };
                    match self.api.client().post(&ApiRequest::new("file", path).payload(body)).await {
                        Ok(answer) => return Ok((hd, message_id(&answer, client_id))),
                        // The server may have posted it: a second try could show the photo twice.
                        Err(e) if is_auth(&e) || !e.is_safe_to_resend() => return Err(failed(e)),
                        Err(e) => eprintln!("olaz: photo send refused, sending in one request ({})", kind_of(&e)),
                    }
                }
            }
        }
        let (path, kind) = if group { ("/api/group/sendpt", "11") } else { ("/api/message/photo", "2") };
        let request = ApiRequest::new("file", path).query("type", kind).payload(common(json!({})));
        let part = MultipartPart {
            field_name: "fileContent".to_owned(),
            file_name: p.file_name.clone(),
            mime_type: mime.to_owned(),
            data: p.data.clone(),
        };
        let answer = self.api.client().post_multipart(&request, &part).await.map_err(failed)?;
        let data = answer.get("data").and_then(Value::as_object);
        let url = data.map(|d| first_url(d, &["hdUrl", "normalUrl", "url"])).unwrap_or_default();
        Ok((url, message_id(&answer, client_id)))
    }

    /// Encrypts and uploads the photo and its small copy, each with its own key.
    async fn sealed_photo(&self, p: &Photo, client_id: i64) -> Result<SealedPhoto, UploadFileError> {
        let mime = image_mime(&p.file_name);
        let (cipher, key) = seal(&p.data)?;
        let mut up =
            self.photo_chunks(&p.conv_id, &p.file_name, mime, &cipher, client_id, Some("HD")).await.map_err(failed)?;
        let photo_id = string(up.get("photoId"));
        if first_url(&up, &PHOTO_URLS).is_empty() && !photo_id.is_empty() {
            // The server is still working on it; the socket tells the link.
            let url = self.file_done(&photo_id, Duration::from_secs(30)).await.unwrap_or_default();
            up = Data::from_iter([("hdUrl".to_owned(), url.as_str().into()), ("normalUrl".to_owned(), url.into())]);
        }
        let normal_url = first_url(&up, &PHOTO_URLS);
        if normal_url.is_empty() {
            return Err(refused("Tải ảnh mã hóa lên thất bại."));
        }
        let mut sealed = SealedPhoto {
            photo_id,
            width: p.width,
            height: p.height,
            hd_size: i64::try_from(cipher.len()).unwrap_or(0),
            hd_url: or(string(up.get("hdUrl")), &normal_url),
            raw_url: or(string(up.get("rawUrl")), &normal_url),
            ori_url: or(string(up.get("oriUrl")), &normal_url),
            server_thumb: string(up.get("thumbUrl")),
            thumb_url: normal_url.clone(),
            thumb_key: key.clone(),
            normal_url,
            key,
        };
        // Without a small copy the phone shows the photo itself.
        if let Some(thumb) = &p.thumb {
            let (cipher, key) = seal(thumb)?;
            let id = self.client_id();
            let up = self.photo_chunks(&p.conv_id, "thumb.jpg", "image/jpeg", &cipher, id, Some("normal")).await;
            let url = up.map(|d| first_url(&d, &THUMB_URLS)).unwrap_or_default();
            if !url.is_empty() {
                (sealed.thumb_url, sealed.thumb_key) = (url, key);
            }
        }
        Ok(sealed)
    }

    async fn file_done(&self, id: &str, timeout: Duration) -> Option<String> {
        for _ in 0..20 {
            if self.ws.is_authed().await {
                break;
            }
            sleep(Duration::from_millis(150)).await;
        }
        self.ws.wait_for_file_done(id.to_owned(), timeout).await
    }

    /// Sends a file from disk; with `secret` it is encrypted while it is read.
    pub async fn file(&self, f: File, secret: Secret<'_>) -> Result<UploadedFileResult, UploadFileError> {
        if let Some((e2ee, uid)) = secret
            && (olaz_wire::is_group_id(&f.conv_id) || !e2ee.ready(uid, &f.conv_id).await)
        {
            return Err(not_ready());
        }
        let client_id = f.client_id.unwrap_or_else(|| self.client_id());
        let cli_msg_id = client_id.to_string();
        let bytes = async {
            let up = self.file_chunks(&f, client_id, secret.is_some(), f.chunk_size).await;
            let refused = matches!(up, Err(UploadError::Server { code: 112 }));
            if refused && f.size > f.chunk_size && f.chunk_size != RETRY_CHUNK {
                return self.file_chunks(&f, client_id, secret.is_some(), RETRY_CHUNK).await;
            }
            up
        };
        // Only the bytes can be stopped; what follows posts the message.
        let up = tokio::select! {
            up = bytes => up,
            () = stopped(f.row.as_ref()) => return Err(UploadFileError::Cancelled),
        };
        let (file_id, url, md5_hex, token) = up.map_err(|e| match e {
            UploadError::Network(e) => failed(e),
            UploadError::Server { code } => UploadFileError::Session { code, message: String::new() },
            UploadError::Read => UploadFileError::Other("upload: read".to_owned()),
            UploadError::NoFinishFlag | UploadError::NoUrl => refused("Tải tệp lên thất bại."),
        })?;
        let (ext, size) = (extension(&f.file_name), i64::try_from(f.size).unwrap_or(0));
        if let Some((e2ee, uid)) = secret {
            let key = token.map(|t| olaz_media::session_text(&t)).ok_or_else(|| refused("Không thể mã hóa tệp."))?;
            let folder = f.folder.map(|(fdata, _)| fdata);
            let sealed = SealedFile { file_id, url, key, name: f.file_name, ext, size, md5_hex, folder };
            let sent = e2ee.send_file(uid, &f.conv_id, &cli_msg_id, f.ttl, &sealed).await.map_err(refused)?;
            let url = with_session(&sealed.url, &sealed.key);
            return Ok(UploadedFileResult { url, msg_id: or(sent.msg_id, &cli_msg_id), cli_msg_id });
        }
        let (id, group) = thread(&f.conv_id);
        let (fdata, count) = f.folder.clone().unwrap_or_else(|| ("{}".to_owned(), 0));
        let (path, to) =
            if group { ("/api/group/asyncfile/msg", "grid") } else { ("/api/message/asyncfile/msg", "toid") };
        let body = json!({
            "fileId": id_value(&file_id), "checksum": md5_hex, "checksumSha": "", "extension": ext, "totalSize": size,
            "fileName": f.file_name, "clientId": client_id, "fType": if f.folder.is_some() { 2 } else { 1 },
            "fileCount": count, "fdata": fdata, "ttl": f.ttl, "imei": self.api.client().imei(), "fileUrl": url, to: id,
        });
        let answer = self.api.client().post(&ApiRequest::new("file", path).payload(body)).await.map_err(failed)?;
        Ok(UploadedFileResult { url, msg_id: message_id(&answer, client_id), cli_msg_id })
    }

    /// The file id, its link, the MD5 of the plaintext and the key token.
    async fn file_chunks(
        &self,
        f: &File,
        client_id: i64,
        sealed: bool,
        chunk_size: u64,
    ) -> Result<(String, String, String, Option<Vec<u8>>), UploadError> {
        let (thread_id, is_group) = thread(&f.conv_id);
        let target = UploadTarget {
            thread_id,
            is_group,
            file_name: f.file_name.clone(),
            mime_type: "application/octet-stream".to_owned(),
            total_size: f.size,
            client_id,
            is_e2ee: sealed,
        };
        let plan = UploadPlan::official(f.size, chunk_size, u64::try_from(PART_SIZE).unwrap_or(0));
        let row = f.row.as_ref();
        let mut source = Source { up: self, path: &f.path, total: f.size, sealed, reader: None, row };
        let done = upload_file_chunked(&mut source, &target, &self.api.client().imei(), &plan).await?;
        let (md5, token) = source.reader.as_ref().and_then(OutgoingFile::finished).ok_or(UploadError::Read)?;
        Ok((done.file_id, done.url, md5, token))
    }

    /// Sends a video that phones play in the chat. One the server does not take that way goes as a file, encrypted
    /// again in an encrypted chat.
    // shortcut: no progress and no cancel, the core has no row for it before it is sent (as on the Mac).
    pub async fn video(&self, v: Video, secret: Secret<'_>) -> Result<UploadedVideoResult, UploadFileError> {
        if let Some((e2ee, uid)) = secret
            && (olaz_wire::is_group_id(&v.conv_id) || !e2ee.ready(uid, &v.conv_id).await)
        {
            return Err(not_ready());
        }
        let client_id = self.client_id();
        let mut sent = UploadedVideoResult {
            url: String::new(),
            thumb_url: String::new(),
            msg_id: String::new(),
            cli_msg_id: client_id.to_string(),
            width: v.width,
            height: v.height,
            duration_ms: v.duration_ms,
        };
        match self.video_bytes(&v, client_id, secret.is_some()).await {
            Err(e) if is_auth(&e) => return Err(failed(e)),
            Err(e) => eprintln!("olaz: video refused, sending a file ({})", kind_of(&e)),
            Ok(None) => eprintln!("olaz: video without a link, sending a file"),
            Ok(Some(sealed)) => {
                sent.url = with_session(&sealed.url, &sealed.key);
                sent.thumb_url = with_session(&sealed.thumb_url, &sealed.thumb_key);
                let posted = match secret {
                    Some((e2ee, uid)) => {
                        let id = client_id.to_string();
                        let answer = e2ee.send_video(uid, &v.conv_id, &id, v.ttl, &sealed).await;
                        Some(answer.map_err(refused)?.msg_id)
                    }
                    None => match self.plain_video(&v, &sealed, client_id).await {
                        Ok(id) => Some(id),
                        // The server may have posted it: a second try could show the video twice.
                        Err(e) if is_auth(&e) || !e.is_safe_to_resend() => return Err(failed(e)),
                        Err(e) => {
                            eprintln!("olaz: video send refused, sending a file ({})", kind_of(&e));
                            None
                        }
                    },
                };
                if let Some(id) = posted {
                    sent.msg_id = or(id, &sent.cli_msg_id);
                    return Ok(sent);
                }
            }
        }
        let file = File {
            conv_id: v.conv_id,
            path: v.path,
            file_name: v.file_name,
            size: v.size,
            folder: None,
            client_id: None,
            chunk_size: RETRY_CHUNK,
            ttl: v.ttl,
            row: None,
        };
        let file = self.file(file, secret).await?;
        (sent.url, sent.msg_id, sent.cli_msg_id) = (file.url, file.msg_id, file.cli_msg_id);
        Ok(sent)
    }

    /// The video and its picture on the server. The keys are empty for a plain chat; `None` when no link came.
    async fn video_bytes(&self, v: &Video, client_id: i64, sealed: bool) -> Result<Option<SealedVideo>, NetError> {
        let unreadable = || NetError::network(NetworkErrorKind::Other, "read");
        let mut source = Source { up: self, path: &v.path, total: v.size, sealed, reader: None, row: None };
        source.begin().await.map_err(|_| unreadable())?;
        let chunks = v.size.div_ceil(VIDEO_CHUNK).max(1);
        let mut found = Data::new();
        for n in 1..=chunks {
            let part =
                source.read_chunks(1, VIDEO_CHUNK).await.ok().and_then(|mut c| c.pop()).ok_or_else(unreadable)?;
            let piece = Piece { kind: "file", name: &v.file_name, total: v.size, n, chunks, client_id, sealed };
            let answer = self.video_piece(&v.conv_id, &piece, part).await?;
            if !first_url(&answer, &["fileId", "clientFileId", "fileUrl", "videoUrl", "url"]).is_empty() {
                found = answer;
            }
        }
        let token = source.reader.as_ref().and_then(OutgoingFile::finished).ok_or_else(unreadable)?.1;
        let mut url = first_url(&found, &["fileUrl", "videoUrl", "url"]);
        let id = first_url(&found, &["fileId", "clientFileId"]);
        if url.is_empty() && !id.is_empty() {
            url = self.file_done(&id, Duration::from_secs(15)).await.unwrap_or_default();
        }
        if url.is_empty() {
            return Ok(None);
        }
        let mut out = SealedVideo {
            url,
            key: token.map(|t| olaz_media::session_text(&t)).unwrap_or_default(),
            duration_ms: v.duration_ms,
            width: v.width,
            height: v.height,
            size: i64::try_from(v.size).unwrap_or(0),
            ..SealedVideo::default()
        };
        // A video without a picture is still a video.
        if let Some(poster) = &v.poster {
            let (data, key) = match sealed {
                true => seal(poster).map_err(|_| unreadable())?,
                false => (poster.clone(), String::new()),
            };
            let (total, client_id) = (data.len() as u64, self.client_id());
            let piece = Piece { kind: "thumb", name: "thumb.jpg", total, n: 1, chunks: 1, client_id, sealed };
            let url = self.video_piece(&v.conv_id, &piece, data).await.map(|d| first_url(&d, &POSTER_URLS));
            if let Some(url) = url.ok().filter(|u| !u.is_empty()) {
                (out.thumb_url, out.thumb_key) = (url, key);
            }
        }
        Ok(Some(out))
    }

    /// One piece of a video or its picture. A refusal of 112 is tried again after 10 s, a lost connection after 20 s,
    /// each once.
    async fn video_piece(&self, conv_id: &str, p: &Piece<'_>, data: Vec<u8>) -> Result<Data, NetError> {
        let (id, group) = thread(conv_id);
        let (side, kind, to) = if group { ("group", "11", "grid") } else { ("message", "2", "toid") };
        let payload = json!({
            "totalChunk": p.chunks, "fileName": p.name, "clientId": p.client_id, "totalSize": p.total,
            "imei": self.api.client().imei(), "isE2EE": i32::from(p.sealed), "chunkId": p.n, to: id,
        });
        let request = ApiRequest::new("file", format!("/api/{side}/video/{}/upload", p.kind))
            .query("type", kind)
            .payload(payload);
        let part = MultipartPart {
            field_name: "chunkContent".to_owned(),
            file_name: p.name.to_owned(),
            mime_type: if p.kind == "thumb" { "image/jpeg" } else { video_mime(p.name) }.to_owned(),
            data,
        };
        let (mut refused, mut lost) = (false, false);
        loop {
            let pause = match self.api.client().post_multipart(&request, &part).await {
                Ok(mut answer) => {
                    return Ok(match answer.remove("data") {
                        Some(Value::Object(d)) => d,
                        _ => Data::new(),
                    });
                }
                Err(NetError::Session(s)) if s.code == 112 && !refused => {
                    refused = true;
                    10
                }
                Err(NetError::Network { kind, .. }) if kind != NetworkErrorKind::Timeout && !lost => {
                    lost = true;
                    20
                }
                Err(e) => return Err(e),
            };
            sleep(Duration::from_secs(pause)).await;
        }
    }

    async fn plain_video(&self, v: &Video, up: &SealedVideo, client_id: i64) -> Result<String, NetError> {
        let (id, group) = thread(&v.conv_id);
        let info = json!({
            "videoUrl": up.url, "thumbUrl": up.thumb_url, "duration": v.duration_ms, "width": v.width,
            "height": v.height, "fileSize": v.size, "title": "",
        });
        let mut body = json!({
            "msgType": 5, "msgInfo": info.to_string(), "clientId": client_id, "ttl": v.ttl,
            "imei": self.api.client().imei(),
        });
        if group {
            body["grid"] = id.into();
            body["visibility"] = 0.into();
        } else {
            body["toId"] = id.into();
        }
        let path = if group { "/api/group/forward" } else { "/api/message/forward" };
        let answer = self.api.client().post(&ApiRequest::new("file", path).payload(body)).await?;
        Ok(message_id(&answer, client_id))
    }
}

struct Piece<'a> {
    /// "file" or "thumb".
    kind: &'static str,
    name: &'a str,
    total: u64,
    /// From 1.
    n: u64,
    chunks: u64,
    client_id: i64,
    sealed: bool,
}

/// Comes back when the user stopped the upload, never otherwise.
async fn stopped(row: Option<&Row>) {
    if let Some(row) = row
        && row.stop.clone().wait_for(|stop| *stop).await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

/// The kind of failure for the log, never the server's text.
fn kind_of(e: &NetError) -> String {
    match e {
        NetError::Session(s) => format!("code {}", s.code),
        NetError::Http { status, .. } => format!("http {status}"),
        NetError::Network { kind, .. } => format!("{kind:?}"),
        _ => "other".to_owned(),
    }
}

struct Source<'a, T: Transport> {
    up: &'a Uploader<T>,
    path: &'a PathBuf,
    total: u64,
    sealed: bool,
    reader: Option<OutgoingFile>,
    row: Option<&'a Row>,
}

#[async_trait]
impl<T: Transport + 'static> UploadIo for Source<'_, T> {
    async fn begin(&mut self) -> Result<(), UploadError> {
        // A restart must not repeat a key over the same positions of another stream.
        let (path, total, key) = (self.path.clone(), self.total, self.sealed.then(new_key));
        let open = tokio::task::spawn_blocking(move || OutgoingFile::open(&path, total, key));
        self.reader = Some(open.await.map_err(|_| UploadError::Read)?.map_err(|_| UploadError::Read)?);
        Ok(())
    }

    async fn read_chunks(&mut self, count: u64, chunk_size: u64) -> Result<Vec<Vec<u8>>, UploadError> {
        let mut reader = self.reader.take().ok_or(UploadError::Read)?;
        let read = tokio::task::spawn_blocking(move || {
            let chunks = reader.read_chunks(count, chunk_size);
            (reader, chunks)
        });
        let (reader, chunks) = read.await.map_err(|_| UploadError::Read)?;
        self.reader = Some(reader);
        chunks.map_err(|_| UploadError::Read)
    }

    async fn post(&self, req: &ApiRequest, part: &MultipartPart, timeout: Duration) -> Result<Data, NetError> {
        self.up.api.client().post_multipart_unchecked(req, part, Some(timeout)).await
    }

    async fn wait_file_done(&self, file_id: &str, timeout: Duration) -> Option<String> {
        let started = tokio::time::Instant::now();
        let url = self.up.ws.wait_for_file_done(file_id.to_owned(), timeout).await;
        if url.is_none() {
            // Without a live socket the answer comes at once; the replays still happen at their time.
            sleep(timeout.saturating_sub(started.elapsed())).await;
        }
        url
    }

    async fn sleep(&self, duration: Duration) {
        sleep(duration).await;
    }

    async fn wait_for_network(&self, timeout: Duration) -> NetworkWait {
        if self.up.ws.is_authed().await {
            return NetworkWait::AlreadyUp;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            sleep(Duration::from_secs(1)).await;
            if self.up.ws.is_authed().await {
                return NetworkWait::Restored;
            }
        }
        NetworkWait::TimedOut
    }

    fn progress(&self, sent: u64, total: u64) {
        if let Some(row) = self.row {
            (row.tell)(sent as f64 / total.max(1) as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use olaz_core::ActorSink;
    use olaz_core::runner::WsStartParams;
    use olaz_net::mock::MockTransport;
    use olaz_net::{
        LoginAccount, NetworkErrorKind, RawResponse, RequestSpec, SessionClient, ZaloDomains, ZaloSessionError,
    };
    use olaz_ws::transport::CursorMap;
    use tokio::runtime::Handle;

    use super::*;

    const KEY: &[u8] = b"0123456789abcdef";

    /// A socket that knows one finished file.
    struct Ws(&'static str);

    #[async_trait]
    impl WsDriver for Ws {
        fn start(&self, _: WsStartParams, _: ActorSink, _: &Handle) {}
        fn stop(&self, _: bool) {}
        fn reconnect(&self) {}
        fn record_file_done(&self, _: String, _: String) {}
        async fn send_frame(&self, _: u16, _: u8, _: Option<Vec<u8>>) -> bool {
            false
        }
        async fn send_frame_versioned(&self, _: u16, _: u8, _: u8, _: Option<Vec<u8>>) -> bool {
            false
        }
        async fn send_request(&self, _: u16, _: u8, _: u8, _: Option<String>, _: Data, _: Duration) -> Option<Data> {
            None
        }
        async fn wait_for_file_done(&self, id: String, _: Duration) -> Option<String> {
            (id == "77" && !self.0.is_empty()).then(|| self.0.to_owned())
        }
        async fn is_authed(&self) -> bool {
            true
        }
        async fn current_cursors(&self) -> CursorMap {
            CursorMap::default()
        }
        async fn seed_cursors(&self, _: CursorMap) {}
    }

    type Seen = Arc<std::sync::Mutex<Vec<(String, Value, Vec<u8>)>>>;

    /// An uploader whose server answers with `answer(path, how many requests came before, parameters)`; `seen` keeps the path, the
    /// decrypted parameters and the file bytes of every request.
    fn uploader(
        ws: &'static str,
        mut answer: impl FnMut(&str, usize, &Value) -> Result<Value, NetError> + Send + 'static,
    ) -> (Uploader<MockTransport>, Seen) {
        let seen = Seen::default();
        let log = Arc::clone(&seen);
        let transport = MockTransport::from_fn(move |r: &RequestSpec| {
            let body = r.body.clone().unwrap_or_default();
            let text = String::from_utf8_lossy(&body).into_owned();
            let params = r.query_value("params").map(str::to_owned).unwrap_or_else(|| {
                let form = url_form(&text);
                form.into_iter().find(|(k, _)| k == "params").unwrap().1
            });
            let params: Value = serde_json::from_str(&olaz_crypto::decode_aes(KEY, &params).unwrap()).unwrap();
            // The bytes between the part's headers and the closing boundary.
            let start = body.windows(4).position(|w| w == b"\r\n\r\n").map_or(0, |i| i + 4);
            let end = body.windows(4).rposition(|w| w == b"\r\n--").unwrap_or(start);
            let mut log = log.lock().unwrap();
            let n = log.len();
            let result = answer(&r.path(), n, &params);
            log.push((r.path(), params, body[start..end.max(start)].to_vec()));
            result.map(|v| RawResponse::new(200, v.to_string().into_bytes()))
        });
        let client = SessionClient::new(transport, "imei".to_owned(), "test".to_owned());
        let account = LoginAccount { user_id: "100".to_owned(), ..LoginAccount::default() };
        let mut domains = ZaloDomains::default();
        domains.service_candidates.insert("file".to_owned(), vec!["https://file.test".to_owned()]);
        client.update_credentials(account, KEY.to_vec(), "sek".to_owned(), Some(domains));
        (Uploader { api: Arc::new(ZaloApi::new(client)), ws: Arc::new(Ws(ws)) }, seen)
    }

    fn url_form(body: &str) -> Vec<(String, String)> {
        let decode = |s: &str| {
            let (mut out, mut bytes) = (Vec::new(), s.bytes());
            while let Some(b) = bytes.next() {
                if b == b'%' {
                    let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
                    out.push(u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap());
                } else {
                    out.push(b);
                }
            }
            String::from_utf8(out).unwrap()
        };
        body.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (decode(k), decode(v))).collect()
    }

    fn ok(data: Value) -> Result<Value, NetError> {
        Ok(json!({"error_code": 0, "data": data}))
    }

    fn photo(conv_id: &str, size: usize) -> Photo {
        Photo {
            conv_id: conv_id.to_owned(),
            file_name: "a.jpg".to_owned(),
            data: (0..size).map(|i| (i % 251) as u8).collect(),
            thumb: Some(b"nho".to_vec()),
            width: 40,
            height: 30,
            desc: "chú thích".to_owned(),
            ttl: 5,
        }
    }

    #[tokio::test]
    async fn a_photo_goes_up_in_chunks_and_is_sent_once() {
        let (up, seen) = uploader("", |path, n, _| match (path, n) {
            (_, 0) => ok(json!({"photoId": "9"})),
            (_, 1) => ok(json!({"normalUrl": "https://n", "hdUrl": "https://h", "photoId": 9})),
            _ => ok(json!({"msgId": 123})),
        });
        let sent = up.photo(photo("g55", PHOTO_CHUNK + 5), None).await.unwrap();
        assert_eq!((sent.url.as_str(), sent.msg_id.as_str()), ("https://h", "123"));
        let seen = seen.lock().unwrap();
        let paths: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
        let upload = "/api/group/photo_original/upload";
        assert_eq!(paths, [upload, upload, "/api/group/photo_original/send"]);
        assert_eq!((seen[0].2.len(), seen[1].2.len()), (PHOTO_CHUNK, 5));
        assert_eq!(
            (&seen[1].1["chunkId"], &seen[1].1["totalChunk"], &seen[1].1["isE2EE"]),
            (&json!(2), &json!(2), &json!(0))
        );
        let send = &seen[2].1;
        assert_eq!((&send["photoId"], &send["grid"], &send["desc"]), (&json!(9), &json!("55"), &json!("chú thích")));
        assert_eq!((&send["ttl"], &send["thumbUrl"], &send["visibility"]), (&json!(5), &json!("https://n"), &json!(0)));
    }

    /// Repeating a send the server may have taken would show the photo twice.
    #[tokio::test]
    async fn only_a_refused_photo_is_sent_another_way() {
        let uploaded = || ok(json!({"normalUrl": "https://n", "photoId": 9}));
        let (up, seen) = uploader("", move |_, n, _| match n {
            0 => uploaded(),
            _ => Err(NetError::network(NetworkErrorKind::Timeout, "")),
        });
        assert_eq!(up.photo(photo("200", 5), None).await.unwrap_err(), UploadFileError::Network);
        assert_eq!(seen.lock().unwrap().len(), 2);

        let refuse = |code: i64| {
            Err(NetError::Session(ZaloSessionError { code, message: "không".to_owned(), url: String::new() }))
        };
        let (up, seen) = uploader("", move |path, _, _| match path {
            "/api/message/photo" => ok(json!({"msgId": "8", "hdUrl": "https://one"})),
            _ => refuse(114),
        });
        let sent = up.photo(photo("200", PHOTO_CHUNK * 2), None).await.unwrap();
        assert_eq!((sent.url.as_str(), sent.msg_id.as_str()), ("https://one", "8"));
        // The first refused chunk ends the chunk upload.
        assert_eq!(seen.lock().unwrap().len(), 2);

        let (up, seen) = uploader("", move |_, _, _| refuse(600));
        let error = up.photo(photo("200", 5), None).await.unwrap_err();
        assert!(matches!(error, UploadFileError::Session { code: 600, .. }));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_encrypted_photo_leaves_as_cipher_only() {
        let (up, seen) = uploader("https://late", |_, n, _| match n {
            // The main photo is still being worked on, the small one is ready.
            0 => ok(json!({"photoId": "77"})),
            _ => ok(json!({"photoId": "78", "rawUrl": "https://small"})),
        });
        let p = photo("200", 5000);
        let sealed = up.sealed_photo(&p, 1).await.unwrap();
        assert_eq!((sealed.photo_id.as_str(), sealed.hd_url.as_str()), ("77", "https://late"));
        assert_eq!((sealed.thumb_url.as_str(), sealed.hd_size), ("https://small", 5000));
        assert_ne!(sealed.key, sealed.thumb_key);
        let seen = seen.lock().unwrap();
        assert_eq!((&seen[0].1["isE2EE"], &seen[0].1["eeType"]), (&json!(1), &json!("HD")));
        assert_eq!(seen[1].1["eeType"], "normal");
        for (body, key, plain) in
            [(&seen[0].2, &sealed.key, p.data.as_slice()), (&seen[1].2, &sealed.thumb_key, b"nho".as_slice())]
        {
            assert_ne!(body, plain);
            let link = olaz_media::MediaLink::parse(&with_session("https://h/a", key)).unwrap();
            let olaz_media::SecureChoice::Stream(cipher) = link.secure else { panic!("no key") };
            assert_eq!(cipher.decrypt(body).unwrap(), plain);
        }
    }

    fn file(path: PathBuf, size: u64, folder: Option<(String, u64)>) -> File {
        File {
            conv_id: "200".to_owned(),
            path,
            file_name: "Báo cáo.PDF".to_owned(),
            size,
            folder,
            client_id: Some(42),
            chunk_size: 1000,
            ttl: 0,
            row: None,
        }
    }

    fn video(path: PathBuf, size: u64) -> Video {
        let (conv_id, file_name) = ("g55".to_owned(), "Biển.MP4".to_owned());
        let poster = Some(b"poster".to_vec());
        Video { conv_id, path, file_name, size, poster, duration_ms: 1500, width: 40, height: 30, ttl: 7 }
    }

    #[tokio::test(start_paused = true)]
    async fn a_video_is_sent_once_and_as_a_file_when_the_server_refuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        let size = VIDEO_CHUNK + 5;
        std::fs::write(&path, vec![7_u8; usize::try_from(size).unwrap()]).unwrap();
        let refuse =
            |code: i64| Err(NetError::Session(ZaloSessionError { code, message: String::new(), url: String::new() }));
        let (up, seen) = uploader("https://late", move |path, n, _| match path {
            // The first piece is refused once.
            "/api/group/video/file/upload" if n == 0 => refuse(112),
            "/api/group/video/file/upload" => ok(json!({"fileId": 77})),
            "/api/group/video/thumb/upload" => ok(json!({"url": "https://t"})),
            _ => ok(json!({"msgId": 9})),
        });
        let sent = up.video(video(path.clone(), size), None).await.unwrap();
        assert_eq!(
            (sent.url.as_str(), sent.thumb_url.as_str(), sent.msg_id.as_str()),
            ("https://late", "https://t", "9")
        );
        {
            let seen = seen.lock().unwrap();
            let sizes: Vec<usize> = seen.iter().map(|s| s.2.len()).collect();
            assert_eq!(sizes[..4], [1024 * 1024, 1024 * 1024, 5, 6]);
            assert_eq!((&seen[2].1["chunkId"], &seen[2].1["totalChunk"]), (&json!(2), &json!(2)));
            let (path, body, _) = seen.last().unwrap();
            assert_eq!((path.as_str(), &body["msgType"], &body["ttl"]), ("/api/group/forward", &json!(5), &json!(7)));
            let info: Value = serde_json::from_str(body["msgInfo"].as_str().unwrap()).unwrap();
            assert_eq!((&info["duration"], &info["thumbUrl"]), (&json!(1500), &json!("https://t")));
        }

        let (up, seen) = uploader("", move |path, _, _| match path {
            "/api/group/video/file/upload" => refuse(114),
            "/api/group/asyncfile/msg" => ok(json!({"msgId": "5"})),
            _ => ok(json!({"fileId": "31", "finished": 1, "url": "https://f/31"})),
        });
        let sent = up.video(video(path.clone(), size), None).await.unwrap();
        assert_eq!((sent.url.as_str(), sent.msg_id.as_str()), ("https://f/31", "5"));
        // The first refused piece ends the video upload.
        assert_eq!(seen.lock().unwrap().iter().filter(|s| s.0.contains("/video/")).count(), 1);

        // Repeating a send the server may have taken would show the video twice.
        let (up, seen) = uploader("", move |path, _, _| match path {
            "/api/group/forward" => Err(NetError::network(NetworkErrorKind::Timeout, "")),
            _ => ok(json!({"fileId": 1, "fileUrl": "https://v"})),
        });
        assert_eq!(up.video(video(path, size), None).await.unwrap_err(), UploadFileError::Network);
        assert!(!seen.lock().unwrap().iter().any(|s| s.0.contains("asyncfile")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stopped_file_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, [7_u8; 2500]).unwrap();
        let (up, seen) = uploader("", |_, _, _| ok(json!({"fileId": "31", "finished": 1})));
        let (stop, stopped) = watch::channel(false);
        let told = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&told);
        let mut f = file(path, 2500, None);
        // Stopped by the user after the first piece; the server never tells the link.
        let tell = move |part: f64| {
            log.lock().unwrap().push(part);
            if part > 0.3 {
                stop.send_replace(true);
            }
        };
        f.row = Some(Row { stop: stopped, tell: Box::new(tell) });
        assert_eq!(up.file(f, None).await.unwrap_err(), UploadFileError::Cancelled);
        assert_eq!(*told.lock().unwrap(), [0.0, 0.4]);
        assert!(!seen.lock().unwrap().iter().any(|s| s.0.ends_with("/msg")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_is_sent_after_its_last_chunk_and_retried_with_another_chunk_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, [7_u8; 2500]).unwrap();
        // Refuses the file in two chunks, as the server does for some chunk sizes, however often it is asked.
        let (up, seen) = uploader("", |path, _, params| match path.ends_with("/msg") {
            true => ok(json!({"msgId": "5"})),
            false if params["totalChunk"] == 2 => Ok(json!({"error_code": 112})),
            false => ok(json!({"fileId": "31", "finished": 1, "url": "https://f/31"})),
        });
        let mut f = file(path.clone(), 2500, Some(("{\"type\":1}".to_owned(), 3)));
        f.chunk_size = 2000;
        let sent = up.file(f, None).await.unwrap();
        assert_eq!((sent.url.as_str(), sent.msg_id.as_str(), sent.cli_msg_id.as_str()), ("https://f/31", "5", "42"));
        let seen = seen.lock().unwrap();
        let (path, msg, _) = seen.last().unwrap();
        assert_eq!(path, "/api/message/asyncfile/msg");
        assert_eq!((&msg["fileId"], &msg["toid"], &msg["totalSize"]), (&json!(31), &json!("200"), &json!(2500)));
        assert_eq!((&msg["fType"], &msg["fileCount"], &msg["extension"]), (&json!(2), &json!(3), &json!("pdf")));
        assert_eq!(msg["checksum"].as_str().unwrap().len(), 32);
        assert_eq!(seen[seen.len() - 2].1["totalChunk"], 1);
    }
}
