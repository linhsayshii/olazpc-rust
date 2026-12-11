//! "Cộng đồng" (community) checks that hold no core state (ADR-033 off-actor commands, like `features.rs`).
//!
//! Official reference, Zalo PC 26.11.10 (`lazy/main-startup.*.js` `checkUpgradeCondition` / `checkCreateCondition`,
//! `compact-app-pc.*.js` `COMMUNITY_ACCOUNT_VERIFY` popup):
//! - create a community: the account must be verified (`/api/social/profile/verification/status` `status == 1`),
//!   else the "Định danh tài khoản" popup;
//! - upgrade a group: `/api/group/quota/community` must answer `canUpgr`, then the same verification;
//! - the popup's "Gửi tin nhắn định danh" sends `/api/social/ekyc/push-oa`.
//!
//! The group mutations themselves (create with `groupType` 2, upgrade, settings, disband) go through the
//! groups domain of the actor. Log lines are shape-only (ADR-008).

use olaz_api::{ApiError, GroupPendingMember, JsonObject, ZaloApi};
use olaz_net::Transport;
use serde_json::Value;

/// `VerificationStatus.VERIFIED`.
pub const VERIFIED: i64 = 1;

/// What the account still needs before creating / upgrading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommunityGate {
    /// Go ahead.
    Ready,
    /// Not verified: show the "Định danh tài khoản" popup with this text.
    Verify { status: i64, text: String },
    /// Refused (quota, error): show this text.
    Refused { text: String },
}

/// Why the gate is checked: decides the popup text and the `push-oa` type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommunityPurpose {
    Create,
    Upgrade,
}

impl CommunityPurpose {
    /// `tIXy` `UPGRADE_COMMUNITY` / `CREATE_COMMUNITY`.
    #[must_use]
    pub const fn push_type(self) -> &'static str {
        match self {
            Self::Create => "CREATE_COMMUNITY",
            Self::Upgrade => "UPGRADE_COMMUNITY",
        }
    }
}

/// STR_GROUP_PRIVACY_ERROR.
pub const COMMUNITY_ERROR_TEXT: &str = "Có lỗi xảy ra. Vui lòng thử lại.";
/// STR_GROUP_PRIVACY_CANNOT_UPGRADE_COMMUNITY.
pub const CANNOT_UPGRADE_TEXT: &str = "Chưa thể nâng cấp nhóm lên cộng đồng";
/// STR_GROUP_PRIVACY_VERIFY_SENT_OA.
pub const VERIFY_SENT_TEXT: &str = "Đã gửi tin nhắn định danh";
/// STR_GROUP_PRIVACY_VERIFY_SEND_OA_FAIL.
pub const VERIFY_SEND_FAILED_TEXT: &str = "Gửi tin nhắn định danh không thành công";

/// The popup text for a status that is not verified (`STR_GROUP_PRIVACY_VERIFY_*`).
#[must_use]
pub fn verify_text(status: i64, purpose: CommunityPurpose) -> String {
    match status {
        // PENDING_MANUAL_REVIEW, PENDING_CONTACT_REVIEW
        -3 | -2 => "Thông tin đang chờ duyệt".to_owned(),
        // AUTO_REVIEW_FAILED, MANUAL_REVIEW_FAILED
        -1 | -6 => "Xác thực không thành công".to_owned(),
        _ => match purpose {
            CommunityPurpose::Create => "Tài khoản của bạn chưa đủ điều kiện để tạo cộng đồng. Vui lòng thực hiện định danh tài khoản theo các bước sau:",
            CommunityPurpose::Upgrade => "Tài khoản của bạn chưa đủ điều kiện nâng cấp nhóm lên cộng đồng. Vui lòng thực hiện định danh tài khoản theo các bước sau:",
        }
        .to_owned(),
    }
}

/// The gate from the verification status answer.
#[must_use]
pub fn gate_from_status(
    status: &Result<Option<i64>, ApiError>,
    purpose: CommunityPurpose,
) -> CommunityGate {
    match status {
        Ok(Some(VERIFIED)) => CommunityGate::Ready,
        Ok(Some(s)) => CommunityGate::Verify {
            status: *s,
            text: verify_text(*s, purpose),
        },
        // NEED_VERIFY when the answer has no status.
        Ok(None) => CommunityGate::Verify {
            status: -5,
            text: verify_text(-5, purpose),
        },
        Err(_) => CommunityGate::Refused {
            text: COMMUNITY_ERROR_TEXT.to_owned(),
        },
    }
}

/// `checkCommunityQuota`: `canUpgr` lets the upgrade go on; otherwise the answer's `content` (a server text) or
/// the official "cannot upgrade" title.
#[must_use]
pub fn quota_refusal(quota: &Result<JsonObject, ApiError>) -> Option<String> {
    match quota {
        Ok(data) if olaz_json::bool_value(data.get("canUpgr")) == Some(true) => None,
        Ok(data) => Some(
            data.get("content")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(CANNOT_UPGRADE_TEXT)
                .to_owned(),
        ),
        Err(_) => Some(COMMUNITY_ERROR_TEXT.to_owned()),
    }
}

/// Before "Tạo cộng đồng".
pub async fn check_create<T: Transport>(api: &ZaloApi<T>) -> CommunityGate {
    gate_from_status(
        &api.profile_verification_status().await,
        CommunityPurpose::Create,
    )
}

/// Before "Nâng cấp lên cộng đồng".
pub async fn check_upgrade<T: Transport>(api: &ZaloApi<T>, group_id: &str) -> CommunityGate {
    if let Some(text) = quota_refusal(&api.community_quota(Some(group_id)).await) {
        return CommunityGate::Refused { text };
    }
    gate_from_status(
        &api.profile_verification_status().await,
        CommunityPurpose::Upgrade,
    )
}

/// "Gửi tin nhắn định danh": the card text to show.
pub async fn send_verification<T: Transport>(
    api: &ZaloApi<T>,
    uid: &str,
    group_name: Option<&str>,
    purpose: CommunityPurpose,
) -> (bool, String) {
    match api
        .push_verification_message(uid, group_name, purpose.push_type())
        .await
    {
        Ok(_) => (true, VERIFY_SENT_TEXT.to_owned()),
        Err(_) => (false, VERIFY_SEND_FAILED_TEXT.to_owned()),
    }
}

/// "Chặn khỏi nhóm" list; `None` when it could not be read.
pub async fn blocked_members<T: Transport>(
    api: &ZaloApi<T>,
    group_id: &str,
) -> Option<Vec<GroupPendingMember>> {
    api.fetch_group_blocked(group_id).await.ok()
}

#[cfg(test)]
mod tests {
    use olaz_net::{NetError, ZaloSessionError};
    use serde_json::json;

    use super::*;

    fn err() -> ApiError {
        ApiError::Net(NetError::Session(ZaloSessionError {
            code: 1,
            message: "x".to_owned(),
            url: "/x".to_owned(),
        }))
    }

    #[test]
    fn verification_gate() {
        assert_eq!(
            gate_from_status(&Ok(Some(1)), CommunityPurpose::Create),
            CommunityGate::Ready
        );
        let CommunityGate::Verify { status, text } =
            gate_from_status(&Ok(None), CommunityPurpose::Upgrade)
        else {
            panic!("needs verification");
        };
        assert_eq!(status, -5);
        assert!(text.contains("nâng cấp nhóm lên cộng đồng"));
        assert!(matches!(
            gate_from_status(&Ok(Some(-3)), CommunityPurpose::Create),
            CommunityGate::Verify { text, .. } if text == "Thông tin đang chờ duyệt"
        ));
        assert!(matches!(
            gate_from_status(&Err(err()), CommunityPurpose::Create),
            CommunityGate::Refused { text } if text == COMMUNITY_ERROR_TEXT
        ));
    }

    #[test]
    fn quota_answer() {
        let ok = json!({"canUpgr": true})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(quota_refusal(&Ok(ok)), None);
        let refused = json!({"canUpgr": false, "content": " Hết lượt "})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(quota_refusal(&Ok(refused)).as_deref(), Some("Hết lượt"));
        let bare = json!({"canUpgr": 0})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            quota_refusal(&Ok(bare)).as_deref(),
            Some(CANNOT_UPGRADE_TEXT)
        );
        assert_eq!(
            quota_refusal(&Err(err())).as_deref(),
            Some(COMMUNITY_ERROR_TEXT)
        );
    }
}
