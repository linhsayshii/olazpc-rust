//! "Nhóm chung" on a profile and "Gợi ý kết bạn" in Danh bạ (official Zalo PC 26.11):
//! `/api/social/profile/extra` (`getProfileExtra`, `groupIds`), `/api/friend/recommendsv2/list`
//! (`getRecommendedFriendsV2`, items with `recommType == 1`), `/api/friend/group/related`
//! (`getRelatedGroup`, `groupRelateds`) and `/api/friend/recommendsv2/remove` (`removeRecommendedFriendV2`).

use std::collections::{BTreeMap, HashSet};

use olaz_json::{int64, string};
use olaz_net::{ApiRequest, Transport};
use olaz_wire::normalize_contact_uid;
use olaz_wire::util::as_dict_array;
use serde_json::{Value, json};

use crate::api::{JsonObject, ZaloApi};
use crate::contacts::build_send_friend_request_payload_from;
use crate::error::ApiError;
use crate::util::{data_object, non_empty_strings, swift_json};

/// One "Gợi ý kết bạn" person (`recommItems[].dataInfo` with `recommType == 1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendSuggestionRow {
    pub uid: String,
    pub name: String,
    pub zalo_name: String,
    pub avatar: String,
    /// `recommInfo.source` (falls back to `recommSrc`): how the server found this person, also the `reqsrc` of a
    /// request sent from the card.
    pub source: i64,
    /// `recommSrc` and `recommType`, sent back as `src` / `type` by "Bỏ qua".
    pub recomm_src: i64,
    pub recomm_type: i64,
}

/// Official `getRecommendedFriendsV2` reduce + `onLoadRecommendFriendList` filter: one entry per uid (a received
/// request, `recommType == 2`, wins over a suggestion), then only the suggestions, in server order.
#[must_use]
pub fn parse_friend_suggestions(data: &JsonObject) -> Vec<FriendSuggestionRow> {
    let items = as_dict_array(data.get("recommItems")).unwrap_or_default();
    let requested: HashSet<String> = items
        .iter()
        .filter_map(|i| i.get("dataInfo").and_then(Value::as_object))
        .filter(|d| int64(d.get("recommType")) == Some(2))
        .map(|d| normalize_contact_uid(&string(d.get("userId"))))
        .collect();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for item in &items {
        let Some(info) = item.get("dataInfo").and_then(Value::as_object) else {
            continue;
        };
        if int64(info.get("recommType")) != Some(1) {
            continue;
        }
        let uid = normalize_contact_uid(&string(info.get("userId")));
        if uid.is_empty() || uid == "0" || requested.contains(&uid) || !seen.insert(uid.clone()) {
            continue;
        }
        let recomm_src = int64(info.get("recommSrc")).unwrap_or(0);
        let source = info
            .get("recommInfo")
            .and_then(Value::as_object)
            .and_then(|r| int64(r.get("source")))
            .unwrap_or(recomm_src);
        let zalo_name = string(info.get("zaloName"));
        let display = string(info.get("displayName"));
        rows.push(FriendSuggestionRow {
            uid,
            name: if display.is_empty() {
                zalo_name.clone()
            } else {
                display
            },
            zalo_name,
            avatar: string(info.get("avatar")),
            source,
            recomm_src,
            recomm_type: 1,
        });
    }
    rows
}

/// `groupRelateds` of `/api/friend/group/related`: uid → raw group ids.
#[must_use]
pub fn parse_related_groups(data: &JsonObject) -> BTreeMap<String, Vec<String>> {
    let Some(map) = data.get("groupRelateds").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    map.iter()
        .map(|(uid, ids)| {
            let ids = ids
                .as_array()
                .map_or_else(Vec::new, |a| non_empty_strings(a));
            (normalize_contact_uid(uid), ids)
        })
        .collect()
}

/// `groupIds` of `/api/social/profile/extra` (raw group ids, no `g` prefix).
#[must_use]
pub fn parse_profile_extra_group_ids(data: &JsonObject) -> Vec<String> {
    data.get("groupIds")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| non_empty_strings(a))
}

impl<T: Transport> ZaloApi<T> {
    /// Official `getProfileExtra`: `GET profile /api/social/profile/extra {profile_id, imei}` → the groups both
    /// accounts are in.
    pub async fn fetch_mutual_group_ids(&self, uid: &str) -> Result<Vec<String>, ApiError> {
        let resp = self
            .get(
                ApiRequest::new("profile", "/api/social/profile/extra").payload(json!({
                    "profile_id": normalize_contact_uid(uid),
                    "imei": self.imei(),
                })),
            )
            .await?;
        Ok(parse_profile_extra_group_ids(&data_object(&resp)))
    }

    /// Official `getRecommendedFriendsV2`: `GET friend /api/friend/recommendsv2/list {imei}`.
    pub async fn fetch_friend_suggestions(&self) -> Result<Vec<FriendSuggestionRow>, ApiError> {
        let resp = self
            .get(
                ApiRequest::new("friend", "/api/friend/recommendsv2/list")
                    .payload(json!({"imei": self.imei()})),
            )
            .await?;
        Ok(parse_friend_suggestions(&data_object(&resp)))
    }

    /// Official `getRelatedGroup`: `POST friend /api/friend/group/related {friend_ids: "<json array>", imei}`.
    pub async fn fetch_related_groups(
        &self,
        uids: &[String],
    ) -> Result<BTreeMap<String, Vec<String>>, ApiError> {
        let ids = swift_json(&Value::from(uids.to_vec()));
        let resp = self
            .post(
                ApiRequest::new("friend", "/api/friend/group/related")
                    .payload(json!({"friend_ids": ids, "imei": self.imei()})),
            )
            .await?;
        Ok(parse_related_groups(&data_object(&resp)))
    }

    /// Official `removeRecommendedFriendV2` ("Bỏ qua"): `POST friend /api/friend/recommendsv2/remove {uid, src, type}`.
    pub async fn remove_friend_suggestion(
        &self,
        uid: &str,
        src: i64,
        kind: i64,
    ) -> Result<(), ApiError> {
        self.post(
            ApiRequest::new("friend", "/api/friend/recommendsv2/remove").payload(json!({
                "uid": normalize_contact_uid(uid),
                "src": src,
                "type": kind,
            })),
        )
        .await?;
        Ok(())
    }

    /// `/api/friend/sendreq` with the request source of the suggestion (official `doAddFriend(uid, src)`).
    pub async fn send_friend_request_from(
        &self,
        to_uid: &str,
        message: &str,
        reqsrc: i64,
    ) -> Result<JsonObject, ApiError> {
        let imei = self.imei();
        self.post(ApiRequest::new("friend", "/api/friend/sendreq").payload(
            build_send_friend_request_payload_from(to_uid, message, reqsrc, &imei),
        ))
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> JsonObject {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn suggestions_keep_type_1_and_drop_uids_with_a_request() {
        let data = obj(json!({"recommItems": [
            {"dataInfo": {"userId": "11", "displayName": "An", "recommType": 1, "recommSrc": 90,
                          "recommInfo": {"source": 90, "message": ""}, "avatar": "https://a/1.jpg"}},
            {"dataInfo": {"userId": "22", "displayName": "Bình", "recommType": 2, "recommInfo": {"source": 30}}},
            {"dataInfo": {"userId": "22", "displayName": "Bình", "recommType": 1, "recommSrc": 41}},
            {"dataInfo": {"userId": "33", "zaloName": "Chi", "recommType": 1, "recommSrc": 41}},
            {"dataInfo": {"userId": "11", "displayName": "An again", "recommType": 1}},
        ]}));
        let rows = parse_friend_suggestions(&data);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].uid, "11");
        assert_eq!(rows[0].name, "An");
        assert_eq!(rows[0].source, 90);
        assert_eq!(rows[1].uid, "33");
        assert_eq!(rows[1].name, "Chi");
        assert_eq!(rows[1].source, 41, "no recommInfo: the source is recommSrc");
    }

    #[test]
    fn related_groups_and_profile_extra_read_numbers_and_strings() {
        let related = parse_related_groups(&obj(
            json!({"groupRelateds": {"11": ["901", 902], "33": []}}),
        ));
        assert_eq!(related["11"], vec!["901".to_owned(), "902".to_owned()]);
        assert!(related["33"].is_empty());
        let ids =
            parse_profile_extra_group_ids(&obj(json!({"groupIds": [123, "456"], "photos": []})));
        assert_eq!(ids, vec!["123".to_owned(), "456".to_owned()]);
        assert!(parse_profile_extra_group_ids(&obj(json!({}))).is_empty());
    }
}
