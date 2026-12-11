//! The signed-in user's own profile, as the official "Cập nhật thông tin" modal and "Mã QR của tôi" use it:
//! `me-v2` for the current values, `/api/social/profile/update` (`updateProfileMe`), `/api/profile/upavatar`
//! (`updateProfileAvatar`) and `/api/friend/mget-qr` (`getQRProfileUser`).

use olaz_json::{int64, string};
use olaz_net::{ApiRequest, MultipartPart, NetError, Transport};
use serde_json::{Value, json};

use crate::api::ZaloApi;
use crate::error::ApiError;
use crate::util::{data_object, swift_json};

/// The editable fields of my profile (official `UPDATE_PROFILE` modal).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MyProfileDetail {
    pub name: String,
    /// 0 Nam, 1 Nữ.
    pub gender: i64,
    /// `YYYY-MM-DD`, empty when the server has none.
    pub dob: String,
}

/// Reads name / gender / birthday from a `me-v2` answer (`data.profile`). `sdob` is `dd/mm/yyyy`; `dob` is unix
/// seconds and is the fallback.
#[must_use]
pub fn parse_my_profile_detail(resp: &serde_json::Map<String, Value>) -> Option<MyProfileDetail> {
    let data = data_object(resp);
    let profile = data.get("profile").and_then(Value::as_object)?;
    let name = [
        string(profile.get("zaloName")),
        string(profile.get("displayName")),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let gender = int64(profile.get("gender")).unwrap_or(0);
    let sdob = string(profile.get("sdob"));
    let mut parts = sdob.split('/');
    let dob = match (parts.next(), parts.next(), parts.next()) {
        (Some(d), Some(m), Some(y)) if d.len() == 2 && m.len() == 2 && y.len() == 4 => {
            format!("{y}-{m}-{d}")
        }
        _ => int64(profile.get("dob"))
            .filter(|s| *s != 0)
            .map(ymd_from_unix)
            .unwrap_or_default(),
    };
    Some(MyProfileDetail { name, gender, dob })
}

/// `YYYY-MM-DD` of a unix time in UTC+7 (the birthday is a local midnight on the official client).
fn ymd_from_unix(secs: i64) -> String {
    // Civil-from-days (H. Hinnant), on the Vietnam calendar day.
    let days = (secs + 7 * 3600).div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Payload of `updateProfileMe`: the profile and (empty) business info as JSON strings, plus the language.
#[must_use]
pub fn update_profile_payload(name: &str, gender: i64, dob: &str) -> Value {
    json!({
        "profile": swift_json(&json!({"name": name, "gender": gender, "dob": dob})),
        "biz": "{}",
        "language": "vi",
    })
}

impl<T: Transport> ZaloApi<T> {
    /// `GET profile /api/social/profile/me-v2` read for the update form.
    pub async fn fetch_my_profile_detail(&self) -> Result<Option<MyProfileDetail>, ApiError> {
        let resp = self
            .get(
                ApiRequest::new("profile", "/api/social/profile/me-v2")
                    .query("os", "8")
                    .payload(json!({"avatar_size": 160, "imei": self.imei()})),
            )
            .await?;
        Ok(parse_my_profile_detail(&resp))
    }

    /// Official `updateProfileMe`: `POST profile /api/social/profile/update`.
    pub async fn update_my_profile(
        &self,
        name: &str,
        gender: i64,
        dob: &str,
    ) -> Result<(), ApiError> {
        self.post(
            ApiRequest::new("profile", "/api/social/profile/update")
                .payload(update_profile_payload(name, gender, dob)),
        )
        .await?;
        Ok(())
    }

    /// Official `updateProfileAvatar`: multipart `POST file /api/profile/upavatar`, `fileContent` = the JPEG.
    pub async fn upload_my_avatar(&self, jpeg: &[u8], side: i64) -> Result<(), ApiError> {
        if jpeg.is_empty() || side <= 0 {
            return Err(ApiError::Net(NetError::InvalidUrl(
                "upavatar:empty".to_owned(),
            )));
        }
        let meta = json!({
            "origin": {"width": side, "height": side},
            "processed": {"width": side, "height": side, "size": jpeg.len()},
        });
        let req = ApiRequest::new("file", "/api/profile/upavatar").payload(json!({
            "avatarSize": 160,
            "clientId": self.client().next_client_id(),
            "language": "vi",
            "metaData": swift_json(&meta),
        }));
        let part = MultipartPart {
            field_name: "fileContent".to_owned(),
            file_name: "avatar.jpg".to_owned(),
            mime_type: "image/jpeg".to_owned(),
            data: jpeg.to_vec(),
        };
        self.post_multipart(req, part).await?;
        Ok(())
    }

    /// Official `getQRProfileUser`: `POST friend /api/friend/mget-qr {fids}` → `{uid: qr image url}`.
    pub async fn fetch_qr_code(&self, uid: &str) -> Result<Option<String>, ApiError> {
        let resp = self
            .post(ApiRequest::new("friend", "/api/friend/mget-qr").payload(json!({"fids": [uid]})))
            .await?;
        let url = string(data_object(&resp).get(uid));
        Ok((!url.is_empty()).then_some(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_parse_reads_sdob_then_dob() {
        let resp = json!({"data": {"profile": {"zaloName": "Linh", "displayName": "L", "gender": 1,
                                                "sdob": "05/09/1999", "dob": 1}}});
        let d = parse_my_profile_detail(resp.as_object().unwrap()).unwrap();
        assert_eq!(
            d,
            MyProfileDetail {
                name: "Linh".into(),
                gender: 1,
                dob: "1999-09-05".into()
            }
        );

        // 1999-09-05 00:00 UTC+7 = 936464400.
        let resp = json!({"data": {"profile": {"displayName": "L", "dob": 936_464_400_i64}}});
        let d = parse_my_profile_detail(resp.as_object().unwrap()).unwrap();
        assert_eq!(
            (d.name.as_str(), d.gender, d.dob.as_str()),
            ("L", 0, "1999-09-05")
        );

        let resp = json!({"data": {"profile": {"zaloName": "X"}}});
        assert_eq!(
            parse_my_profile_detail(resp.as_object().unwrap())
                .unwrap()
                .dob,
            ""
        );
        assert!(parse_my_profile_detail(json!({"data": {}}).as_object().unwrap()).is_none());
    }

    #[test]
    fn update_payload_matches_official() {
        assert_eq!(
            update_profile_payload("Việt Linh", 0, "2000-01-31"),
            json!({"profile": r#"{"dob":"2000-01-31","gender":0,"name":"Việt Linh"}"#,
                   "biz": "{}", "language": "vi"})
        );
    }
}
