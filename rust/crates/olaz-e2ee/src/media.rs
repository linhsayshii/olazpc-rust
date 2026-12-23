//! Messages about an uploaded, already encrypted photo, video or file, and GIFs: the file keys travel as Signal ciphers.

use olaz_api::{GifRow, SendMessageResult};
use serde_json::{Value, json};

use crate::wire::{JsonObject, object};
use crate::{E2ee, Endpoint, PostError, bytes};
use olaz_wire::strip_user_prefix;

/// A photo on the server. The keys are the base64 `e2esession` tokens of the photo and of its small copy.
#[derive(Clone, Default)]
pub struct SealedPhoto {
    pub photo_id: String,
    pub width: i64,
    pub height: i64,
    /// Size of the encrypted bytes.
    pub hd_size: i64,
    pub normal_url: String,
    pub hd_url: String,
    pub raw_url: String,
    pub ori_url: String,
    pub key: String,
    pub thumb_url: String,
    pub thumb_key: String,
    /// The server's own `thumbUrl`, when it made one.
    pub server_thumb: String,
}

#[derive(Clone, Default)]
pub struct SealedFile {
    pub file_id: String,
    pub url: String,
    pub key: String,
    pub name: String,
    /// Lowercase, without the dot.
    pub ext: String,
    pub size: i64,
    pub md5_hex: String,
    /// `fdata` of a zipped folder (`fType` 2).
    pub folder: Option<String>,
}

/// A video on the server. The keys are the base64 `e2esession` tokens of the video and of its poster.
#[derive(Clone, Default)]
pub struct SealedVideo {
    pub url: String,
    pub key: String,
    /// Empty when there is no poster.
    pub thumb_url: String,
    pub thumb_key: String,
    pub duration_ms: i64,
    pub width: i64,
    pub height: i64,
    /// Size of the plain bytes.
    pub size: i64,
}

/// `url` with a key (or its cipher) in the `e2esession` parameter.
#[must_use]
pub fn with_session(url: &str, session: &str) -> String {
    if url.is_empty() || session.is_empty() {
        return url.to_owned();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}e2esession={session}")
}

/// The server wants numeric ids as numbers.
fn id_value(id: &str) -> Value {
    id.parse::<i64>().map_or_else(|_| id.into(), Value::from)
}

impl E2ee {
    /// Whether something can be encrypted for the chat. Ask before uploading any byte.
    pub async fn ready(&self, uid: &str, conv_id: &str) -> bool {
        let peer = strip_user_prefix(conv_id);
        let _one_at_a_time = self.sending.lock().await;
        !peer.is_empty() && self.ensure_sessions(uid, &peer).await
    }

    /// Official `sendFileAsync(…, isPhoto: true)`, 16004.
    pub async fn send_photo(
        &self,
        uid: &str,
        conv_id: &str,
        client_id: &str,
        ttl: i64,
        desc: &str,
        p: &SealedPhoto,
    ) -> Result<SendMessageResult, String> {
        let mut params = object(json!({"width": p.width, "height": p.height}));
        let (hd, raw) = (
            with_session(&p.hd_url, &p.key),
            with_session(&p.raw_url, &p.key),
        );
        params.insert("hd".to_owned(), hd.as_str().into());
        for (name, url) in [
            ("hdUrl", &hd),
            ("rawUrl", &raw),
            ("rawThumbUrl", &p.server_thumb),
        ] {
            if !url.is_empty() {
                params.insert(name.to_owned(), url.as_str().into());
            }
        }
        let params = Value::from(params).to_string();
        let values = [desc, &params, &p.thumb_key, &p.key, &p.key, &p.key, &p.key];
        let values = values.map(bytes).to_vec();
        let fields = |c: &[String]| -> Option<JsonObject> {
            let [desc, params, thumb, normal, hd, raw, ori] = c else {
                return None;
            };
            Some(object(json!({
                "photoId": id_value(&p.photo_id), "desc": desc, "prmE2EE": params,
                "width": p.width, "height": p.height, "hdSize": p.hd_size,
                "thumbUrl": with_session(&p.thumb_url, thumb), "normalUrl": with_session(&p.normal_url, normal),
                "hdUrl": with_session(&p.hd_url, hd), "rawUrl": with_session(&p.raw_url, raw),
                "oriUrl": with_session(&p.ori_url, ori),
                "zsource": -1, "jcp": "{\"convertible\":true}",
            })))
        };
        let to = Endpoint::plain("photo");
        self.post(uid, conv_id, client_id, ttl, to, values, fields)
            .await
            .map_err(PostError::text)
    }

    /// 16005.
    pub async fn send_file(
        &self,
        uid: &str,
        conv_id: &str,
        client_id: &str,
        ttl: i64,
        f: &SealedFile,
    ) -> Result<SendMessageResult, String> {
        let params = json!({
            "checksum": f.md5_hex, "checksumSha": "", "fType": if f.folder.is_some() { 2 } else { 1 },
            "fdata": f.folder.as_deref().unwrap_or("{}"), "fileExt": f.ext, "fileSize": f.size,
        });
        let values = [f.key.as_str(), "", &params.to_string(), &f.name, ""];
        let values = values.map(bytes).to_vec();
        let fields = |c: &[String]| -> Option<JsonObject> {
            let [key, _, params, name, thumb] = c else {
                return None;
            };
            Some(object(json!({
                "fileId": id_value(&f.file_id), "fileUrl": with_session(&f.url, key), "prmE2EE": params,
                "fileName": name, "thumb": thumb,
            })))
        };
        let to = Endpoint::plain("file");
        self.post(uid, conv_id, client_id, ttl, to, values, fields)
            .await
            .map_err(PostError::text)
    }

    /// Official `forwardMessage(…, MSGTYPE_FORWARD_VIDEO)`, 16012.
    pub async fn send_video(
        &self,
        uid: &str,
        conv_id: &str,
        client_id: &str,
        ttl: i64,
        v: &SealedVideo,
    ) -> Result<SendMessageResult, String> {
        let params = json!({
            "duration": v.duration_ms, "fileSize": v.size, "video_height": v.height, "video_rotation": 0,
            "video_width": v.width,
        });
        let values = ["", v.key.as_str(), &v.thumb_key, &params.to_string()];
        let values = values.map(bytes).to_vec();
        let fields = |c: &[String]| -> Option<JsonObject> {
            let [title, key, thumb, params] = c else {
                return None;
            };
            let info = json!({
                "videoUrl": with_session(&v.url, key), "thumbUrl": with_session(&v.thumb_url, thumb),
                "prmE2EE": params, "title": title, "duration": v.duration_ms, "width": v.width,
                "height": v.height, "fileSize": v.size,
            });
            Some(object(json!({"msgInfo": info.to_string()})))
        };
        let to = Endpoint {
            path: "forward",
            msg_type: Some(5),
            version: 0,
        };
        self.post(uid, conv_id, client_id, ttl, to, values, fields)
            .await
            .map_err(PostError::text)
    }

    /// 16011. Nothing is uploaded: the link, its size and the still picture are encrypted.
    pub async fn send_gif(
        &self,
        uid: &str,
        conv_id: &str,
        client_id: &str,
        ttl: i64,
        gif: &GifRow,
    ) -> Result<SendMessageResult, String> {
        let params = json!({"width": gif.width, "height": gif.height});
        let values = [gif.url.as_str(), &params.to_string(), &gif.thumb];
        let values = values.map(bytes).to_vec();
        let fields = |c: &[String]| -> Option<JsonObject> {
            let [href, params, thumb] = c else {
                return None;
            };
            Some(object(json!({
                "href": href, "prmE2EE": params, "thumb": thumb, "width": gif.width, "height": gif.height,
                "msg": "", "type": 0, "src": -1, "action": "recommend.gif",
            })))
        };
        let to = Endpoint::plain("gif");
        self.post(uid, conv_id, client_id, ttl, to, values, fields)
            .await
            .map_err(PostError::text)
    }
}
