//! Small account and chat features ported in beta.9 (ADR-033): "Báo xấu", group notes, GIF, account privacy
//! quick messages and "Lời mời vào nhóm" (group invitations, contacts tab).
//!
//! They hold no core state. Report, group note and GIF are one request plus an outcome. Privacy and quick
//! messages keep their list in the Swift view cache, but every new value comes from here: Swift passes the
//! value it shows and assigns what these functions return (no Swift defaults, merging or validation). They run
//! off the actor (no `reduce`): nothing in `CoreState` reads them, so there is nothing for the reducer to order.
//! If core logic ever needs privacy or the quick-message list, they move into `CoreState` (ADR-033).
//!
//! Log lines are returned, never written here, and are shape-only (ADR-008).

use std::collections::BTreeMap;

use olaz_api::{
    ApiError, GifRow, GroupInvitation, QuickMessageRow, ZaloApi, gif_data_shape, parse_gif_rows,
};
use olaz_net::Transport;

/// "Báo xấu" succeeded.
pub const REPORT_OK_TEXT: &str = "Báo xấu thành công";
/// "Báo xấu" failed.
pub const REPORT_FAILED_TEXT: &str = "Không thể báo xấu, vui lòng thử lại";
/// A group note was created.
pub const NOTE_OK_TEXT: &str = "Đã tạo ghi chú";
/// Server error 166: only the owner and deputies may create notes and reminders.
pub const NOTE_NOT_ALLOWED_TEXT: &str = "Chỉ trưởng/phó nhóm được phép tạo ghi chú, nhắc hẹn";
/// Any other group-note failure.
pub const NOTE_FAILED_TEXT: &str = "Không thể tạo ghi chú";
/// A GIF could not be sent.
pub const GIF_SEND_FAILED_TEXT: &str = "Không gửi được GIF";

/// The server error code of a failed call, when it is a Zalo error (not transport).
fn error_code(e: &ApiError) -> Option<i64> {
    e.session_error().map(|s| s.code)
}

/// The outcome of a one-shot action: whether it worked, the card text to show (if any) and a log line (if any).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActionOutcome {
    pub ok: bool,
    pub text: Option<String>,
    pub log: Option<String>,
}

/// Group note outcome; `refresh_pins` asks the host to reload the board (a pinned note).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoteOutcome {
    pub ok: bool,
    pub text: String,
    pub refresh_pins: bool,
}

/// Swift `ZaloEngine.report`.
#[must_use]
pub fn report_outcome(result: &Result<(), ApiError>) -> ActionOutcome {
    let ok = result.is_ok();
    ActionOutcome {
        ok,
        text: Some(
            if ok {
                REPORT_OK_TEXT
            } else {
                REPORT_FAILED_TEXT
            }
            .to_owned(),
        ),
        log: None,
    }
}

/// Swift `ZaloEngine.createGroupNote`: 166 is the official "only owner / deputies" refusal.
#[must_use]
pub fn note_outcome(result: &Result<(), ApiError>, pin: bool) -> NoteOutcome {
    match result {
        Ok(()) => NoteOutcome {
            ok: true,
            text: NOTE_OK_TEXT.to_owned(),
            refresh_pins: pin,
        },
        Err(e) => NoteOutcome {
            ok: false,
            text: if error_code(e) == Some(166) {
                NOTE_NOT_ALLOWED_TEXT
            } else {
                NOTE_FAILED_TEXT
            }
            .to_owned(),
            refresh_pins: false,
        },
    }
}

/// Swift `ZaloEngine.sendGif`: the message itself comes back over the socket, so only a failure shows a card.
#[must_use]
pub fn gif_send_outcome(result: &Result<(), ApiError>) -> ActionOutcome {
    match result {
        Ok(()) => ActionOutcome {
            ok: true,
            text: None,
            log: None,
        },
        Err(_) => ActionOutcome {
            ok: false,
            text: Some(GIF_SEND_FAILED_TEXT.to_owned()),
            log: Some("gif: send failed".to_owned()),
        },
    }
}

/// Privacy map after a load: the server's (missing keys already read as on), or on failure what was shown,
/// or empty (Swift `(try? fetch) ?? privacy ?? [:]`).
#[must_use]
pub fn privacy_after_load(
    result: Result<BTreeMap<String, i64>, ApiError>,
    current: Option<BTreeMap<String, i64>>,
) -> BTreeMap<String, i64> {
    result.unwrap_or_else(|_| current.unwrap_or_default())
}

/// Privacy map after a set: changed only when the server accepted (Swift `setPrivacy`). `None` = keep showing
/// nothing loaded yet.
#[must_use]
pub fn privacy_after_set(
    ok: bool,
    current: Option<BTreeMap<String, i64>>,
    key: &str,
    value: i64,
) -> (Option<BTreeMap<String, i64>>, Option<String>) {
    if !ok {
        return (current, Some(format!("privacy: update failed {key}")));
    }
    let mut map = current.unwrap_or_default();
    map.insert(key.to_owned(), value);
    (Some(map), None)
}

/// Quick messages after a list load: the server's, or on failure what was shown, or empty
/// (Swift `loadQuickMessages`).
#[must_use]
pub fn quick_messages_after_load(
    result: Result<Vec<QuickMessageRow>, ApiError>,
    current: Option<Vec<QuickMessageRow>>,
) -> (Vec<QuickMessageRow>, Option<String>) {
    match result {
        Ok(rows) => (rows, None),
        Err(_) => (
            current.unwrap_or_default(),
            Some("quickmessage: list failed".to_owned()),
        ),
    }
}

/// Quick messages after a delete: the item drops out only when the server accepted (Swift
/// `deleteQuickMessage`).
#[must_use]
pub fn quick_messages_after_delete(
    ok: bool,
    current: Option<Vec<QuickMessageRow>>,
    id: &str,
) -> Option<Vec<QuickMessageRow>> {
    if !ok {
        return current;
    }
    current.map(|mut rows| {
        rows.retain(|r| r.id != id);
        rows
    })
}

/// GIF search result plus the empty-parse log line (shape only).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GifSearch {
    pub rows: Vec<GifRow>,
    pub log: Option<String>,
}

/// Result of a quick-message save: `rows` is the list to show (`None` = keep showing nothing loaded yet).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuickMessageSave {
    pub ok: bool,
    pub rows: Option<Vec<QuickMessageRow>>,
    pub log: Option<String>,
}

/// "Báo xấu" a person or a group.
pub async fn report<T: Transport>(
    api: &ZaloApi<T>,
    conv_id: &str,
    reason: i64,
    content: &str,
) -> ActionOutcome {
    report_outcome(&api.report_abuse(conv_id, reason, content).await)
}

/// "Tạo ghi chú" on a group board.
pub async fn create_group_note<T: Transport>(
    api: &ZaloApi<T>,
    group_id: &str,
    text: &str,
    pin: bool,
) -> NoteOutcome {
    note_outcome(&api.create_group_note(group_id, text, pin).await, pin)
}

/// GIF search (trending for an empty query). A failed call shows no results (Swift `(try? …) ?? []`).
pub async fn search_gifs<T: Transport>(api: &ZaloApi<T>, keyword: &str) -> GifSearch {
    match api.search_gifs(keyword, 0, 24).await {
        Ok(resp) => {
            let rows = parse_gif_rows(&resp);
            let log = rows
                .is_empty()
                .then(|| format!("gif: empty parse data={}", gif_data_shape(&resp)));
            GifSearch { rows, log }
        }
        Err(_) => GifSearch::default(),
    }
}

/// Sends a GIF with the next client id of the shared session.
pub async fn send_gif<T: Transport>(
    api: &ZaloApi<T>,
    conv_id: &str,
    gif: &GifRow,
    ttl_ms: i64,
) -> ActionOutcome {
    let client_id = api.client().next_client_id();
    gif_send_outcome(&api.send_gif(conv_id, gif, client_id, ttl_ms).await)
}

/// Loads the account privacy settings.
pub async fn load_privacy<T: Transport>(
    api: &ZaloApi<T>,
    current: Option<BTreeMap<String, i64>>,
) -> BTreeMap<String, i64> {
    privacy_after_load(api.fetch_privacy_settings().await, current)
}

/// Changes one privacy setting.
pub async fn set_privacy<T: Transport>(
    api: &ZaloApi<T>,
    current: Option<BTreeMap<String, i64>>,
    key: &str,
    value: i64,
) -> (Option<BTreeMap<String, i64>>, Option<String>) {
    let ok = api.update_privacy_setting(key, value).await.is_ok();
    privacy_after_set(ok, current, key, value)
}

/// "Cập nhật thông tin" succeeded (official `STR_UPDATE_INFO_SUCCESS`).
pub const PROFILE_OK_TEXT: &str = "Cập nhật thông tin thành công";
/// The name is empty (`STR_IMPORT_NAME`).
pub const PROFILE_NAME_EMPTY_TEXT: &str = "Bạn chưa nhập tên";
/// The birthday is not a date (`STR_INVALID_BIRTHDAY`).
pub const PROFILE_BAD_DOB_TEXT: &str = "Ngày sinh không hợp lệ.";
/// No gender picked (`STR_TOAST_ERROR_INVALID_GENDER_VALUE`).
pub const PROFILE_BAD_GENDER_TEXT: &str = "Vui lòng chọn giới tính";
/// Any other failure without a server text (`STR_ERROR_UNKNOWN`).
pub const PROFILE_FAILED_TEXT: &str = "Có lỗi xảy ra, vui lòng thử lại sau";
/// A new avatar was saved (`STR_CHANGE_AVATAR_SUCCESSFULLY`).
pub const AVATAR_OK_TEXT: &str = "Đổi ảnh đại diện thành công";
/// The avatar upload failed (`STR_TOAST_UPLOAD_FAILED`).
pub const AVATAR_FAILED_TEXT: &str = "Đã có lỗi xảy ra. Vui lòng sử dụng ảnh khác hoặc thử lại sau";
/// "Mã QR của tôi" could not be loaded (`STR_QR_ERROR_UNKNOWN`).
pub const QR_FAILED_TEXT: &str = "Không lấy được mã QR";

/// Outcome of a profile change: the card text and, after a success, my refreshed account for the session
/// mirror (`None` when `me-v2` did not answer; the change still went through).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProfileOutcome {
    pub ok: bool,
    pub text: String,
    pub account: Option<olaz_net::LoginAccount>,
    pub log: Option<String>,
}

/// The official form's checks before `updateProfileMe`: a name, gender 0/1, a `YYYY-MM-DD` birthday from
/// 1900 on. Returns the trimmed name, or the text to show.
pub fn validate_profile(name: &str, gender: i64, dob: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(PROFILE_NAME_EMPTY_TEXT);
    }
    if !(0..=1).contains(&gender) {
        return Err(PROFILE_BAD_GENDER_TEXT);
    }
    let parts: Vec<&str> = dob.split('-').collect();
    let num = |s: &str, len: usize| {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    let valid = match parts.as_slice() {
        [y, m, d] => match (num(y, 4), num(m, 2), num(d, 2)) {
            (Some(y), Some(m), Some(d)) => {
                let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
                let days = [
                    31,
                    if leap { 29 } else { 28 },
                    31,
                    30,
                    31,
                    30,
                    31,
                    31,
                    30,
                    31,
                    30,
                    31,
                ];
                y >= 1900 && (1..=12).contains(&m) && d >= 1 && d <= days[(m - 1) as usize]
            }
            _ => false,
        },
        _ => false,
    };
    if valid {
        Ok(name.to_owned())
    } else {
        Err(PROFILE_BAD_DOB_TEXT)
    }
}

/// The server's own (localized) message when it sent one, as the official modal shows it.
fn server_text(e: &ApiError, fallback: &str) -> String {
    e.session_error()
        .map(|s| s.message.trim().to_owned())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

/// Loads the name / gender / birthday to edit.
pub async fn load_my_profile<T: Transport>(api: &ZaloApi<T>) -> Option<olaz_api::MyProfileDetail> {
    api.fetch_my_profile_detail().await.ok().flatten()
}

/// "Cập nhật thông tin": checks, sends, then refreshes my account from `me-v2`.
pub async fn update_my_profile<T: Transport>(
    api: &ZaloApi<T>,
    name: &str,
    gender: i64,
    dob: &str,
) -> ProfileOutcome {
    let name = match validate_profile(name, gender, dob) {
        Ok(n) => n,
        Err(text) => {
            return ProfileOutcome {
                text: text.to_owned(),
                ..ProfileOutcome::default()
            };
        }
    };
    match api.update_my_profile(&name, gender, dob).await {
        Ok(()) => ProfileOutcome {
            ok: true,
            text: PROFILE_OK_TEXT.to_owned(),
            account: api.client().sync_profile_me().await,
            log: None,
        },
        Err(e) => ProfileOutcome {
            text: server_text(&e, PROFILE_FAILED_TEXT),
            log: Some(format!("profile: update failed code={:?}", error_code(&e))),
            ..ProfileOutcome::default()
        },
    }
}

/// "Cập nhật ảnh đại diện": uploads the JPEG square, then refreshes my account.
pub async fn upload_my_avatar<T: Transport>(
    api: &ZaloApi<T>,
    jpeg: &[u8],
    side: i64,
) -> ProfileOutcome {
    match api.upload_my_avatar(jpeg, side).await {
        Ok(()) => ProfileOutcome {
            ok: true,
            text: AVATAR_OK_TEXT.to_owned(),
            account: api.client().sync_profile_me().await,
            log: None,
        },
        Err(e) => ProfileOutcome {
            text: AVATAR_FAILED_TEXT.to_owned(),
            log: Some(format!(
                "profile: avatar upload failed code={:?}",
                error_code(&e)
            )),
            ..ProfileOutcome::default()
        },
    }
}

/// "Mã QR của tôi": the QR image URL of `uid`, or the text to show.
pub async fn my_qr_code<T: Transport>(api: &ZaloApi<T>, uid: &str) -> Result<String, String> {
    match api.fetch_qr_code(uid).await {
        Ok(Some(url)) => Ok(url),
        _ => Err(QR_FAILED_TEXT.to_owned()),
    }
}

/// Loads the quick messages.
pub async fn load_quick_messages<T: Transport>(
    api: &ZaloApi<T>,
    current: Option<Vec<QuickMessageRow>>,
) -> (Vec<QuickMessageRow>, Option<String>) {
    quick_messages_after_load(api.fetch_quick_messages().await, current)
}

/// Creates (no `id`) or edits a quick message, then reads the list again (Swift `saveQuickMessage`).
pub async fn save_quick_message<T: Transport>(
    api: &ZaloApi<T>,
    current: Option<Vec<QuickMessageRow>>,
    id: Option<&str>,
    keyword: &str,
    text: &str,
) -> QuickMessageSave {
    let result = match id {
        Some(id) => api.update_quick_message(id, keyword, text).await,
        None => api.create_quick_message(keyword, text).await,
    };
    if result.is_err() {
        return QuickMessageSave {
            ok: false,
            rows: current,
            log: Some("quickmessage: save failed".to_owned()),
        };
    }
    let (rows, log) = load_quick_messages(api, current).await;
    QuickMessageSave {
        ok: true,
        rows: Some(rows),
        log,
    }
}

/// Deletes a quick message.
pub async fn delete_quick_message<T: Transport>(
    api: &ZaloApi<T>,
    current: Option<Vec<QuickMessageRow>>,
    id: &str,
) -> Option<Vec<QuickMessageRow>> {
    let ok = api.delete_quick_message(id).await.is_ok();
    quick_messages_after_delete(ok, current, id)
}

/// Official `STR_ERROR_OCCUR`.
pub const ERROR_OCCUR_TEXT: &str = "Đã có lỗi xảy ra. Vui lòng thử lại";
/// An invitation was declined (`STR_GROUP_INVITATION_DELETED`).
pub const GROUP_INVITATION_DELETED_TEXT: &str = "Đã xoá lời mời vào nhóm";
/// Invitations per page (official `invitation_box.paging_limit`).
pub const GROUP_INVITATION_PAGE_SIZE: i64 = 12;

/// "Tham gia" outcome (official `acceptInvitation` / `handleJoinInvitationError`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InvitationJoinOutcome {
    /// Joined: open the group chat.
    pub ok: bool,
    /// Card text to show.
    pub text: Option<String>,
    /// Drop the invitation from the list.
    pub remove: bool,
    /// The request now waits for approval (show "Đã yêu cầu tham gia").
    pub pending_review: bool,
}

/// Official `STR_GROUP_INVITATION_JOIN_ERR_<code>`.
fn join_error_text(code: i64) -> Option<&'static str> {
    Some(match code {
        166 => "Bạn đã bị trưởng nhóm chặn tham gia nhóm này",
        177 => "Bạn đã vượt quá số nhóm cho phép",
        178 => "Đã là thành viên của nhóm",
        212 => "Lời mời tham gia nhóm không tồn tại",
        228 => "Lời mời tham gia nhóm đã hết hạn",
        240 => "Yêu cầu của bạn đã được gửi đến trưởng/phó nhóm chờ phê duyệt",
        257 => "Bạn không có quyền tham gia nhóm vào lúc này",
        259 => "Bạn không có quyền thực hiện thay đổi trong nhóm vào lúc này",
        _ => return None,
    })
}

/// Official `handleJoinInvitationError`: 240 marks the invitation pending, 212 / 178 / 228 drop it, other
/// known codes only show their text, the rest "Đã có lỗi xảy ra".
#[must_use]
pub fn invitation_join_outcome(result: &Result<(), ApiError>) -> InvitationJoinOutcome {
    let code = match result {
        Ok(()) => {
            return InvitationJoinOutcome {
                ok: true,
                remove: true,
                ..Default::default()
            };
        }
        Err(e) => error_code(e),
    };
    let text = code
        .and_then(join_error_text)
        .unwrap_or(ERROR_OCCUR_TEXT)
        .to_owned();
    InvitationJoinOutcome {
        ok: false,
        text: Some(text),
        remove: matches!(code, Some(212 | 178 | 228)),
        pending_review: code == Some(240),
    }
}

/// Official `STR_GROUP_INVITATION_EXPIRED_IN_{D,H,M}`: whole days, else hours, else minutes (at least 1).
#[must_use]
pub fn group_invitation_expiry_text(expired_ts: i64, now_ms: i64) -> String {
    let left = (expired_ts - now_ms).max(0);
    let (day, hour, minute) = (86_400_000, 3_600_000, 60_000);
    if left >= day {
        format!("Hết hạn sau {} ngày", left / day)
    } else if left >= hour {
        format!("Hết hạn sau {} giờ", left / hour)
    } else {
        format!("Hết hạn sau {} phút", (left / minute).max(1))
    }
}

/// Loads the received group invitations; `None` when the call failed (keep what is shown).
// shortcut: reads only the first page (12, the official page size); add "load more" if users hit that.
pub async fn load_group_invitations<T: Transport>(
    api: &ZaloApi<T>,
    now_ms: i64,
) -> Option<Vec<GroupInvitation>> {
    api.fetch_group_invitations(0, GROUP_INVITATION_PAGE_SIZE, now_ms)
        .await
        .ok()
        .map(|(rows, _)| rows)
}

/// "Tham gia". A `pending_review` invitation is refused locally like the official client (code 240).
pub async fn join_group_invitation<T: Transport>(
    api: &ZaloApi<T>,
    group_id: &str,
    pending_review: bool,
) -> InvitationJoinOutcome {
    if pending_review {
        return InvitationJoinOutcome {
            text: join_error_text(240).map(str::to_owned),
            pending_review: true,
            ..Default::default()
        };
    }
    let result = api.join_group_invitation(group_id).await.map(|_| ());
    invitation_join_outcome(&result)
}

/// "Từ chối"; `block_group` also blocks further invitations to the group.
pub async fn decline_group_invitation<T: Transport>(
    api: &ZaloApi<T>,
    group_id: &str,
    block_group: bool,
) -> ActionOutcome {
    let ok = api
        .delete_group_invitations(&[group_id.to_owned()], block_group)
        .await
        .is_ok();
    ActionOutcome {
        ok,
        text: Some(
            if ok {
                GROUP_INVITATION_DELETED_TEXT
            } else {
                ERROR_OCCUR_TEXT
            }
            .to_owned(),
        ),
        log: (!ok).then(|| "group invitation: decline failed".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use olaz_net::http::RawResponse;
    use olaz_net::mock::MockTransport;
    use olaz_net::{LoginAccount, NetError, SessionClient, ZaloDomains, ZaloSessionError};
    use serde_json::{Value, json};

    use super::*;

    fn session_err(code: i64) -> ApiError {
        ApiError::Net(NetError::Session(ZaloSessionError {
            code,
            message: "x".to_owned(),
            url: "/x".to_owned(),
        }))
    }

    #[test]
    fn group_invitation_join_outcomes_match_official() {
        let ok = invitation_join_outcome(&Ok(()));
        assert!(ok.ok && ok.remove && ok.text.is_none());

        let pending = invitation_join_outcome(&Err(session_err(240)));
        assert!(!pending.ok && pending.pending_review && !pending.remove);

        for code in [212, 178, 228] {
            let o = invitation_join_outcome(&Err(session_err(code)));
            assert!(o.remove, "{code}");
            assert_eq!(o.text.as_deref(), join_error_text(code));
        }
        let banned = invitation_join_outcome(&Err(session_err(166)));
        assert!(!banned.remove);
        assert_eq!(
            banned.text.as_deref(),
            Some("Bạn đã bị trưởng nhóm chặn tham gia nhóm này")
        );
        let other = invitation_join_outcome(&Err(session_err(999)));
        assert_eq!(other.text.as_deref(), Some(ERROR_OCCUR_TEXT));
    }

    #[test]
    fn group_invitation_expiry_text_picks_unit() {
        let now = 1_000_000_000;
        assert_eq!(
            group_invitation_expiry_text(now + 3 * 86_400_000 + 5, now),
            "Hết hạn sau 3 ngày"
        );
        assert_eq!(
            group_invitation_expiry_text(now + 5 * 3_600_000, now),
            "Hết hạn sau 5 giờ"
        );
        assert_eq!(
            group_invitation_expiry_text(now + 90_000, now),
            "Hết hạn sau 1 phút"
        );
        assert_eq!(
            group_invitation_expiry_text(now + 10, now),
            "Hết hạn sau 1 phút"
        );
    }

    fn row(id: &str) -> QuickMessageRow {
        QuickMessageRow {
            id: id.to_owned(),
            keyword: format!("k{id}"),
            text: "t".to_owned(),
        }
    }

    fn api_replying(body: Value) -> ZaloApi<MockTransport> {
        let reply = body.to_string();
        let client = SessionClient::new(
            MockTransport::from_fn(move |_| Ok(RawResponse::new(200, reply.clone().into_bytes()))),
            "imei-1".to_owned(),
            "Mac".to_owned(),
        );
        client.update_credentials(
            LoginAccount {
                user_id: "100".to_owned(),
                ..LoginAccount::default()
            },
            b"0123456789abcdef".to_vec(),
            "sek.1.2".to_owned(),
            Some(ZaloDomains::default()),
        );
        ZaloApi::new(client)
    }

    #[test]
    fn report_and_note_texts_match_swift() {
        assert_eq!(
            report_outcome(&Ok(())).text.as_deref(),
            Some(REPORT_OK_TEXT)
        );
        let failed = report_outcome(&Err(session_err(1)));
        assert!(!failed.ok);
        assert_eq!(failed.text.as_deref(), Some(REPORT_FAILED_TEXT));

        assert_eq!(
            note_outcome(&Ok(()), true),
            NoteOutcome {
                ok: true,
                text: NOTE_OK_TEXT.to_owned(),
                refresh_pins: true
            }
        );
        assert!(!note_outcome(&Ok(()), false).refresh_pins);
        assert_eq!(
            note_outcome(&Err(session_err(166)), true).text,
            NOTE_NOT_ALLOWED_TEXT
        );
        let other = note_outcome(&Err(session_err(167)), true);
        assert_eq!(other.text, NOTE_FAILED_TEXT);
        assert!(!other.ok && !other.refresh_pins);
        assert_eq!(
            note_outcome(
                &Err(ApiError::Net(NetError::InvalidUrl("x".to_owned()))),
                false
            )
            .text,
            NOTE_FAILED_TEXT
        );
    }

    #[test]
    fn gif_send_failure_shows_card_and_logs() {
        assert_eq!(
            gif_send_outcome(&Ok(())),
            ActionOutcome {
                ok: true,
                text: None,
                log: None
            }
        );
        let failed = gif_send_outcome(&Err(session_err(1)));
        assert_eq!(failed.text.as_deref(), Some(GIF_SEND_FAILED_TEXT));
        assert_eq!(failed.log.as_deref(), Some("gif: send failed"));
    }

    #[test]
    fn privacy_load_and_set_rules() {
        let shown = BTreeMap::from([("show_online_status".to_owned(), 0)]);
        let fresh = BTreeMap::from([("show_online_status".to_owned(), 1)]);
        assert_eq!(
            privacy_after_load(Ok(fresh.clone()), Some(shown.clone())),
            fresh
        );
        assert_eq!(
            privacy_after_load(Err(session_err(1)), Some(shown.clone())),
            shown
        );
        assert!(privacy_after_load(Err(session_err(1)), None).is_empty());

        let (kept, log) = privacy_after_set(false, Some(shown.clone()), "display_seen_status", 1);
        assert_eq!(kept, Some(shown.clone()));
        assert_eq!(
            log.as_deref(),
            Some("privacy: update failed display_seen_status")
        );
        let (none, _) = privacy_after_set(false, None, "display_seen_status", 1);
        assert_eq!(none, None);
        let (set, log) = privacy_after_set(true, None, "accept_stranger_call", 4);
        assert_eq!(
            set,
            Some(BTreeMap::from([("accept_stranger_call".to_owned(), 4)]))
        );
        assert_eq!(log, None);
    }

    #[test]
    fn profile_validation_matches_form() {
        assert_eq!(
            validate_profile("  Linh ", 0, "1999-09-05"),
            Ok("Linh".to_owned())
        );
        assert_eq!(
            validate_profile("   ", 0, "1999-09-05"),
            Err(PROFILE_NAME_EMPTY_TEXT)
        );
        assert_eq!(
            validate_profile("L", 2, "1999-09-05"),
            Err(PROFILE_BAD_GENDER_TEXT)
        );
        for bad in [
            "",
            "1999-9-5",
            "1899-01-01",
            "2001-02-29",
            "2000-13-01",
            "2000-04-31",
            "abcd-01-01",
        ] {
            assert_eq!(
                validate_profile("L", 1, bad),
                Err(PROFILE_BAD_DOB_TEXT),
                "{bad}"
            );
        }
        assert!(validate_profile("L", 1, "2000-02-29").is_ok());
    }

    #[test]
    fn quick_message_list_rules() {
        let (rows, log) = quick_messages_after_load(Err(session_err(1)), None);
        assert!(rows.is_empty());
        assert_eq!(log.as_deref(), Some("quickmessage: list failed"));
        let (kept, _) = quick_messages_after_load(Err(session_err(1)), Some(vec![row("1")]));
        assert_eq!(kept, vec![row("1")]);
        assert_eq!(
            quick_messages_after_delete(true, Some(vec![row("1"), row("2")]), "1"),
            Some(vec![row("2")])
        );
        assert_eq!(
            quick_messages_after_delete(false, Some(vec![row("1")]), "1"),
            Some(vec![row("1")])
        );
        assert_eq!(quick_messages_after_delete(true, None, "1"), None);
    }

    #[tokio::test]
    async fn save_reloads_and_search_logs_empty_shape() {
        let api = api_replying(json!({"error_code": 0, "data": {"items": [
            {"id": 7, "keyword": "a", "message": {"title": "A"}}
        ]}}));
        let saved = save_quick_message(&api, None, None, "a", "A").await;
        assert!(saved.ok);
        assert_eq!(saved.rows.map(|r| r.len()), Some(1));

        let failing = api_replying(json!({"error_code": 1, "error_message": "x"}));
        let failed = save_quick_message(&failing, Some(vec![row("1")]), Some("1"), "a", "A").await;
        assert!(!failed.ok);
        assert_eq!(failed.rows, Some(vec![row("1")]));
        assert_eq!(failed.log.as_deref(), Some("quickmessage: save failed"));

        let empty = api_replying(json!({"error_code": 0, "data": {"z": 1}}));
        let search = search_gifs(&empty, "x").await;
        assert!(search.rows.is_empty());
        assert_eq!(
            search.log.as_deref(),
            Some(r#"gif: empty parse data=dict keys=["z"]"#)
        );
        assert_eq!(search_gifs(&failing, "x").await, GifSearch::default());
    }
}
