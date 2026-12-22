//! "Gửi nhanh số tài khoản" and "Gửi tin đồng thời" (`olaz_core::bank_card`, `olaz_core::broadcast`). The bank commands
//! run off the actor like `features.rs`; Swift keeps the lists as a view cache assigned only from these results. The
//! form rules, bank search and broadcast limits are plain functions.

use olaz_api::{BankCardRow, BankRow};
use olaz_core::{bank_card, broadcast};

use crate::core::CoreEngine;
use crate::error::CoreError;
use crate::runtime::run;

/// One bank of the official list.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BankRecord {
    pub bin: i64,
    pub name: String,
    pub short_name: String,
    pub logo: String,
    pub search_keyword: String,
}

/// One saved account.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BankCardRecord {
    pub account_id: String,
    pub bin: i64,
    pub bank_number: String,
    pub holder_name: String,
    pub is_default: bool,
}

/// The bank list; `banks` is nil when it could not be read.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BankListRecord {
    pub banks: Option<Vec<BankRecord>>,
    pub log: Option<String>,
}

/// One page of saved accounts; `cards` is nil when it could not be read.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BankCardPageRecord {
    pub cards: Option<Vec<BankCardRecord>>,
    pub has_more: bool,
    pub log: Option<String>,
}

/// Outcome of an add, edit, delete or send: the toast to show (empty for a sent card).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BankCardChangeRecord {
    pub ok: bool,
    pub text: String,
}

/// The device-side broadcast counters (official `broadcastTime`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, uniffi::Record)]
pub struct BroadcastQuotaRecord {
    pub day: i64,
    pub week: i64,
    pub month: i64,
    pub day_count: i64,
    pub week_count: i64,
    pub month_count: i64,
}

impl From<BankRow> for BankRecord {
    fn from(b: BankRow) -> Self {
        Self {
            bin: b.bin,
            name: b.name,
            short_name: b.short_name,
            logo: b.logo,
            search_keyword: b.search_keyword,
        }
    }
}

impl From<BankRecord> for BankRow {
    fn from(b: BankRecord) -> Self {
        Self {
            bin: b.bin,
            name: b.name,
            short_name: b.short_name,
            logo: b.logo,
            search_keyword: b.search_keyword,
        }
    }
}

impl From<BankCardRow> for BankCardRecord {
    fn from(c: BankCardRow) -> Self {
        Self {
            account_id: c.account_id,
            bin: c.bin,
            bank_number: c.bank_number,
            holder_name: c.holder_name,
            is_default: c.is_default,
        }
    }
}

impl From<BankCardRecord> for BankCardRow {
    fn from(c: BankCardRecord) -> Self {
        Self {
            account_id: c.account_id,
            bin: c.bin,
            bank_number: c.bank_number,
            holder_name: c.holder_name,
            is_default: c.is_default,
        }
    }
}

impl From<bank_card::CardChange> for BankCardChangeRecord {
    fn from(c: bank_card::CardChange) -> Self {
        Self {
            ok: c.ok,
            text: c.text,
        }
    }
}

impl From<BroadcastQuotaRecord> for broadcast::Quota {
    fn from(q: BroadcastQuotaRecord) -> Self {
        Self {
            day: q.day,
            week: q.week,
            month: q.month,
            day_count: q.day_count,
            week_count: q.week_count,
            month_count: q.month_count,
        }
    }
}

impl From<broadcast::Quota> for BroadcastQuotaRecord {
    fn from(q: broadcast::Quota) -> Self {
        Self {
            day: q.day,
            week: q.week,
            month: q.month,
            day_count: q.day_count,
            week_count: q.week_count,
            month_count: q.month_count,
        }
    }
}

#[uniffi::export]
impl CoreEngine {
    /// The official bank list ("Danh sách ngân hàng").
    pub async fn load_banks(&self) -> Result<BankListRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let (banks, log) = bank_card::load_banks(&api).await;
            BankListRecord {
                banks: banks.map(|v| v.into_iter().map(Into::into).collect()),
                log,
            }
        })
        .await
    }

    /// One page (from 0) of the account's saved bank accounts.
    pub async fn load_bank_cards(&self, page: i64) -> Result<BankCardPageRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let (cards, has_more, log) = bank_card::load_cards(&api, page).await;
            BankCardPageRecord {
                cards: cards.map(|v| v.into_iter().map(Into::into).collect()),
                has_more,
                log,
            }
        })
        .await
    }

    /// "Thêm số tài khoản" (`account_id` empty) or "Lưu chỉnh sửa".
    pub async fn save_bank_card(
        &self,
        account_id: String,
        bin: i64,
        number: String,
        holder: String,
    ) -> Result<BankCardChangeRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            bank_card::save_card(&api, &account_id, bin, &number, &holder)
                .await
                .into()
        })
        .await
    }

    /// "Xoá số tài khoản".
    pub async fn delete_bank_card(
        &self,
        card: BankCardRecord,
    ) -> Result<BankCardChangeRecord, CoreError> {
        let api = self.shared_api_client();
        let card: BankCardRow = card.into();
        run(async move { bank_card::delete_card(&api, &card).await.into() }).await
    }

    /// Sends a saved account to a conversation; the card message comes back over the socket.
    pub async fn send_bank_card(
        &self,
        conv_id: String,
        card: BankCardRecord,
    ) -> Result<BankCardChangeRecord, CoreError> {
        let api = self.shared_api_client();
        let card: BankCardRow = card.into();
        run(async move { bank_card::send_card(&api, &conv_id, &card).await.into() }).await
    }
}

/// Error text under "Số tài khoản", nil when there is none.
#[uniffi::export]
#[must_use]
pub fn bank_number_error(number: String) -> Option<String> {
    bank_card::number_error(&number).map(str::to_owned)
}

/// Error text under "Chủ tài khoản", nil when there is none.
#[uniffi::export]
#[must_use]
pub fn bank_holder_error(holder: String) -> Option<String> {
    bank_card::holder_error(&holder).map(str::to_owned)
}

/// What a received bank card shows, read from its template page.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BankCardFaceRecord {
    pub bank_name: String,
    pub number: String,
    pub caption: String,
    pub background: String,
    pub logo: String,
    pub qr: String,
}

/// Reads a bank card's template page; nil when it is not one.
#[uniffi::export]
#[must_use]
pub fn parse_bank_card_html(html: String) -> Option<BankCardFaceRecord> {
    olaz_wire::parse_bank_card_html(&html).map(|f| BankCardFaceRecord {
        bank_name: f.bank_name,
        number: f.number,
        caption: f.caption,
        background: f.background,
        logo: f.logo,
        qr: f.qr,
    })
}

/// Whether the add / edit button is on.
#[uniffi::export]
#[must_use]
pub fn bank_form_is_valid(bin: Option<i64>, number: String, holder: String) -> bool {
    bank_card::form_is_valid(bin, &number, &holder)
}

/// The official bank search of the "Ngân hàng" picker.
#[uniffi::export]
#[must_use]
pub fn search_banks(banks: Vec<BankRecord>, query: String) -> Vec<BankRecord> {
    let rows: Vec<BankRow> = banks.into_iter().map(Into::into).collect();
    bank_card::search_banks(&rows, &query)
        .into_iter()
        .map(Into::into)
        .collect()
}

/// `STR_MENU_LIST_BANK_CARD_ERROR`.
#[uniffi::export]
#[must_use]
pub fn bank_card_list_error_text() -> String {
    bank_card::LIST_ERROR_TEXT.to_owned()
}

/// Why "Gửi" of "Gửi tin đồng thời" is refused (nil = send). `day` / `week` / `month` are the calendar keys of now.
#[uniffi::export]
#[must_use]
pub fn broadcast_refusal(
    quota: BroadcastQuotaRecord,
    day: i64,
    week: i64,
    month: i64,
    recipients: u32,
    text: String,
) -> Option<String> {
    let now = broadcast::Period { day, week, month };
    broadcast::refusal(&quota.into(), now, recipients as usize, &text)
}

/// The counters after one more broadcast now.
#[uniffi::export]
#[must_use]
pub fn broadcast_recorded(
    quota: BroadcastQuotaRecord,
    day: i64,
    week: i64,
    month: i64,
) -> BroadcastQuotaRecord {
    broadcast::Quota::from(quota)
        .recorded(broadcast::Period { day, week, month })
        .into()
}

/// How many friends one broadcast can go to.
#[uniffi::export]
#[must_use]
pub fn broadcast_max_recipients() -> u32 {
    broadcast::MAX_RECIPIENTS as u32
}

/// Shown when one more friend is picked than allowed.
#[uniffi::export]
#[must_use]
pub fn broadcast_over_limit_text() -> String {
    broadcast::over_limit_text()
}

/// Pause between two sends, in milliseconds.
#[uniffi::export]
#[must_use]
pub fn broadcast_send_delay_ms() -> u64 {
    broadcast::SEND_DELAY_MS
}
