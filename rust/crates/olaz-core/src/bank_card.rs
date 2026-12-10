//! "Gửi nhanh số tài khoản" (official `SendBankCard` module, Zalo PC 26.11): the saved accounts, the add / edit form
//! rules and the texts of the official toasts. Off-actor like `features.rs` (ADR-033): nothing in `CoreState` reads
//! the list, so Swift keeps it as a view cache assigned only from these results. Log lines are shape-only (ADR-008).

use olaz_api::{ApiError, BankCardRow, BankRow, ZaloApi};
use olaz_net::Transport;

/// Official `pagingLimit` of `send_bankcard_config`.
pub const PAGE_LIMIT: i64 = 10;

pub const ADDED_TEXT: &str = "Đã thêm số tài khoản";
pub const SAVED_TEXT: &str = "Đã lưu chỉnh sửa";
pub const DELETED_TEXT: &str = "Đã xoá số tài khoản";
/// `STR_BANK_ACCOUNT_ERR`.
pub const ERROR_TEXT: &str = "Có lỗi xảy ra. Vui lòng thử lại.";
/// `STR_BANK_ACCOUNT_NET_ERR`.
pub const NETWORK_ERROR_TEXT: &str = "Kiểm tra kết nối mạng và thử lại";
/// `STR_MENU_LIST_BANK_CARD_ERROR`: the list could not be loaded.
pub const LIST_ERROR_TEXT: &str = "Đã có lỗi xảy ra. Vui lòng thử lại sau";
pub const NUMBER_INVALID_TEXT: &str =
    "Số tài khoản không được chứa dấu tiếng Việt, ký tự đặc biệt, và khoảng trắng";
pub const HOLDER_MIN_TEXT: &str = "Chủ tài khoản tối thiểu 5 ký tự";
pub const HOLDER_INVALID_TEXT: &str =
    "Chủ tài khoản không được chứa dấu tiếng Việt và ký tự đặc biệt";

/// Official toast of a failed change: no connection, else the server's `error_message`, else the generic text.
#[must_use]
pub fn error_text(e: &ApiError) -> String {
    match e.session_error() {
        None => NETWORK_ERROR_TEXT.to_owned(),
        Some(s) if !s.message.trim().is_empty() => s.message.clone(),
        Some(_) => ERROR_TEXT.to_owned(),
    }
}

/// Form rule of "Số tài khoản" (official `/^[A-Za-z0-9]{1,19}$/`): `None` when valid, or empty input (no text, the
/// button just stays off), else the error text.
#[must_use]
pub fn number_error(number: &str) -> Option<&'static str> {
    if number.is_empty() {
        return None;
    }
    (number.len() > 19 || !number.chars().all(|c| c.is_ascii_alphanumeric()))
        .then_some(NUMBER_INVALID_TEXT)
}

/// Form rule of "Chủ tài khoản": at least 5 characters once trimmed, ASCII letters and digits in words split by one
/// space (official `/^[A-Za-z0-9]+(?: [A-Za-z0-9]+)* ?$/`, 50 at most).
#[must_use]
pub fn holder_error(holder: &str) -> Option<&'static str> {
    if holder.is_empty() {
        return None;
    }
    let words_ok = !holder.starts_with(' ')
        && !holder.contains("  ")
        && holder
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ' ');
    if !words_ok || holder.trim().len() > 50 {
        return Some(HOLDER_INVALID_TEXT);
    }
    (holder.trim().len() < 5).then_some(HOLDER_MIN_TEXT)
}

/// The add / edit button is on: a bank, and both fields filled and valid.
#[must_use]
pub fn form_is_valid(bin: Option<i64>, number: &str, holder: &str) -> bool {
    bin.is_some()
        && !number.is_empty()
        && !holder.trim().is_empty()
        && number_error(number).is_none()
        && holder_error(holder).is_none()
}

/// Official bank search: diacritics folded, each `|` keyword scored 8 (whole), 4 (prefix) or 2 (word prefix); an
/// empty query lists every bank.
#[must_use]
pub fn search_banks(banks: &[BankRow], query: &str) -> Vec<BankRow> {
    let q = fold(query.trim());
    if q.is_empty() {
        return banks.to_vec();
    }
    let mut scored: Vec<(u8, &BankRow)> = banks
        .iter()
        .filter_map(|b| {
            let score = b
                .search_keyword
                .split('|')
                .map(fold)
                .map(|k| {
                    if k == q {
                        8
                    } else if k.starts_with(&q) {
                        4
                    } else if k
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|w| w.starts_with(&q))
                    {
                        2
                    } else {
                        0
                    }
                })
                .max()
                .unwrap_or(0);
            (score > 0).then_some((score, b))
        })
        .collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    scored.into_iter().map(|(_, b)| b.clone()).collect()
}

/// Lower-cased, Vietnamese diacritics removed (official `normalize`: NFD minus combining marks, đ → d).
fn fold(s: &str) -> String {
    crate::messages::fold_contact_str(s).to_lowercase()
}

/// The bank list (`None` when it could not be read: the official menu then shows its error).
pub async fn load_banks<T: Transport>(api: &ZaloApi<T>) -> (Option<Vec<BankRow>>, Option<String>) {
    match api.fetch_banks().await {
        Ok(rows) if !rows.is_empty() => (Some(rows), None),
        Ok(_) => (None, Some("bankcard: empty bank list".to_owned())),
        Err(_) => (None, Some("bankcard: bank list failed".to_owned())),
    }
}

/// One page of saved accounts: rows, whether more follow, a log line on failure (`None` rows).
pub async fn load_cards<T: Transport>(
    api: &ZaloApi<T>,
    page: i64,
) -> (Option<Vec<BankCardRow>>, bool, Option<String>) {
    match api.fetch_bank_cards(page, PAGE_LIMIT).await {
        Ok((rows, more)) => (Some(rows), more, None),
        Err(_) => (
            None,
            false,
            Some(format!("bankcard: list failed page={page}")),
        ),
    }
}

/// Outcome of a change: `ok`, and the toast to show (success or error text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardChange {
    pub ok: bool,
    pub text: String,
}

fn change(result: Result<(), ApiError>, done: &str) -> CardChange {
    match result {
        Ok(()) => CardChange {
            ok: true,
            text: done.to_owned(),
        },
        Err(e) => CardChange {
            ok: false,
            text: error_text(&e),
        },
    }
}

/// "Thêm số tài khoản" (`account_id` empty) or "Lưu chỉnh sửa". The holder name is sent trimmed, like the official form.
pub async fn save_card<T: Transport>(
    api: &ZaloApi<T>,
    account_id: &str,
    bin: i64,
    number: &str,
    holder: &str,
) -> CardChange {
    let holder = holder.trim();
    if account_id.is_empty() {
        change(api.create_bank_card(bin, number, holder).await, ADDED_TEXT)
    } else {
        change(
            api.update_bank_card(account_id, bin, number, holder).await,
            SAVED_TEXT,
        )
    }
}

/// "Xoá số tài khoản".
pub async fn delete_card<T: Transport>(api: &ZaloApi<T>, card: &BankCardRow) -> CardChange {
    change(
        api.delete_bank_card(&card.account_id, card.is_default)
            .await,
        DELETED_TEXT,
    )
}

/// Sends a saved account to a conversation; the card message comes back over the socket.
pub async fn send_card<T: Transport>(
    api: &ZaloApi<T>,
    conv_id: &str,
    card: &BankCardRow,
) -> CardChange {
    change(api.send_bank_card(conv_id, card).await, "")
}

#[cfg(test)]
mod tests {
    use olaz_net::{NetError, ZaloSessionError};

    use super::*;

    fn bank(bin: i64, short: &str, keys: &str) -> BankRow {
        BankRow {
            bin,
            name: String::new(),
            short_name: short.to_owned(),
            logo: String::new(),
            search_keyword: keys.to_owned(),
        }
    }

    #[test]
    fn form_rules_match_the_official_regexes() {
        assert_eq!(number_error(""), None);
        assert_eq!(number_error("0123ABC"), None);
        assert_eq!(number_error("0123 456"), Some(NUMBER_INVALID_TEXT));
        assert_eq!(number_error("số"), Some(NUMBER_INVALID_TEXT));
        assert_eq!(number_error(&"1".repeat(20)), Some(NUMBER_INVALID_TEXT));

        assert_eq!(holder_error("NGUYEN VAN A"), None);
        assert_eq!(holder_error("NGUYEN "), None);
        assert_eq!(holder_error("AB C"), Some(HOLDER_MIN_TEXT));
        assert_eq!(holder_error("NGUYỄN VAN A"), Some(HOLDER_INVALID_TEXT));
        assert_eq!(holder_error("NGUYEN  VAN"), Some(HOLDER_INVALID_TEXT));
        assert_eq!(holder_error(" NGUYEN"), Some(HOLDER_INVALID_TEXT));
        assert_eq!(holder_error(&"A".repeat(51)), Some(HOLDER_INVALID_TEXT));

        assert!(form_is_valid(Some(970436), "0123", "NGUYEN VAN A"));
        assert!(!form_is_valid(None, "0123", "NGUYEN VAN A"));
        assert!(!form_is_valid(Some(1), "", "NGUYEN VAN A"));
        assert!(!form_is_valid(Some(1), "0123", "AB"));
    }

    #[test]
    fn error_text_prefers_network_then_server_message() {
        let session = |message: &str| {
            ApiError::Net(NetError::Session(ZaloSessionError {
                code: 1,
                message: message.to_owned(),
                url: "/x".to_owned(),
            }))
        };
        assert_eq!(
            error_text(&session("Tài khoản đã tồn tại")),
            "Tài khoản đã tồn tại"
        );
        assert_eq!(error_text(&session(" ")), ERROR_TEXT);
        assert_eq!(
            error_text(&ApiError::Net(NetError::InvalidUrl("x".to_owned()))),
            NETWORK_ERROR_TEXT
        );
    }

    #[test]
    fn bank_search_ranks_whole_then_prefix_then_word() {
        let banks = [
            bank(1, "Techcombank", "tcb|techcombank|ky thuong"),
            bank(2, "Vietcombank", "vcb|vietcombank|ngoai thuong"),
            bank(3, "VietinBank", "ctg|vietinbank|cong thuong"),
        ];
        assert_eq!(search_banks(&banks, "").len(), 3);
        let short =
            |q: &str| -> Vec<i64> { search_banks(&banks, q).iter().map(|b| b.bin).collect() };
        assert_eq!(short("vcb"), [2]);
        assert_eq!(short("viet"), [2, 3]);
        assert_eq!(short("Thương"), [1, 2, 3]);
        assert!(short("xyz").is_empty());
    }
}
