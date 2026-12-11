//! `CoreEngine` commands for "Nhóm chung" and "Gợi ý kết bạn" (`olaz_core::suggestions`). They run off the actor;
//! Swift keeps the list in its view cache, shows the returned card text and writes the returned log line.

use olaz_core::suggestions::{self, FriendSuggestion};

use crate::core::CoreEngine;
use crate::error::CoreError;
use crate::features::FeatureActionRecord;
use crate::runtime::run;

/// One "Gợi ý kết bạn" card.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FriendSuggestionRecord {
    pub uid: String,
    pub name: String,
    pub zalo_name: String,
    pub avatar: String,
    /// How the server found this person; the `reqsrc` of a request sent from the card.
    pub source: i64,
    /// Sent back by "Bỏ qua".
    pub recomm_src: i64,
    pub recomm_type: i64,
    /// Raw ids of the groups you share.
    pub group_ids: Vec<String>,
    /// Second line when no group is shared ("Có thể bạn quen"…), may be empty.
    pub source_text: String,
    /// Official greeting for the request form.
    pub default_message: String,
}

impl From<FriendSuggestion> for FriendSuggestionRecord {
    fn from(s: FriendSuggestion) -> Self {
        Self {
            uid: s.row.uid,
            name: s.row.name,
            zalo_name: s.row.zalo_name,
            avatar: s.row.avatar,
            source: s.row.source,
            recomm_src: s.row.recomm_src,
            recomm_type: s.row.recomm_type,
            group_ids: s.group_ids,
            source_text: s.source_text,
            default_message: s.default_message,
        }
    }
}

/// "Gợi ý kết bạn" after a load: `items` is `None` when the list could not be read.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FriendSuggestionsRecord {
    pub items: Option<Vec<FriendSuggestionRecord>>,
    pub log: Option<String>,
}

#[uniffi::export]
impl CoreEngine {
    /// Loads "Gợi ý kết bạn" with the groups shared with each person; `my_name` fills the greeting.
    pub async fn load_friend_suggestions(
        &self,
        my_name: String,
    ) -> Result<FriendSuggestionsRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let (items, log) = suggestions::load_friend_suggestions(&api, &my_name).await;
            FriendSuggestionsRecord {
                items: items.map(|v| v.into_iter().map(Into::into).collect()),
                log,
            }
        })
        .await
    }

    /// Raw ids of the groups shared with `uid` ("Nhóm chung"); `None` when they could not be read.
    pub async fn mutual_group_ids(&self, uid: String) -> Result<Option<Vec<String>>, CoreError> {
        let api = self.shared_api_client();
        run(async move { suggestions::mutual_group_ids(&api, &uid).await }).await
    }

    /// "Bỏ qua" a suggestion.
    pub async fn remove_friend_suggestion(
        &self,
        uid: String,
        recomm_src: i64,
        recomm_type: i64,
    ) -> Result<FeatureActionRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            suggestions::remove_friend_suggestion(&api, &uid, recomm_src, recomm_type)
                .await
                .into()
        })
        .await
    }

    /// "Kết bạn" from a suggestion (the request carries the suggestion's source). Refresh contacts after `ok`.
    pub async fn send_suggested_friend_request(
        &self,
        uid: String,
        message: String,
        source: i64,
    ) -> Result<FeatureActionRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            suggestions::send_suggested_friend_request(&api, &uid, &message, source)
                .await
                .into()
        })
        .await
    }
}
