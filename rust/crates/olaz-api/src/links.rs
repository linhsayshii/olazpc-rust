//! Link card of the message box (official Zalo PC 26.11, `getLinkInformation` and `sendLinkMessage`):
//! `/api/message/parselink` reads the page, `/api/message/link` and `/api/group/sendlink` send the card.

use olaz_json::{int64, string};
use olaz_net::{ApiRequest, Transport};
use serde_json::{Map, Value, json};

use crate::api::{SendMessageResult, ZaloApi};
use crate::error::ApiError;
use crate::messaging::{CallSpec, SendTextArgs, insert, mention_info, sent_result};
use crate::util::{conv_target, data_object, parse_i64, swift_json};

/// Thumbnail the official client gives a `.pdf` link.
const PDF_THUMB: &str = "https://stc-chat.zdn.vn/images/icons/file-types/icon-pdf.png";

/// What the server knows about a link: the card above the message box, sent with the message.
///
/// `Debug` is shape-only (ADR-008).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct LinkCard {
    /// The link as typed, with `https://` in front when it had no scheme.
    pub href: String,
    /// Site shown under the description.
    pub src: String,
    pub title: String,
    pub desc: String,
    pub thumb: String,
    /// The server's `media` object as JSON, empty when it sent none.
    pub media: String,
}

impl std::fmt::Debug for LinkCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkCard")
            .field("has_title", &!self.title.is_empty())
            .field("has_thumb", &!self.thumb.is_empty())
            .field("has_media", &!self.media.is_empty())
            .finish()
    }
}

impl LinkCard {
    fn media_object(&self) -> Option<Map<String, Value>> {
        match olaz_json::parse_any(self.media.as_bytes()) {
            Some(Value::Object(m)) => Some(m),
            _ => None,
        }
    }

    /// Official `media.type`, 0 when there is none.
    #[must_use]
    pub fn media_type(&self) -> i64 {
        self.media_object()
            .and_then(|m| int64(m.get("type")))
            .unwrap_or(0)
    }

    /// Official `prmE2EE`: `{...media, mediaTitle, src}` as JSON.
    #[must_use]
    pub fn e2ee_params(&self) -> String {
        let mut params = self.media_object().unwrap_or_default();
        params.insert("mediaTitle".to_owned(), Value::from(self.title.as_str()));
        params.insert("src".to_owned(), Value::from(self.src.as_str()));
        swift_json(&Value::Object(params))
    }
}

/// JS `encodeURI`, left out when the link already has an escape (official `isURIEncoded`).
fn encode_uri(link: &str) -> String {
    if olaz_crypto::percent_decode(link) != link {
        return link.to_owned();
    }
    let mut out = String::with_capacity(link.len());
    for b in link.bytes() {
        if b.is_ascii_alphanumeric() || b";,/?:@&=+$-_.!~*'()#".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Official server parser `transformResponse`: `None` when the page says too little for a card.
#[must_use]
pub fn parse_link_card(link: &str, resp: &Map<String, Value>) -> Option<LinkCard> {
    const DOCUMENT: &str = "3";
    const META_THUMB: &str = "2";
    const DOWNLOAD_ERROR: i64 = 2;
    let error = |key: &str| int64(resp.get("error_maps").and_then(|m| m.get(key)));
    if error(DOCUMENT) == Some(DOWNLOAD_ERROR) {
        return None;
    }
    let data = data_object(resp);
    let mut card = LinkCard {
        href: if link.contains("://") {
            link.to_owned()
        } else {
            format!("https://{link}")
        },
        src: string(data.get("src")),
        title: string(data.get("title")),
        desc: string(data.get("desc")),
        thumb: string(data.get("thumb")),
        media: match data.get("media") {
            Some(m @ Value::Object(_)) => swift_json(m),
            _ => String::new(),
        },
    };
    if link.ends_with(".pdf") {
        // shortcut: the official client also asks the site for the file size and shows it; add a HEAD request if missed.
        card.title = link.rsplit('/').next().unwrap_or(link).to_owned();
        card.desc = String::new();
        card.thumb = PDF_THUMB.to_owned();
        return Some(card);
    }
    if card.thumb.is_empty() && (card.title.is_empty() || card.desc.is_empty()) {
        return None;
    }
    if matches!(error(META_THUMB), Some(0..=2)) {
        card.thumb = String::new();
    }
    Some(card)
}

/// Official `sendLinkMessage`: cmd 11193 (group) and 11286 (1-1).
#[must_use]
pub fn build_send_link_request(
    card: &LinkCard,
    a: &SendTextArgs<'_>,
    client_id: i64,
    imei: &str,
) -> CallSpec {
    let (is_group, clean_id) = conv_target(a.conv_id);
    let title = if card.title.is_empty() {
        &card.href
    } else {
        &card.title
    };
    let media = if card.media.is_empty() {
        swift_json(&json!({
            "href": card.href, "src": card.src, "title": card.title, "desc": card.desc, "thumb": card.thumb,
        }))
    } else {
        card.media.clone()
    };
    let mut payload = json!({
        "msg": a.text,
        "href": card.href,
        "src": card.src,
        "title": title,
        "desc": card.desc,
        "language": "vi",
        "thumb": card.thumb,
        "type": card.media_type(),
        "media": media,
        "ttl": a.ttl,
        "clientId": client_id,
    });
    if let Some(tp) = a.text_properties.filter(|t| !t.is_empty()) {
        insert(&mut payload, "textProperties", Value::from(tp));
    }
    if a.urgency > 0 {
        insert(&mut payload, "metaData", json!({"urgency": a.urgency}));
    }
    let (service, path) = if is_group {
        insert(&mut payload, "grid", Value::from(clean_id));
        insert(&mut payload, "mentionInfo", mention_info(a.mentions));
        insert(&mut payload, "imei", Value::from(imei));
        ("group", "/api/group/sendlink")
    } else {
        insert(&mut payload, "toId", Value::from(clean_id));
        insert(&mut payload, "mentionInfo", Value::from(""));
        ("chat", "/api/message/link")
    };
    CallSpec {
        service: service.to_owned(),
        path: path.to_owned(),
        payload,
    }
}

impl<T: Transport> ZaloApi<T> {
    /// Official `getLinkInformation` (cmd 11285): `GET file /api/message/parselink {link, version: 1, imei}`.
    pub async fn fetch_link_card(&self, link: &str) -> Result<Option<LinkCard>, ApiError> {
        let resp = self
            .get(
                ApiRequest::new("file", "/api/message/parselink").payload(json!({
                    "link": encode_uri(link),
                    "version": 1,
                    "imei": self.imei(),
                })),
            )
            .await?;
        Ok(parse_link_card(link, &resp))
    }

    /// Sends `a.text` with its link card (quotes do not go with a card).
    pub async fn send_link(
        &self,
        card: &LinkCard,
        a: &SendTextArgs<'_>,
    ) -> Result<SendMessageResult, ApiError> {
        let client_id = parse_i64(a.cli_msg_id).unwrap_or_else(|| self.client().next_client_id());
        let spec = build_send_link_request(card, a, client_id, &self.imei());
        let resp = self
            .post(ApiRequest::new(spec.service, spec.path).payload(spec.payload))
            .await?;
        Ok(sent_result(&resp, client_id, self.now_ms()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn card_follows_the_official_rules() {
        let full = json!({"data": {
            "title": "T", "desc": "D", "src": "a.vn", "thumb": "https://cdn/t.jpg", "media": {"type": 3, "count": 0}
        }});
        let card = parse_link_card("a.vn/x", &resp(full.clone())).unwrap();
        assert_eq!(card.href, "https://a.vn/x");
        assert_eq!(card.media_type(), 3);
        let params: Value = serde_json::from_str(&card.e2ee_params()).unwrap();
        assert_eq!(
            params,
            json!({"type": 3, "count": 0, "mediaTitle": "T", "src": "a.vn"})
        );

        // A broken thumbnail is dropped, a page that could not be read gives no card.
        let mut broken = resp(full);
        broken.insert("error_maps".to_owned(), json!({"2": 1}));
        assert_eq!(parse_link_card("https://a.vn", &broken).unwrap().thumb, "");
        broken.insert("error_maps".to_owned(), json!({"3": 2}));
        assert_eq!(parse_link_card("https://a.vn", &broken), None);

        // Without a thumbnail, both title and description are needed.
        let title_only = resp(json!({"data": {"title": "T"}}));
        assert_eq!(parse_link_card("https://a.vn", &title_only), None);
        assert!(
            parse_link_card(
                "https://a.vn",
                &resp(json!({"data": {"title": "T", "desc": "D"}}))
            )
            .is_some()
        );
        let pdf = parse_link_card("https://a.vn/d/b.pdf", &resp(json!({"data": null}))).unwrap();
        assert_eq!(
            (pdf.title.as_str(), pdf.thumb.as_str()),
            ("b.pdf", PDF_THUMB)
        );
    }

    #[test]
    fn link_is_encoded_once() {
        assert_eq!(
            encode_uri("https://a.vn/đ?q=1&b=2#c"),
            "https://a.vn/%C4%91?q=1&b=2#c"
        );
        assert_eq!(encode_uri("https://a.vn/%C4%91"), "https://a.vn/%C4%91");
    }

    #[test]
    fn send_payloads_for_group_and_one_to_one() {
        let card = LinkCard {
            href: "https://a.vn".to_owned(),
            src: "a.vn".to_owned(),
            ..LinkCard::default()
        };
        let mentions = [olaz_wire::Mention {
            uid: "7007".to_owned(),
            pos: 0,
            len: 3,
            is_all: false,
        }];
        let mut args = SendTextArgs {
            conv_id: "g55",
            text: "@An a.vn",
            mentions: &mentions,
            urgency: 1,
            ttl: 5,
            ..SendTextArgs::default()
        };
        let group = build_send_link_request(&card, &args, 9, "im");
        assert_eq!(
            (group.service.as_str(), group.path.as_str()),
            ("group", "/api/group/sendlink")
        );
        let p = &group.payload;
        assert_eq!(p["grid"], "55");
        assert_eq!(p["msg"], "@An a.vn");
        assert_eq!(p["title"], "https://a.vn");
        assert_eq!(p["type"], 0);
        assert_eq!(p["ttl"], 5);
        assert_eq!(p["metaData"], json!({"urgency": 1}));
        let info: Value = serde_json::from_str(p["mentionInfo"].as_str().unwrap()).unwrap();
        assert_eq!(info[0]["uid"], "7007");
        let media: Value = serde_json::from_str(p["media"].as_str().unwrap()).unwrap();
        assert_eq!(media["href"], "https://a.vn");

        args.conv_id = "7007";
        args.mentions = &[];
        args.urgency = 0;
        let one = build_send_link_request(&card, &args, 9, "im");
        assert_eq!(
            (one.service.as_str(), one.path.as_str()),
            ("chat", "/api/message/link")
        );
        assert_eq!(one.payload["toId"], "7007");
        assert_eq!(one.payload["mentionInfo"], "");
        assert!(one.payload.get("metaData").is_none());
        assert!(one.payload.get("imei").is_none());
    }
}
