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
}
