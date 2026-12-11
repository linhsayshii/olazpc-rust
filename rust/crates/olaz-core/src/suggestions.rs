//! "Nhóm chung" on a profile and "Gợi ý kết bạn" in Danh bạ (official Zalo PC 26.11). Like `features.rs`
//! (ADR-033) they hold no core state: nothing in `CoreState` reads them, so they run off the actor and Swift keeps
//! the result in a view cache. A request sent from a suggestion refreshes contacts through the host afterwards.
//!
//! Log lines are returned, never written here, and are shape-only (ADR-008).

use olaz_api::{ApiError, FriendSuggestionRow, ZaloApi};
use olaz_net::Transport;

use crate::features::ActionOutcome;
use crate::messages::fold_contact_str;

/// Official `MAX_CHAR_SAY_HI`.
pub const MAX_SAY_HI: usize = 150;
/// Official `STR_WAIT_AGREE_FRIEND_REQUEST`, shown after a request went out.
pub const REQUEST_SENT_TEXT: &str = "Bạn đã gửi yêu cầu kết bạn, và đang chờ người này đồng ý";
/// Official `STR_REQ_FR_FAIL`.
pub const REQUEST_FAILED_TEXT: &str = "Yêu cầu kết bạn không thành công";
/// "Bỏ qua" failed.
pub const REMOVE_FAILED_TEXT: &str = "Không thể bỏ qua gợi ý này, vui lòng thử lại";

/// One "Gợi ý kết bạn" card: the person, how the server found them and the groups you share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendSuggestion {
    pub row: FriendSuggestionRow,
    /// Raw ids of the groups both accounts are in (`groupRelateds`), in server order.
    pub group_ids: Vec<String>,
    /// Official `getFriendSuggestSourceKey` text, empty when the source has none.
    pub source_text: String,
    /// Official `getSayHiV2` greeting for a request from this card.
    pub default_message: String,
}

/// Official `getFriendSuggestSourceKey` (the card's second line when no group is shared).
#[must_use]
pub fn suggestion_source_text(source: i64) -> &'static str {
    match source {
        21 | 31 => "Từ nhóm trò chuyện",
        40 | 85 | 91 | 93 | 94 => "Từ số điện thoại",
        41 => "Bạn đã lưu số điện thoại",
        86 | 92 => "Từ username",
        32 => "Từ danh thiếp",
        80 => "Từ tìm quanh đây",
        83 => "Từ quét bạn ở gần",
        84 => "Từ phòng cùng Wi-Fi",
        90 | 96 => "Có thể bạn quen",
        42 => "Từ Zing Me",
        43 => "Từ Facebook",
        44 => "Từ Google",
        95 => "Bạn đồng nghiệp",
        342 => "Từ Kết Đôi",
        30 => "Từ cửa sổ trò chuyện",
        _ => "",
    }
}

/// Official `getSayHiV2(myName, MAX_CHAR_SAY_HI, src)`: the greeting template of the source, with the name cut so
/// the whole fits in [`MAX_SAY_HI`] UTF-16 units (JS `slice` counts UTF-16).
#[must_use]
pub fn say_hi(my_name: &str, source: i64) -> String {
    let template = match source {
        21 => "Xin chào, mình là $0$. Mình biết bạn qua nhóm chung. Kết bạn với mình nhé!",
        30 | 32 => "Xin chào, mình là $0$. Kết bạn với mình nhé!",
        31 => "Xin chào, mình là $0$. Mình biết bạn qua nhóm chung. Kết bạn với mình nhé!",
        40 | 85 => {
            "Xin chào, mình là $0$. Mình tìm thấy bạn bằng số điện thoại. Kết bạn với mình nhé!"
        }
        41 => "Xin chào, mình là $0$. Mình biết bạn qua số điện thoại. Kết bạn với mình nhé!",
        90 => "Xin chào mình là $0$, mình biết bạn qua Gợi ý kết bạn. Làm bạn với mình nhé!",
        _ => "Xin chào, tôi là $0$",
    };
    let room = MAX_SAY_HI.saturating_sub(template.encode_utf16().count());
    let mut used = 0;
    let name: String = my_name
        .chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= room
        })
        .collect();
    template.replace("$0$", &name)
}

/// Official `_handleSortFriendSuggestList`: more shared groups first, then by name.
fn sort_suggestions(items: &mut [FriendSuggestion]) {
    items.sort_by(|a, b| match (a.group_ids.len(), b.group_ids.len()) {
        (x, y) if x != y => y.cmp(&x),
        _ => fold_contact_str(&a.row.name).cmp(&fold_contact_str(&b.row.name)),
    });
}

/// Builds the cards from the list and the shared groups (missing groups read as none).
#[must_use]
pub fn build_suggestions(
    rows: Vec<FriendSuggestionRow>,
    related: &std::collections::BTreeMap<String, Vec<String>>,
    my_name: &str,
) -> Vec<FriendSuggestion> {
    let mut items: Vec<FriendSuggestion> = rows
        .into_iter()
        .map(|row| FriendSuggestion {
            group_ids: related.get(&row.uid).cloned().unwrap_or_default(),
            source_text: suggestion_source_text(row.source).to_owned(),
            default_message: say_hi(my_name, row.source),
            row,
        })
        .collect();
    sort_suggestions(&mut items);
    items
}

/// Official `onLoadRecommendFriendList` + `onLoadRelatedGroupList`. `None` when the list could not be read (Swift
/// keeps what it shows); a failed related-groups call only loses the shared groups.
pub async fn load_friend_suggestions<T: Transport>(
    api: &ZaloApi<T>,
    my_name: &str,
) -> (Option<Vec<FriendSuggestion>>, Option<String>) {
    let rows = match api.fetch_friend_suggestions().await {
        Ok(rows) => rows,
        Err(_) => return (None, Some("suggest: list failed".to_owned())),
    };
    let uids: Vec<String> = rows.iter().map(|r| r.uid.clone()).collect();
    let (related, log) = if uids.is_empty() {
        (Default::default(), None)
    } else {
        match api.fetch_related_groups(&uids).await {
            Ok(m) => (m, None),
            Err(_) => (
                Default::default(),
                Some("suggest: related groups failed".to_owned()),
            ),
        }
    };
    (Some(build_suggestions(rows, &related, my_name)), log)
}

/// Official `getProfileExtra(...).groupIds`; `None` when it could not be read.
pub async fn mutual_group_ids<T: Transport>(api: &ZaloApi<T>, uid: &str) -> Option<Vec<String>> {
    api.fetch_mutual_group_ids(uid).await.ok()
}

/// "Bỏ qua" (official `onRemoveFriendSuggest`).
pub async fn remove_friend_suggestion<T: Transport>(
    api: &ZaloApi<T>,
    uid: &str,
    src: i64,
    kind: i64,
) -> ActionOutcome {
    outcome(
        api.remove_friend_suggestion(uid, src, kind).await,
        None,
        REMOVE_FAILED_TEXT,
    )
}

/// "Kết bạn" on a suggestion: the request goes out with the suggestion's source as `reqsrc`.
pub async fn send_suggested_friend_request<T: Transport>(
    api: &ZaloApi<T>,
    uid: &str,
    message: &str,
    source: i64,
) -> ActionOutcome {
    let result = api
        .send_friend_request_from(uid, message, source)
        .await
        .map(|_| ());
    outcome(result, Some(REQUEST_SENT_TEXT), REQUEST_FAILED_TEXT)
}

fn outcome(result: Result<(), ApiError>, ok_text: Option<&str>, failed: &str) -> ActionOutcome {
    match result {
        Ok(()) => ActionOutcome {
            ok: true,
            text: ok_text.map(str::to_owned),
            log: None,
        },
        Err(e) => ActionOutcome {
            ok: false,
            text: Some(match e.session_error().map(|s| s.code) {
                Some(code) => format!("{failed} ({code})"),
                None => failed.to_owned(),
            }),
            log: Some("suggest: action failed".to_owned()),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn row(uid: &str, name: &str, source: i64) -> FriendSuggestionRow {
        FriendSuggestionRow {
            uid: uid.to_owned(),
            name: name.to_owned(),
            zalo_name: String::new(),
            avatar: String::new(),
            source,
            recomm_src: source,
            recomm_type: 1,
        }
    }

    #[test]
    fn cards_sort_by_shared_groups_then_name() {
        let related = BTreeMap::from([
            ("2".to_owned(), vec!["g1".to_owned()]),
            ("3".to_owned(), vec!["g1".to_owned(), "g2".to_owned()]),
        ]);
        let items = build_suggestions(
            vec![
                row("1", "Bình", 90),
                row("4", "An", 41),
                row("2", "Chi", 90),
                row("3", "Dũng", 90),
            ],
            &related,
            "Linh",
        );
        let order: Vec<&str> = items.iter().map(|i| i.row.uid.as_str()).collect();
        assert_eq!(order, ["3", "2", "4", "1"]);
        assert_eq!(items[2].source_text, "Bạn đã lưu số điện thoại");
        assert_eq!(items[3].source_text, "Có thể bạn quen");
        assert_eq!(
            items[3].default_message,
            "Xin chào mình là Linh, mình biết bạn qua Gợi ý kết bạn. Làm bạn với mình nhé!"
        );
    }

    #[test]
    fn say_hi_cuts_the_name_to_fit() {
        let long = "x".repeat(300);
        let msg = say_hi(&long, 90);
        assert_eq!(msg.encode_utf16().count(), MAX_SAY_HI - "$0$".len());
        assert_eq!(say_hi("An", 7), "Xin chào, tôi là An");
    }
}
