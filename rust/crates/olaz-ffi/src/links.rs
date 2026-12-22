//! The link card above the message box (`olaz_core::links`). Swift keeps the card on screen and passes it to
//! `CoreEngine::send_text`.

use olaz_api::LinkCard;
use olaz_core::links::{self, LinkCheck};

use crate::core::CoreEngine;
use crate::error::CoreError;
use crate::runtime::run;

/// What the server knows about a link.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct LinkCardRecord {
    pub href: String,
    pub src: String,
    pub title: String,
    pub desc: String,
    pub thumb: String,
    /// The server's `media` JSON, sent back as is.
    pub media: String,
}

impl std::fmt::Debug for LinkCardRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        LinkCard::from(self.clone()).fmt(f)
    }
}

impl From<LinkCard> for LinkCardRecord {
    fn from(c: LinkCard) -> Self {
        Self {
            href: c.href,
            src: c.src,
            title: c.title,
            desc: c.desc,
            thumb: c.thumb,
            media: c.media,
        }
    }
}

impl From<LinkCardRecord> for LinkCard {
    fn from(c: LinkCardRecord) -> Self {
        Self {
            href: c.href,
            src: c.src,
            title: c.title,
            desc: c.desc,
            thumb: c.thumb,
            media: c.media,
        }
    }
}

/// The link fields of an end-to-end encrypted link message, ready for Swift to encrypt.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct E2eeLinkRecord {
    pub href: String,
    pub src: String,
    pub title: String,
    pub desc: String,
    pub thumb: String,
    /// Official `type`, sent in the clear.
    pub media_type: i64,
    /// Official `prmE2EE`.
    pub params: String,
}

impl std::fmt::Debug for E2eeLinkRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("E2eeLinkRecord")
            .field("has_thumb", &!self.thumb.is_empty())
            .finish()
    }
}

impl From<LinkCard> for E2eeLinkRecord {
    fn from(c: LinkCard) -> Self {
        Self {
            media_type: c.media_type(),
            params: c.e2ee_params(),
            title: if c.title.is_empty() {
                c.href.clone()
            } else {
                c.title
            },
            href: c.href,
            src: c.src,
            desc: c.desc,
            thumb: c.thumb,
        }
    }
}

/// What the card does after the draft changed.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum LinkCheckRecord {
    Keep,
    Close,
    /// Close it and forget the last link: it may get a card again.
    CloseAndForget,
    /// Load the card of `link`, which becomes the last link.
    Load {
        link: String,
    },
}

/// Official rules for when a draft gets a link card: `shown` is the link of the card on screen, `last` the last link
/// looked up in this draft.
#[uniffi::export]
#[must_use]
pub fn check_draft_link(
    text: &str,
    shown: Option<String>,
    last: Option<String>,
    quoting: bool,
    pasted: bool,
) -> LinkCheckRecord {
    match links::check_draft(text, shown.as_deref(), last.as_deref(), quoting, pasted) {
        LinkCheck::Keep => LinkCheckRecord::Keep,
        LinkCheck::Close => LinkCheckRecord::Close,
        LinkCheck::CloseAndForget => LinkCheckRecord::CloseAndForget,
        LinkCheck::Load(link) => LinkCheckRecord::Load { link },
    }
}

/// A loaded card; `card` is `None` when the page has no preview or could not be read.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LinkCardLoadRecord {
    pub card: Option<LinkCardRecord>,
    pub log: Option<String>,
}

#[uniffi::export]
impl CoreEngine {
    /// Reads the card of `link` from Zalo's server.
    pub async fn load_link_card(&self, link: String) -> Result<LinkCardLoadRecord, CoreError> {
        let api = self.shared_api_client();
        run(async move {
            let (card, log) = links::load_link_card(&api, &link).await;
            LinkCardLoadRecord {
                card: card.map(Into::into),
                log,
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn e2ee_link_uses_the_href_as_title_and_carries_the_media() {
        let card = LinkCard {
            href: "https://a.vn".to_owned(),
            src: "a.vn".to_owned(),
            media: r#"{"type":2}"#.to_owned(),
            ..LinkCard::default()
        };
        let link = E2eeLinkRecord::from(card);
        assert_eq!(link.title, "https://a.vn");
        assert_eq!(link.media_type, 2);
        let params: serde_json::Value = serde_json::from_str(&link.params).unwrap();
        assert_eq!(
            params,
            serde_json::json!({"type": 2, "mediaTitle": "", "src": "a.vn"})
        );
    }
}
