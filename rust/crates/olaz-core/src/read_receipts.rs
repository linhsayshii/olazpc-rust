//! "Đã nhận" / "Đã xem" (official `MessageStatus`): per conversation, the newest message id each member
//! has received and has seen. It is fed by `getStatusMsg` and by the `delivereds` / `groupSeens` / `seens`
//! rows of chat batches, and the chat view compares the last own message against it.

use std::collections::BTreeMap;

use olaz_wire::lossless::{int64, string};
use serde_json::Value;

use crate::changes::DirtyKey;
use crate::reduce::ReduceOutput;
use crate::state::CoreState;

/// Newest message id a member has seen / received (0 = none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Receipt {
    pub seen: i64,
    pub deliver: i64,
}

/// `conv_id -> uid -> Receipt`.
pub type ReadReceipts = BTreeMap<String, BTreeMap<String, Receipt>>;

/// Raises one member's marks (never lowers them, like the official `_mergeWithCache`). True when it changed.
pub fn merge_receipt(
    receipts: &mut ReadReceipts,
    conv_id: &str,
    uid: &str,
    seen: i64,
    deliver: i64,
) -> bool {
    if conv_id.is_empty() || uid.is_empty() || uid == "0" || (seen <= 0 && deliver <= 0) {
        return false;
    }
    let entry = receipts
        .entry(conv_id.to_owned())
        .or_default()
        .entry(uid.to_owned())
        .or_default();
    let next = Receipt {
        seen: entry.seen.max(seen),
        deliver: entry.deliver.max(deliver),
    };
    let changed = next != *entry;
    *entry = next;
    changed
}

fn uids(row: &Value, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|v| string(Some(v)).trim().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Applies the status rows of a chat batch (official `getDeliveredsFromData` + `processSeenFromServer`).
pub(crate) fn apply_batch_receipts(state: &mut CoreState, root: &Value, out: &mut ReduceOutput) {
    let my_uid = state
        .session
        .profile
        .as_ref()
        .map_or(String::new(), |p| p.user_id.clone());
    let data = root.get("data").filter(|d| d.is_object()).unwrap_or(root);
    let mut changed = false;
    let mut merge = |conv: &str, uid: &str, seen: i64, deliver: i64| {
        if uid != my_uid {
            changed |= merge_receipt(&mut state.read_receipts, conv, uid, seen, deliver);
        }
    };
    if let Some(rows) = data.get("delivereds").and_then(Value::as_array) {
        for row in rows {
            let msg_id = int64(row.get("msgId")).unwrap_or(0);
            let seen_uids = uids(row, "seenUids");
            let delivered = uids(row, "deliveredUids");
            // Our own "received" ack for somebody else's message.
            if delivered.len() == 1 && delivered[0] == my_uid {
                continue;
            }
            let group = string(row.get("groupId"));
            let thread = string(row.get("threadId"));
            let (conv, is_group) = if !group.trim().is_empty() {
                (olaz_wire::group_conv_id(&group), true)
            } else if !thread.trim().is_empty() {
                (
                    olaz_wire::strip_user_prefix(&thread),
                    olaz_wire::is_group_id(&thread),
                )
            } else if let Some(first) = delivered.first() {
                (first.clone(), false)
            } else {
                continue;
            };
            for uid in &seen_uids {
                merge(&conv, uid, msg_id, msg_id);
            }
            if is_group {
                for uid in &delivered {
                    merge(&conv, uid, 0, msg_id);
                }
            } else {
                let seen = if int64(row.get("seen")) == Some(1) {
                    msg_id
                } else {
                    0
                };
                merge(&conv, &conv, seen, msg_id);
            }
        }
    }
    if let Some(rows) = data.get("groupSeens").and_then(Value::as_array) {
        for row in rows {
            let conv = olaz_wire::group_conv_id(&string(row.get("groupId")));
            let msg_id = int64(row.get("msgId")).unwrap_or(0);
            for uid in uids(row, "seenUids") {
                merge(&conv, &uid, msg_id, msg_id);
            }
        }
    }
    // 1-1 "seen" rows carry the peer as `idTo`; group rows name nobody, so they are left to `groupSeens`.
    if let Some(rows) = data.get("seens").and_then(Value::as_array) {
        for row in rows {
            if int64(row.get("isGroup")) == Some(1) {
                continue;
            }
            let conv = olaz_wire::strip_user_prefix(&string(row.get("idTo")));
            let msg_id = int64(row.get("msgId"))
                .unwrap_or(0)
                .max(int64(row.get("realMsgId")).unwrap_or(0));
            merge(&conv, &conv, msg_id, msg_id);
        }
    }
    if changed {
        out.dirty.insert(DirtyKey::ReadReceipts);
    }
}

/// Merges a `getStatusMsg` answer for `conv_id`.
pub(crate) fn apply_fetched_receipts(
    state: &mut CoreState,
    conv_id: &str,
    entries: &[(String, i64, i64)],
    out: &mut ReduceOutput,
) {
    let mut changed = false;
    for (uid, seen, deliver) in entries {
        changed |= merge_receipt(&mut state.read_receipts, conv_id, uid, *seen, *deliver);
    }
    if changed {
        out.dirty.insert(DirtyKey::ReadReceipts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state_with_me(uid: &str) -> CoreState {
        let mut state = CoreState::default();
        state.session.profile = Some(crate::state::Profile {
            user_id: uid.to_owned(),
            display_name: "Me".to_owned(),
            avatar: None,
            phone: None,
        });
        state
    }

    #[test]
    fn batch_rows_raise_member_marks_and_skip_my_own_ack() {
        let mut state = state_with_me("100");
        let mut out = ReduceOutput::default();
        let root = json!({"data": {
            "delivereds": [
                {"msgId": "7000000000000000010", "groupId": "500", "deliveredUids": ["201", "202"], "seenUids": ["203"]},
                {"msgId": "7000000000000000011", "deliveredUids": ["300"], "seen": 1},
                {"msgId": "7000000000000000099", "deliveredUids": ["100"]}
            ],
            "groupSeens": [{"msgId": "7000000000000000012", "groupId": "500", "seenUids": ["201", "100"]}],
            "seens": [
                {"idTo": "400", "msgId": "7000000000000000013"},
                {"idTo": "500", "isGroup": 1, "msgId": "7000000000000000014"}
            ]
        }});
        apply_batch_receipts(&mut state, &root, &mut out);
        assert!(out.dirty.contains(&DirtyKey::ReadReceipts));
        let g = &state.read_receipts["g500"];
        assert_eq!(
            g["201"],
            Receipt {
                seen: 7_000_000_000_000_000_012,
                deliver: 7_000_000_000_000_000_012
            }
        );
        assert_eq!(
            g["202"],
            Receipt {
                seen: 0,
                deliver: 7_000_000_000_000_000_010
            }
        );
        assert_eq!(g["203"].seen, 7_000_000_000_000_000_010);
        assert!(!g.contains_key("100"));
        assert_eq!(
            state.read_receipts["300"]["300"].seen,
            7_000_000_000_000_000_011
        );
        assert_eq!(
            state.read_receipts["400"]["400"].seen,
            7_000_000_000_000_000_013
        );
        assert!(!state.read_receipts.contains_key("100"));

        // An older row never lowers a mark, and an unchanged batch is not dirty.
        let mut out = ReduceOutput::default();
        apply_batch_receipts(
            &mut state,
            &json!({"data": {"seens": [{"idTo": "400", "msgId": "5"}]}}),
            &mut out,
        );
        assert!(!out.dirty.contains(&DirtyKey::ReadReceipts));
        assert_eq!(
            state.read_receipts["400"]["400"].seen,
            7_000_000_000_000_000_013
        );
    }

    #[test]
    fn status_response_parses_string_data_and_merges() {
        let resp = json!({"error_code": 0, "data": "{\"statusInfos\":[{\"ids\":[{\"id\":\"201\",\"seen\":\"7000000000000000020\",\"deliver\":7000000000000000021},{\"id\":\"0\"}]}]}"});
        let entries = olaz_api::parse_message_status(&resp);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].seen, 7_000_000_000_000_000_020);
        let mut state = CoreState::default();
        let mut out = ReduceOutput::default();
        let rows: Vec<_> = entries
            .into_iter()
            .map(|e| (e.uid, e.seen, e.deliver))
            .collect();
        apply_fetched_receipts(&mut state, "g500", &rows, &mut out);
        assert_eq!(
            state.read_receipts["g500"]["201"].deliver,
            7_000_000_000_000_000_021
        );
    }
}
