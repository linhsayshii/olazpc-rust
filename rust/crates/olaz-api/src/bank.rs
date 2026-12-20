//! "Gửi nhanh số tài khoản" (official `SendBankCard`): the account's saved bank accounts and the bank list on the
//! `zimsg` service (`/api/transfer/*`). Sending one posts it to `/api/transfer/card`; the server then sends the card
//! message itself, which comes back over the socket. The rules and texts live in `olaz-core` (`features.rs`).

use olaz_json::{bool_value, int64, string};
use olaz_net::{ApiRequest, Transport};
use serde_json::{Value, json};

use crate::api::{JsonObject, ZaloApi};
use crate::error::ApiError;
use crate::util::{conv_target, data_object};

/// The official `language` field (`getCurrentLanguageName()`); Olaz is Vietnamese only.
const LANGUAGE: &str = "vi";

/// One bank of `/api/transfer/conf` (official `getAllBanks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankRow {
    pub bin: i64,
    pub name: String,
    pub short_name: String,
    pub logo: String,
    /// `|`-separated search words (official `search_key_word`).
    pub search_keyword: String,
}

/// One saved account of `/api/transfer/list` (official `getListBankCardInfo` → `getBankAccountFromBankCardModel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankCardRow {
    pub account_id: String,
    pub bin: i64,
    pub bank_number: String,
    pub holder_name: String,
    pub is_default: bool,
}

/// `{banks: [{bin, logo, name, name_eng, short_name, search_key_word}]}`; rows without a bin are skipped.
#[must_use]
pub fn parse_banks(data: &JsonObject) -> Vec<BankRow> {
    let Some(items) = data.get("banks").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|b| {
            Some(BankRow {
                bin: int64(b.get("bin"))?,
                name: string(b.get("name")),
                short_name: string(b.get("short_name")),
                logo: string(b.get("logo")),
                search_keyword: string(b.get("search_key_word")),
            })
        })
        .collect()
}

/// `{myBanks: [{account_id, bin, bank_number, holder_name, is_default…}], total, hasMore}`: the rows and `hasMore`.
#[must_use]
pub fn parse_bank_cards(data: &JsonObject) -> (Vec<BankCardRow>, bool) {
    let rows = data
        .get("myBanks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|c| {
                    Some(BankCardRow {
                        account_id: int64(c.get("account_id"))?.to_string(),
                        bin: int64(c.get("bin")).unwrap_or(-1),
                        bank_number: string(c.get("bank_number")),
                        holder_name: string(c.get("holder_name")),
                        is_default: bool_value(c.get("is_default")).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (rows, bool_value(data.get("hasMore")).unwrap_or(false))
}

/// The numeric `account_id` the server expects (official `Number(accountId)`).
fn account_number(id: &str) -> i64 {
    id.parse().unwrap_or(0)
}

impl<T: Transport> ZaloApi<T> {
    /// Official `getListBank`: `GET zimsg /api/transfer/conf`.
    pub async fn fetch_banks(&self) -> Result<Vec<BankRow>, ApiError> {
        let resp = self
            .get(ApiRequest::new("zimsg", "/api/transfer/conf"))
            .await?;
        Ok(parse_banks(&data_object(&resp)))
    }

    /// Official `getListBankCard(page, limit)`: `GET zimsg /api/transfer/list {page, limit}`.
    pub async fn fetch_bank_cards(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<BankCardRow>, bool), ApiError> {
        let resp = self
            .get(
                ApiRequest::new("zimsg", "/api/transfer/list")
                    .payload(json!({"page": page.max(0), "limit": limit.max(1)})),
            )
            .await?;
        Ok(parse_bank_cards(&data_object(&resp)))
    }

    /// Official `createBankAccount`: `POST zimsg /api/transfer/create`.
    pub async fn create_bank_card(
        &self,
        bin: i64,
        number: &str,
        holder: &str,
    ) -> Result<(), ApiError> {
        self.post(
            ApiRequest::new("zimsg", "/api/transfer/create").payload(json!({
                "bin": bin, "bank_number": number, "holder_name": holder, "language": LANGUAGE,
            })),
        )
        .await?;
        Ok(())
    }

    /// Official `updateBankAccount`: `POST zimsg /api/transfer/update`.
    pub async fn update_bank_card(
        &self,
        account_id: &str,
        bin: i64,
        number: &str,
        holder: &str,
    ) -> Result<(), ApiError> {
        self.post(
            ApiRequest::new("zimsg", "/api/transfer/update").payload(json!({
                "account_id": account_number(account_id), "bin": bin, "bank_number": number,
                "holder_name": holder, "language": LANGUAGE,
            })),
        )
        .await?;
        Ok(())
    }

    /// Official `deleteBankAccount`: `POST zimsg /api/transfer/delete`.
    pub async fn delete_bank_card(
        &self,
        account_id: &str,
        is_default: bool,
    ) -> Result<(), ApiError> {
        self.post(ApiRequest::new("zimsg", "/api/transfer/delete").payload(json!({
            "account_id": account_number(account_id), "is_default": is_default, "language": LANGUAGE,
        })))
        .await?;
        Ok(())
    }

    /// Official `submitBankCardInfo`: `POST zimsg /api/transfer/card`. `cliMsgId` and `tsMsg` are both the current
    /// time, `destUid` the user or group id without prefix, `destType` 1 for a group.
    pub async fn send_bank_card(&self, conv_id: &str, card: &BankCardRow) -> Result<(), ApiError> {
        let now = self.now_ms();
        self.submit_bank_card(
            conv_id,
            card.bin,
            &card.bank_number,
            &card.holder_name,
            json!(now),
            json!(now),
        )
        .await
    }

    /// The same call after a sent text named an account (official `BankParser.submit`): the text's own `cliMsgId`
    /// and time as strings, holder `"---"`.
    pub async fn submit_parsed_bank_card(
        &self,
        conv_id: &str,
        bin: i64,
        number: &str,
        cli_msg_id: &str,
        ts_ms: i64,
    ) -> Result<(), ApiError> {
        self.submit_bank_card(
            conv_id,
            bin,
            number,
            "---",
            json!(cli_msg_id),
            json!(ts_ms.to_string()),
        )
        .await
    }

    async fn submit_bank_card(
        &self,
        conv_id: &str,
        bin: i64,
        number: &str,
        holder: &str,
        cli_msg_id: Value,
        ts_msg: Value,
    ) -> Result<(), ApiError> {
        let (is_group, dest) = conv_target(conv_id);
        self.post(ApiRequest::new("zimsg", "/api/transfer/card").payload(json!({
            "binBank": bin, "numAccBank": number, "nameAccBank": holder,
            "cliMsgId": cli_msg_id, "tsMsg": ts_msg, "destUid": dest, "destType": i64::from(is_group),
        })))
        .await?;
        Ok(())
    }
}
