//! Server upload settings for file sends (ADR-035, user-decisions item 27).
//!
//! Official reference, Zalo PC 26.11.10 `pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js`
//! (char offsets, ADR-035 lists the byte offsets):
//! - `maxFileSize` (MB) = `settings.sharefile.max_size_share_file_v3` from `getLoginInfo`
//!   (@8068937) or `setttings.features.sharefile.max_size_share_file_v3` from `getServerInfo`
//!   (@7877850); client default 300 (@8044416).
//! - chunk size = `settings.sharefile.chunk_size_file` when >= 64000, else 256000
//!   (`Aoo2 getDefaultChunkSize` @3954684).
//! - remote config `multi_site_upload` (`C8hE` @4278086) from `settings.features.multi_site_upload`
//!   (`authen-info-config` @14619568 / `server-info-config` @7901111).
//!
//! This module only reads the payload. Every value keeps the key path it came from so the
//! engine log can say which payload carried it; the log holds numbers, booleans and key names only.

use olaz_json::{bool_value, int64};
use serde_json::{Map, Value};

/// One setting read from a payload: absent, present with a value of the wrong type, or present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found<T> {
    Absent,
    Invalid { path: String },
    Value { value: T, path: String },
}

impl<T: Copy> Found<T> {
    #[must_use]
    pub fn value(&self) -> Option<T> {
        match self {
            Self::Value { value, .. } => Some(*value),
            _ => None,
        }
    }
}

impl<T: std::fmt::Display> Found<T> {
    fn log_part(&self, key: &str) -> String {
        match self {
            Self::Absent => format!("{key}=absent"),
            Self::Invalid { path } => format!("{key}=invalid@{path}"),
            Self::Value { value, path } => format!("{key}={value}@{path}"),
        }
    }
}

/// Upload-related server settings found in one `getServerInfo` / `getLoginInfo` payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadSettingsReport {
    pub max_size_share_file_v3: Found<i64>,
    pub chunk_size_file: Found<i64>,
    pub small_file_size_limit: Found<i64>,
    pub zcloud_upload_file_max_size: Found<i64>,
    pub enable_multi_site_api: Found<bool>,
    pub enable_my_cloud: Found<bool>,
    /// `multi_site_upload.enable_file_types` includes File (1).
    pub multi_site_file_type: Found<bool>,
    /// `multi_site_upload.enable_features` includes SendMsg (1).
    pub multi_site_send_msg: Found<bool>,
    pub multi_site_chunk_size: Found<i64>,
    pub multi_site_part_size: Found<i64>,
}

/// `1+6A` upload main type File and feature SendMsg (`@1578178`).
const UPLOAD_TYPE_FILE: i64 = 1;
const FEATURE_SEND_MSG: i64 = 1;

impl UploadSettingsReport {
    /// Reads the settings from a top-level or `data`-wrapped payload, under `setttings` (the
    /// `getServerInfo` spelling) or `settings`. `sharefile` is looked up both directly under the
    /// settings object (login) and under `features` (server info).
    #[must_use]
    pub fn from_payload(payload: &Map<String, Value>) -> Self {
        let roots = settings_roots(payload);
        let sharefile = containers(&roots, &["sharefile"], &["features", "sharefile"]);
        let multi_site = containers(&roots, &["features", "multi_site_upload"], &[]);
        let ms_config: Vec<(String, &Map<String, Value>)> = multi_site
            .iter()
            .filter_map(|(path, m)| {
                m.get("multi_site_api_config")
                    .and_then(Value::as_object)
                    .map(|c| (format!("{path}.multi_site_api_config"), c))
            })
            .collect();
        Self {
            max_size_share_file_v3: find(&sharefile, "max_size_share_file_v3", int_of),
            chunk_size_file: find(&sharefile, "chunk_size_file", int_of),
            small_file_size_limit: find(&multi_site, "small_file_size_limit", int_of),
            zcloud_upload_file_max_size: find(&multi_site, "zcloud_upload_file_max_size", int_of),
            enable_multi_site_api: find(&multi_site, "enable_multi_site_api", bool_of),
            enable_my_cloud: find(&multi_site, "enable_my_cloud", bool_of),
            multi_site_file_type: find(&multi_site, "enable_file_types", |v| {
                contains_number(v, UPLOAD_TYPE_FILE)
            }),
            multi_site_send_msg: find(&multi_site, "enable_features", |v| {
                contains_number(v, FEATURE_SEND_MSG)
            }),
            multi_site_chunk_size: find(&ms_config, "chunk_size", int_of),
            multi_site_part_size: find(&ms_config, "part_size", int_of),
        }
    }

    /// Shape-only engine log line: numbers, booleans and key paths, never ids or text values.
    #[must_use]
    pub fn engine_log_line(&self, source: &str) -> String {
        format!(
            "upload settings: source={source} {} {} {} {} {} {} {} {} {} {}",
            self.max_size_share_file_v3
                .log_part("max_size_share_file_v3"),
            self.chunk_size_file.log_part("chunk_size_file"),
            self.small_file_size_limit.log_part("small_file_size_limit"),
            self.zcloud_upload_file_max_size
                .log_part("zcloud_upload_file_max_size"),
            self.enable_multi_site_api.log_part("enable_multi_site_api"),
            self.enable_my_cloud.log_part("enable_my_cloud"),
            self.multi_site_file_type.log_part("multi_site_file_type"),
            self.multi_site_send_msg.log_part("multi_site_send_msg"),
            self.multi_site_chunk_size.log_part("multi_site_chunk_size"),
            self.multi_site_part_size.log_part("multi_site_part_size"),
        )
    }
}

pub const ONE_MIB: i64 = 1_048_576;
pub const ONE_GIB: i64 = 1_073_741_824;
/// `NDmK` client config `maxFileSize: 300` (MB, @8044416).
pub const DEFAULT_MAX_FILE_SIZE_MB: i64 = 300;
/// `EWsi._getFileSizeLimit`: `maxFileSize || 25` (@4892265).
pub const FALLBACK_MAX_FILE_SIZE_MB: i64 = 25;
/// `Aoo2 getDefaultChunkSize`: server `chunk_size_file` when >= 64000, else 256000 (@3954684).
pub const DEFAULT_CHUNK_SIZE_FILE: i64 = 256_000;
pub const MIN_CHUNK_SIZE_FILE: i64 = 64_000;
/// `DLcZ` part size `v = 20971520` used by `Aoo2.I` (@4541960 / @3954875).
pub const PART_SIZE: i64 = 20 * ONE_MIB;

/// `multi_site_upload` remote config (`C8hE` @4278086) after the validator fallbacks: a value that
/// fails validation keeps the official default, as `validateWithFallback(…, defaults, true)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MultiSiteUpload {
    pub enable_multi_site_api: bool,
    pub enable_my_cloud: bool,
    pub file_type_enabled: bool,
    pub send_msg_enabled: bool,
    pub chunk_size: i64,
    pub part_size: i64,
    pub small_file_size_limit: i64,
    pub zcloud_upload_file_max_size: i64,
}

impl Default for MultiSiteUpload {
    fn default() -> Self {
        Self {
            enable_multi_site_api: false,
            enable_my_cloud: false,
            file_type_enabled: true,
            send_msg_enabled: true,
            chunk_size: 3_145_728,
            part_size: PART_SIZE,
            small_file_size_limit: 100 * ONE_MIB,
            zcloud_upload_file_max_size: ONE_GIB,
        }
    }
}

/// Effective upload settings: client defaults merged with every server payload seen so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadSettings {
    /// `maxFileSize` in MB.
    pub max_file_size_mb: i64,
    /// True once a server payload set `max_file_size_mb` (else the client default).
    pub max_file_size_from_server: bool,
    /// `settings.sharefile.chunk_size_file`, as sent.
    pub chunk_size_file: Option<i64>,
    pub multi_site: MultiSiteUpload,
}

impl Default for UploadSettings {
    fn default() -> Self {
        Self {
            max_file_size_mb: DEFAULT_MAX_FILE_SIZE_MB,
            max_file_size_from_server: false,
            chunk_size_file: None,
            multi_site: MultiSiteUpload::default(),
        }
    }
}

impl UploadSettings {
    /// Merges one payload. `max_size_share_file_v3` overrides only when it is a non-zero number
    /// (@7877850 / @8068937). Multi-site values override per key; an invalid one falls back to the
    /// default (`C8hE` validator: `zcloud_upload_file_max_size` >= 1 GiB, sizes >= 0).
    pub fn apply(&mut self, report: &UploadSettingsReport) {
        if let Some(mb) = report.max_size_share_file_v3.value().filter(|&v| v != 0) {
            self.max_file_size_mb = mb;
            self.max_file_size_from_server = true;
        }
        if let Some(chunk) = report.chunk_size_file.value() {
            self.chunk_size_file = Some(chunk);
        }
        let d = MultiSiteUpload::default();
        let ms = &mut self.multi_site;
        merge_bool(
            &report.enable_multi_site_api,
            &mut ms.enable_multi_site_api,
            d.enable_multi_site_api,
        );
        merge_bool(
            &report.enable_my_cloud,
            &mut ms.enable_my_cloud,
            d.enable_my_cloud,
        );
        merge_bool(
            &report.multi_site_file_type,
            &mut ms.file_type_enabled,
            d.file_type_enabled,
        );
        merge_bool(
            &report.multi_site_send_msg,
            &mut ms.send_msg_enabled,
            d.send_msg_enabled,
        );
        merge_int(
            &report.multi_site_chunk_size,
            &mut ms.chunk_size,
            d.chunk_size,
            0,
        );
        merge_int(
            &report.multi_site_part_size,
            &mut ms.part_size,
            d.part_size,
            0,
        );
        merge_int(
            &report.small_file_size_limit,
            &mut ms.small_file_size_limit,
            d.small_file_size_limit,
            0,
        );
        merge_int(
            &report.zcloud_upload_file_max_size,
            &mut ms.zcloud_upload_file_max_size,
            d.zcloud_upload_file_max_size,
            ONE_GIB,
        );
    }

    /// Chunk size of the default (`asyncfile`) path.
    #[must_use]
    pub fn chunk_size(&self) -> i64 {
        self.chunk_size_file
            .filter(|&c| c >= MIN_CHUNK_SIZE_FILE)
            .unwrap_or(DEFAULT_CHUNK_SIZE_FILE)
    }

    /// `ubQb.c` (@19371471) for a chat file send: multi-site is on, File and SendMsg are enabled,
    /// and the My Cloud conversation also needs `enable_my_cloud`. Olaz chats over the WebSocket.
    #[must_use]
    pub fn uses_multi_site_for_file(&self, is_my_cloud: bool) -> bool {
        let ms = &self.multi_site;
        ms.enable_multi_site_api
            && ms.file_type_enabled
            && ms.send_msg_enabled
            && (!is_my_cloud || ms.enable_my_cloud)
    }

    /// Largest file the official client sends, in bytes: the chat check (`_checkValidFile`
    /// @5026065, `maxFileSize` MB without multi-site) and the upload manager re-check
    /// (`UYGI.uploadFile` @10568999, `EWsi._getFileSizeLimit`) together give
    /// `multi_site && paid ? zcloud_max : min(maxFileSize MB, zcloud_max)`.
    #[must_use]
    pub fn file_size_limit(&self, is_paid: bool, multi_site: bool) -> i64 {
        let zcloud_max = self.multi_site.zcloud_upload_file_max_size;
        if multi_site && is_paid {
            return zcloud_max;
        }
        let mb = if self.max_file_size_mb == 0 {
            FALLBACK_MAX_FILE_SIZE_MB
        } else {
            self.max_file_size_mb
        };
        mb.saturating_mul(ONE_MIB).min(zcloud_max)
    }
}

fn merge_bool(found: &Found<bool>, slot: &mut bool, default: bool) {
    match found {
        Found::Absent => {}
        Found::Invalid { .. } => *slot = default,
        Found::Value { value, .. } => *slot = *value,
    }
}

fn merge_int(found: &Found<i64>, slot: &mut i64, default: i64, min: i64) {
    match found {
        Found::Absent => {}
        Found::Invalid { .. } => *slot = default,
        Found::Value { value, .. } => *slot = if *value >= min { *value } else { default },
    }
}

/// `YVBB._showErrorToast` (@12228774): below 1 GiB `round(MB) + " MB"`, else `round(GB) + " GB"`.
#[must_use]
pub fn file_size_limit_label(limit_bytes: i64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "byte counts far below 2^52")]
    let gb = limit_bytes as f64 / ONE_GIB as f64;
    #[expect(clippy::cast_possible_truncation, reason = "rounded label value")]
    if gb < 1.0 {
        format!("{} MB", js_round(1024.0 * gb) as i64)
    } else {
        format!("{} GB", js_round(gb) as i64)
    }
}

/// JavaScript `Math.round` (halves round up).
fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// `STR_TOAST_ERROR_FILE_SIZE_EXCEEDED` (lang-vi @338590), user-decisions item 27.
#[must_use]
pub fn file_too_large_text(limit_bytes: i64) -> String {
    format!(
        "Không thể gửi file có kích thước vượt giới hạn {}.",
        file_size_limit_label(limit_bytes)
    )
}

/// `STR_TOAST_ERROR_FOLDER_SIZE_EXCEEDED` (lang-vi).
#[must_use]
pub fn folder_too_large_text(limit_bytes: i64) -> String {
    format!(
        "Không thể gửi thư mục có kích thước vượt giới hạn {}.",
        file_size_limit_label(limit_bytes)
    )
}

/// `(path, settings object)` for `[data.]setttings` and `[data.]settings`, in that order.
fn settings_roots(payload: &Map<String, Value>) -> Vec<(String, &Map<String, Value>)> {
    fn push_from<'a>(
        roots: &mut Vec<(String, &'a Map<String, Value>)>,
        prefix: &str,
        root: &'a Map<String, Value>,
    ) {
        for key in ["setttings", "settings"] {
            if let Some(obj) = root.get(key).and_then(Value::as_object) {
                roots.push((format!("{prefix}{key}"), obj));
            }
        }
    }
    let mut roots = Vec::new();
    push_from(&mut roots, "", payload);
    if let Some(data) = payload.get("data").and_then(Value::as_object) {
        push_from(&mut roots, "data.", data);
    }
    roots
}

/// Objects at `primary` (then `secondary`, when not empty) below every settings root.
fn containers<'a>(
    roots: &[(String, &'a Map<String, Value>)],
    primary: &[&str],
    secondary: &[&str],
) -> Vec<(String, &'a Map<String, Value>)> {
    let mut out = Vec::new();
    for keys in [primary, secondary] {
        if keys.is_empty() {
            continue;
        }
        for (root_path, root) in roots {
            let mut cur: Option<&Map<String, Value>> = Some(root);
            for key in keys {
                cur = cur.and_then(|m| m.get(*key)).and_then(Value::as_object);
            }
            if let Some(obj) = cur {
                out.push((format!("{root_path}.{}", keys.join(".")), obj));
            }
        }
    }
    out
}

/// First container that has `key` wins; a present key that does not convert is `Invalid`.
fn find<T>(
    containers: &[(String, &Map<String, Value>)],
    key: &str,
    convert: impl Fn(&Value) -> Option<T>,
) -> Found<T> {
    for (path, obj) in containers {
        if let Some(raw) = obj.get(key) {
            return match convert(raw) {
                Some(value) => Found::Value {
                    value,
                    path: path.clone(),
                },
                None => Found::Invalid { path: path.clone() },
            };
        }
    }
    Found::Absent
}

fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(_) | Value::String(_) => int64(Some(v)),
        _ => None,
    }
}

fn bool_of(v: &Value) -> Option<bool> {
    bool_value(Some(v))
}

fn contains_number(v: &Value, wanted: i64) -> Option<bool> {
    let arr = v.as_array()?;
    Some(arr.iter().any(|item| int_of(item) == Some(wanted)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn absent_everywhere_logs_absent_for_every_key() {
        let report = UploadSettingsReport::from_payload(&obj(json!({"setttings": {}})));
        assert_eq!(report.max_size_share_file_v3, Found::Absent);
        assert_eq!(
            report.engine_log_line("server_info"),
            "upload settings: source=server_info max_size_share_file_v3=absent \
             chunk_size_file=absent small_file_size_limit=absent \
             zcloud_upload_file_max_size=absent enable_multi_site_api=absent \
             enable_my_cloud=absent multi_site_file_type=absent multi_site_send_msg=absent \
             multi_site_chunk_size=absent multi_site_part_size=absent"
        );
    }

    #[test]
    fn server_info_reads_features_sharefile_and_multi_site_with_paths() {
        let report = UploadSettingsReport::from_payload(&obj(json!({
            "setttings": {
                "features": {
                    "sharefile": {"max_size_share_file_v3": 300, "chunk_size_file": "524288"},
                    "multi_site_upload": {
                        "enable_multi_site_api": 1,
                        "enable_my_cloud": false,
                        "enable_file_types": [2, 1, 6],
                        "enable_features": [3],
                        "small_file_size_limit": 104857600,
                        "zcloud_upload_file_max_size": 1073741824u64,
                        "multi_site_api_config": {"chunk_size": 3145728, "part_size": 20971520}
                    }
                }
            }
        })));
        assert_eq!(report.max_size_share_file_v3.value(), Some(300));
        assert_eq!(report.chunk_size_file.value(), Some(524_288));
        assert_eq!(report.enable_multi_site_api.value(), Some(true));
        assert_eq!(report.multi_site_file_type.value(), Some(true));
        assert_eq!(report.multi_site_send_msg.value(), Some(false));
        assert_eq!(
            report.engine_log_line("server_info"),
            "upload settings: source=server_info \
             max_size_share_file_v3=300@setttings.features.sharefile \
             chunk_size_file=524288@setttings.features.sharefile \
             small_file_size_limit=104857600@setttings.features.multi_site_upload \
             zcloud_upload_file_max_size=1073741824@setttings.features.multi_site_upload \
             enable_multi_site_api=true@setttings.features.multi_site_upload \
             enable_my_cloud=false@setttings.features.multi_site_upload \
             multi_site_file_type=true@setttings.features.multi_site_upload \
             multi_site_send_msg=false@setttings.features.multi_site_upload \
             multi_site_chunk_size=3145728@setttings.features.multi_site_upload.multi_site_api_config \
             multi_site_part_size=20971520@setttings.features.multi_site_upload.multi_site_api_config"
        );
    }

    #[test]
    fn login_info_reads_direct_sharefile_under_data_and_prefers_it_over_features() {
        let report = UploadSettingsReport::from_payload(&obj(json!({
            "data": {
                "settings": {
                    "sharefile": {"max_size_share_file_v3": 1024},
                    "features": {"sharefile": {"max_size_share_file_v3": 300, "chunk_size_file": 65536}}
                }
            }
        })));
        assert_eq!(
            report.max_size_share_file_v3,
            Found::Value {
                value: 1024,
                path: "data.settings.sharefile".to_owned()
            }
        );
        assert_eq!(
            report.chunk_size_file,
            Found::Value {
                value: 65_536,
                path: "data.settings.features.sharefile".to_owned()
            }
        );
    }

    #[test]
    fn wrong_types_are_invalid_not_values() {
        let report = UploadSettingsReport::from_payload(&obj(json!({
            "settings": {
                "sharefile": {"max_size_share_file_v3": "big", "chunk_size_file": {"a": 1}},
                "features": {"multi_site_upload": {"enable_multi_site_api": "yes", "enable_file_types": 1}}
            }
        })));
        assert_eq!(
            report.max_size_share_file_v3,
            Found::Invalid {
                path: "settings.sharefile".to_owned()
            }
        );
        assert!(matches!(report.chunk_size_file, Found::Invalid { .. }));
        assert!(matches!(
            report.enable_multi_site_api,
            Found::Invalid { .. }
        ));
        assert!(matches!(report.multi_site_file_type, Found::Invalid { .. }));
        let line = report.engine_log_line("login_info");
        assert!(line.contains("max_size_share_file_v3=invalid@settings.sharefile"));
        assert!(!line.contains("big"), "text values never reach the log");
    }

    #[test]
    fn default_limit_is_300_mb_and_text_is_official() {
        let s = UploadSettings::default();
        assert_eq!(s.file_size_limit(false, false), 300 * ONE_MIB);
        assert_eq!(s.file_size_limit(true, false), 300 * ONE_MIB);
        assert_eq!(
            file_too_large_text(s.file_size_limit(false, false)),
            "Không thể gửi file có kích thước vượt giới hạn 300 MB."
        );
        assert_eq!(s.chunk_size(), 256_000);
        assert!(!s.uses_multi_site_for_file(false));
    }

    #[test]
    fn limit_table_free_paid_multi_site() {
        let mut s = UploadSettings::default();
        for (mb, paid, ms, want) in [
            (25, false, false, 25 * ONE_MIB),
            (300, false, true, 300 * ONE_MIB),
            (300, true, true, ONE_GIB),
            (1024, false, false, ONE_GIB),
            (2048, false, false, ONE_GIB),
            (2048, true, false, ONE_GIB),
            (2048, true, true, ONE_GIB),
        ] {
            s.max_file_size_mb = mb;
            assert_eq!(
                s.file_size_limit(paid, ms),
                want,
                "mb={mb} paid={paid} ms={ms}"
            );
        }
        s.max_file_size_mb = 0;
        assert_eq!(s.file_size_limit(false, false), 25 * ONE_MIB);
        s.max_file_size_mb = 300;
        s.multi_site.zcloud_upload_file_max_size = 2 * ONE_GIB;
        assert_eq!(s.file_size_limit(true, true), 2 * ONE_GIB);
    }

    #[test]
    fn labels_round_like_javascript() {
        assert_eq!(file_size_limit_label(100 * ONE_MIB), "100 MB");
        assert_eq!(file_size_limit_label(300 * ONE_MIB), "300 MB");
        assert_eq!(file_size_limit_label(1024 * ONE_MIB), "1 GB");
        assert_eq!(file_size_limit_label(ONE_GIB + ONE_GIB / 2), "2 GB");
        assert_eq!(file_size_limit_label(1_572_864), "2 MB");
    }

    #[test]
    fn apply_merges_payloads_and_falls_back_on_invalid() {
        let mut s = UploadSettings::default();
        s.apply(&UploadSettingsReport::from_payload(&obj(json!({
            "data": {"settings": {
                "sharefile": {"max_size_share_file_v3": 100, "chunk_size_file": 65536},
                "features": {"multi_site_upload": {
                    "enable_multi_site_api": true,
                    "zcloud_upload_file_max_size": 5,
                    "multi_site_api_config": {"chunk_size": 1048576}
                }}
            }}
        }))));
        assert_eq!(s.max_file_size_mb, 100);
        assert_eq!(s.chunk_size(), 65_536);
        assert!(s.uses_multi_site_for_file(false));
        assert!(
            !s.uses_multi_site_for_file(true),
            "My Cloud needs enable_my_cloud"
        );
        assert_eq!(
            s.multi_site.zcloud_upload_file_max_size, ONE_GIB,
            "below 1 GiB is invalid"
        );
        assert_eq!(s.multi_site.chunk_size, 1_048_576);
        // A later payload without the keys keeps them; a zero limit is ignored.
        s.apply(&UploadSettingsReport::from_payload(&obj(json!({
            "setttings": {"features": {"sharefile": {"max_size_share_file_v3": 0, "chunk_size_file": 1000}}}
        }))));
        assert_eq!(s.max_file_size_mb, 100);
        assert_eq!(s.chunk_size(), 256_000, "below 64000 falls back to 256000");
        assert!(s.multi_site.enable_multi_site_api);
    }
}
