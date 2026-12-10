//! `CoreEngine` commands for the "Cộng đồng" checks that hold no core state (`olaz_core::community`, ADR-033):
//! verification before creating / upgrading, the verification message, and the blocked-members list. The
//! mutations (create with `groupType` 2, upgrade, settings, disband, unblock) are group commands in `core.rs`.

use olaz_core::community::{self, CommunityGate, CommunityPurpose};

use crate::core::CoreEngine;
use crate::error::CoreError;
use crate::groups::GroupPendingMemberRecord;
use crate::runtime::run;

/// What the account still needs before creating a community or upgrading a group.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum CommunityGateRecord {
    Ready,
    /// Show the "Định danh tài khoản" popup with `text`; `status` is the verification status.
    Verify {
        status: i64,
        text: String,
    },
    Refused {
        text: String,
    },
}

impl From<CommunityGate> for CommunityGateRecord {
    fn from(g: CommunityGate) -> Self {
        match g {
            CommunityGate::Ready => Self::Ready,
            CommunityGate::Verify { status, text } => Self::Verify { status, text },
            CommunityGate::Refused { text } => Self::Refused { text },
        }
    }
}

/// Answer of "Gửi tin nhắn định danh".
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CommunityVerifySendRecord {
    pub ok: bool,
    pub text: String,
}

const fn purpose(upgrade: bool) -> CommunityPurpose {
    if upgrade {
        CommunityPurpose::Upgrade
    } else {
        CommunityPurpose::Create
    }
}

#[uniffi::export]
impl CoreEngine {
    /// Before "Tạo cộng đồng": the account must be verified.
    pub async fn check_community_create(&self) -> Result<CommunityGateRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move { community::check_create(&api).await.into() }).await
    }

    /// Before "Nâng cấp lên cộng đồng": quota, then verification.
    pub async fn check_community_upgrade(
        &self,
        group_id: String,
    ) -> Result<CommunityGateRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move { community::check_upgrade(&api, &group_id).await.into() }).await
    }

    /// "Gửi tin nhắn định danh" (`upgrade`: about upgrading `group_name`, else creating).
    pub async fn send_community_verification(
        &self,
        uid: String,
        group_name: Option<String>,
        upgrade: bool,
    ) -> Result<CommunityVerifySendRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let (ok, text) =
                community::send_verification(&api, &uid, group_name.as_deref(), purpose(upgrade))
                    .await;
            CommunityVerifySendRecord { ok, text }
        })
        .await
    }

    /// "Chặn khỏi nhóm" list of the group; `None` when it could not be read.
    pub async fn fetch_group_blocked(
        &self,
        group_id: String,
    ) -> Result<Option<Vec<GroupPendingMemberRecord>>, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            community::blocked_members(&api, &group_id)
                .await
                .map(|list| list.into_iter().map(Into::into).collect())
        })
        .await
    }
}
