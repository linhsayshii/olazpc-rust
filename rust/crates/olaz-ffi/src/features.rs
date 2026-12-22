//! `CoreEngine` commands for the small stateless features of ADR-033 (`olaz_core::features`): "Báo xấu",
//! group notes, GIF, account privacy and quick messages. They run off the actor; Swift shows the returned card
//! text, writes the returned log line, and assigns the returned list / map to its view cache.

use std::collections::BTreeMap;

use olaz_api::{GifRow, GroupInvitation, QuickMessageRow};
use olaz_core::CoreHandle;
use olaz_core::features;

use crate::core::CoreEngine;
use crate::error::CoreError;
use crate::runtime::run;

/// Outcome of a one-shot feature action.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FeatureActionRecord {
    pub ok: bool,
    /// Card text to show, if any.
    pub text: Option<String>,
    /// Shape-only engine.log line, if any.
    pub log: Option<String>,
}

impl From<features::ActionOutcome> for FeatureActionRecord {
    fn from(o: features::ActionOutcome) -> Self {
        Self {
            ok: o.ok,
            text: o.text,
            log: o.log,
        }
    }
}

/// Outcome of "Tạo ghi chú".
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GroupNoteOutcomeRecord {
    pub ok: bool,
    pub text: String,
    /// Reload the group's board (the note was pinned).
    pub refresh_pins: bool,
}

/// One GIF result.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GifRecord {
    pub id: String,
    pub url: String,
    pub thumb: String,
    pub width: i64,
    pub height: i64,
}

impl From<GifRow> for GifRecord {
    fn from(g: GifRow) -> Self {
        Self {
            id: g.id,
            url: g.url,
            thumb: g.thumb,
            width: g.width,
            height: g.height,
        }
    }
}

impl From<GifRecord> for GifRow {
    fn from(g: GifRecord) -> Self {
        Self {
            id: g.id,
            url: g.url,
            thumb: g.thumb,
            width: g.width,
            height: g.height,
        }
    }
}

/// GIF search result.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GifSearchRecord {
    pub rows: Vec<GifRecord>,
    pub log: Option<String>,
}

/// One privacy setting (`olaz_api::PRIVACY_KEYS`): a toggle is 0/1, a picker its official option value.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PrivacyEntryRecord {
    pub key: String,
    pub value: i64,
}

/// My name / gender (0 Nam, 1 Nữ) / birthday (`YYYY-MM-DD`, empty = none) for "Cập nhật thông tin".
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MyProfileDetailRecord {
    pub name: String,
    pub gender: i64,
    pub dob: String,
}

/// Outcome of a profile change: the card text; after a success `mirror_version` is the session-mirror revision
/// that carries my refreshed name / avatar (0 = nothing to wait for).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ProfileChangeRecord {
    pub ok: bool,
    pub text: String,
    pub mirror_version: u64,
    pub log: Option<String>,
}

/// "Mã QR của tôi": the QR image URL, or the text to show.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct QrCodeRecord {
    pub url: Option<String>,
    pub error: Option<String>,
}

/// Privacy after a change: `settings` is what to show (`None` = nothing loaded yet).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PrivacyUpdateRecord {
    pub settings: Option<Vec<PrivacyEntryRecord>>,
    pub log: Option<String>,
}

/// One quick message.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct QuickMessageRecord {
    pub id: String,
    pub keyword: String,
    pub text: String,
}

/// Quick messages after a load.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct QuickMessagesRecord {
    pub items: Vec<QuickMessageRecord>,
    pub log: Option<String>,
}

/// Quick messages after a save: `items` is what to show (`None` = nothing loaded yet).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct QuickMessageSaveRecord {
    pub ok: bool,
    pub items: Option<Vec<QuickMessageRecord>>,
    pub log: Option<String>,
}

/// One "Lời mời vào nhóm".
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GroupInvitationRecord {
    /// Raw group id (no `g` prefix).
    pub group_id: String,
    pub name: String,
    pub avatar: String,
    pub total_member: i64,
    pub inviter_id: String,
    pub inviter_name: String,
    pub inviter_avatar: String,
    /// Expiry in ms.
    pub expired_ts: i64,
    /// Already asked to join; waits for the owner / deputies.
    pub pending_review: bool,
}

impl From<GroupInvitation> for GroupInvitationRecord {
    fn from(g: GroupInvitation) -> Self {
        Self {
            group_id: g.group_id,
            name: g.name,
            avatar: g.avatar,
            total_member: g.total_member,
            inviter_id: g.inviter_id,
            inviter_name: g.inviter_name,
            inviter_avatar: g.inviter_avatar,
            expired_ts: g.expired_ts,
            pending_review: g.pending_review,
        }
    }
}

/// Outcome of "Tham gia" on a group invitation.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GroupInvitationJoinRecord {
    /// Joined: open the group chat.
    pub ok: bool,
    pub text: Option<String>,
    /// Drop the invitation from the list.
    pub remove: bool,
    /// Now waits for approval.
    pub pending_review: bool,
}

/// "Hết hạn sau N ngày / giờ / phút" for an invitation.
#[uniffi::export]
pub fn group_invitation_expiry_text(expired_ts: i64, now_ms: i64) -> String {
    features::group_invitation_expiry_text(expired_ts, now_ms)
}

fn privacy_map(entries: Option<Vec<PrivacyEntryRecord>>) -> Option<BTreeMap<String, i64>> {
    entries.map(|e| e.into_iter().map(|p| (p.key, p.value)).collect())
}

fn privacy_entries(map: BTreeMap<String, i64>) -> Vec<PrivacyEntryRecord> {
    map.into_iter()
        .map(|(key, value)| PrivacyEntryRecord { key, value })
        .collect()
}

/// Hands my refreshed account to the session mirror and reports which revision carries it.
async fn profile_change(handle: &CoreHandle, o: features::ProfileOutcome) -> ProfileChangeRecord {
    let mirror_version = match o.account {
        Some(acc) => handle
            .send_and_ack(olaz_core::Command::ApplyAccountProfile(acc))
            .await
            .unwrap_or(0),
        None => 0,
    };
    ProfileChangeRecord {
        ok: o.ok,
        text: o.text,
        mirror_version,
        log: o.log,
    }
}

fn quick_rows(items: Option<Vec<QuickMessageRecord>>) -> Option<Vec<QuickMessageRow>> {
    items.map(|v| {
        v.into_iter()
            .map(|q| QuickMessageRow {
                id: q.id,
                keyword: q.keyword,
                text: q.text,
            })
            .collect()
    })
}

fn quick_records(rows: Vec<QuickMessageRow>) -> Vec<QuickMessageRecord> {
    rows.into_iter()
        .map(|q| QuickMessageRecord {
            id: q.id,
            keyword: q.keyword,
            text: q.text,
        })
        .collect()
}

#[uniffi::export]
impl CoreEngine {
    /// "Báo xấu" a person (`convId` a uid) or a group; `reason` is the official reason code.
    pub async fn report_abuse(
        &self,
        conv_id: String,
        reason: i64,
        content: String,
    ) -> Result<FeatureActionRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            features::report(&api, &conv_id, reason, &content)
                .await
                .into()
        })
        .await
    }

    /// "Tạo ghi chú" on a group board.
    pub async fn create_group_note(
        &self,
        group_id: String,
        text: String,
        pin: bool,
    ) -> Result<GroupNoteOutcomeRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let o = features::create_group_note(&api, &group_id, &text, pin).await;
            GroupNoteOutcomeRecord {
                ok: o.ok,
                text: o.text,
                refresh_pins: o.refresh_pins,
            }
        })
        .await
    }

    /// Received group invitations; `None` when the call failed (keep what is shown).
    pub async fn load_group_invitations(
        &self,
        now_ms: i64,
    ) -> Result<Option<Vec<GroupInvitationRecord>>, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            features::load_group_invitations(&api, now_ms)
                .await
                .map(|rows| rows.into_iter().map(Into::into).collect())
        })
        .await
    }

    /// "Tham gia" on a group invitation (`groupId` raw or `g`-prefixed).
    pub async fn join_group_invitation(
        &self,
        group_id: String,
        pending_review: bool,
    ) -> Result<GroupInvitationJoinRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let o = features::join_group_invitation(&api, &group_id, pending_review).await;
            GroupInvitationJoinRecord {
                ok: o.ok,
                text: o.text,
                remove: o.remove,
                pending_review: o.pending_review,
            }
        })
        .await
    }

    /// "Từ chối" a group invitation; `blockGroup` also blocks further invitations to it.
    pub async fn decline_group_invitation(
        &self,
        group_id: String,
        block_group: bool,
    ) -> Result<FeatureActionRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            features::decline_group_invitation(&api, &group_id, block_group)
                .await
                .into()
        })
        .await
    }

    /// GIF search (trending for an empty query).
    pub async fn search_gifs(&self, keyword: String) -> Result<GifSearchRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let s = features::search_gifs(&api, &keyword).await;
            GifSearchRecord {
                rows: s.rows.into_iter().map(Into::into).collect(),
                log: s.log,
            }
        })
        .await
    }

    /// Sends a GIF with the conversation's auto-delete lifetime (0 = off); the message itself comes back over the
    /// socket.
    pub async fn send_gif(
        &self,
        conv_id: String,
        gif: GifRecord,
        ttl_ms: i64,
    ) -> Result<FeatureActionRecord, CoreError> {
        let api = self.shared_api_client();
        let gif: GifRow = gif.into();
        run(async move {
            features::send_gif(&api, &conv_id, &gif, ttl_ms)
                .await
                .into()
        })
        .await
    }

    /// Loads the account privacy settings; `current` is what Swift shows (kept on failure).
    pub async fn load_privacy(
        &self,
        current: Option<Vec<PrivacyEntryRecord>>,
    ) -> Result<Vec<PrivacyEntryRecord>, CoreError> {
        let api = self.shared_api_client();
        let current = privacy_map(current);
        run(async move { privacy_entries(features::load_privacy(&api, current).await) }).await
    }

    /// Changes one privacy setting; the returned settings change only when the server accepted.
    pub async fn set_privacy(
        &self,
        current: Option<Vec<PrivacyEntryRecord>>,
        key: String,
        value: i64,
    ) -> Result<PrivacyUpdateRecord, CoreError> {
        let api = self.shared_api_client();
        let current = privacy_map(current);
        run(async move {
            let (settings, log) = features::set_privacy(&api, current, &key, value).await;
            PrivacyUpdateRecord {
                settings: settings.map(privacy_entries),
                log,
            }
        })
        .await
    }

    /// Loads my name / gender / birthday for "Cập nhật thông tin" (`None` when `me-v2` failed).
    pub async fn load_my_profile(&self) -> Result<Option<MyProfileDetailRecord>, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            features::load_my_profile(&api)
                .await
                .map(|d| MyProfileDetailRecord {
                    name: d.name,
                    gender: d.gender,
                    dob: d.dob,
                })
        })
        .await
    }

    /// "Cập nhật thông tin": name, gender (0 Nam, 1 Nữ), birthday `YYYY-MM-DD`.
    pub async fn update_my_profile(
        &self,
        name: String,
        gender: i64,
        dob: String,
    ) -> Result<ProfileChangeRecord, CoreError> {
        let api = self.shared_api_client();
        let handle = self.shared_handle();
        run(async move {
            profile_change(
                &handle,
                features::update_my_profile(&api, &name, gender, &dob).await,
            )
            .await
        })
        .await
    }

    /// "Cập nhật ảnh đại diện": a square JPEG of `side` pixels.
    pub async fn upload_my_avatar(
        &self,
        jpeg: Vec<u8>,
        side: u32,
    ) -> Result<ProfileChangeRecord, CoreError> {
        let api = self.shared_api_client();
        let handle = self.shared_handle();
        run(async move {
            profile_change(
                &handle,
                features::upload_my_avatar(&api, &jpeg, i64::from(side)).await,
            )
            .await
        })
        .await
    }

    /// "Mã QR của tôi" of `uid`.
    pub async fn my_qr_code(&self, uid: String) -> Result<QrCodeRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            match features::my_qr_code(&api, &uid).await {
                Ok(url) => QrCodeRecord {
                    url: Some(url),
                    error: None,
                },
                Err(text) => QrCodeRecord {
                    url: None,
                    error: Some(text),
                },
            }
        })
        .await
    }

    /// Loads the quick messages; `current` is what Swift shows (kept on failure).
    pub async fn load_quick_messages(
        &self,
        current: Option<Vec<QuickMessageRecord>>,
    ) -> Result<QuickMessagesRecord, CoreError> {
        let api = self.shared_api_client();
        let current = quick_rows(current);
        run(async move {
            let (rows, log) = features::load_quick_messages(&api, current).await;
            QuickMessagesRecord {
                items: quick_records(rows),
                log,
            }
        })
        .await
    }

    /// Creates (`id` nil) or edits a quick message, then reloads the list.
    pub async fn save_quick_message(
        &self,
        current: Option<Vec<QuickMessageRecord>>,
        id: Option<String>,
        keyword: String,
        text: String,
    ) -> Result<QuickMessageSaveRecord, CoreError> {
        let api = self.shared_api_client();
        let current = quick_rows(current);
        run(async move {
            let s =
                features::save_quick_message(&api, current, id.as_deref(), &keyword, &text).await;
            QuickMessageSaveRecord {
                ok: s.ok,
                items: s.rows.map(quick_records),
                log: s.log,
            }
        })
        .await
    }

    /// Deletes a quick message; the item drops out of the returned list only when the server accepted.
    pub async fn delete_quick_message(
        &self,
        current: Option<Vec<QuickMessageRecord>>,
        id: String,
    ) -> Result<Option<Vec<QuickMessageRecord>>, CoreError> {
        let api = self.shared_api_client();
        let current = quick_rows(current);
        run(async move {
            features::delete_quick_message(&api, current, &id)
                .await
                .map(quick_records)
        })
        .await
    }
}
