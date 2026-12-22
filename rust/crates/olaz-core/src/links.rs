//! Link card above the message box (official Zalo PC 26.11 `_checkInputLink`): which link of the draft gets a card,
//! and reading that card. Like `features.rs` (ADR-033) it holds no core state: Swift keeps the shown card.

use olaz_api::{LinkCard, ZaloApi};
use olaz_net::Transport;

/// Official `max_url_character`: a longer link gets no card.
const MAX_URL: usize = 500;

/// Official endings a bare domain is recognised by.
const POPULAR_TLDS: [&str; 14] = [
    "vn", "com", "net", "info", "io", "ai", "org", "uk", "in", "jp", "my", "edu", "me", "sg",
];

/// Official scheme list (`mapPrefix`), matched before `://`.
const SCHEMES: &str = "zalo aaa aaas about acap acct acr adiumxtra afp afs aim appdata apt attachment aw barion \
beshare bitcoin blob bolo browserext callto cap chrome chrome-extension cid coap coap+tcp coaps coaps+tcp \
com-eventbrite-attendee content crid cvs data dav dict dis dlna-playcontainer dlna-playsingle dns dntp dtn dvb \
ed2k example facetime fax feed feedready file filesystem finger fish ftp geo gg git gizmoproject go gopher graph \
gtalk h323 ham hcp http https hxxp hxxps hydrazone iax icap icon im imap info iotdisco ipn ipp ipps irc irc6 ircs \
iris iris.beep iris.lwz iris.xpc iris.xpcs isostore itms jabber jar jms keyparc lastfm ldap ldaps lvlt magnet \
mailserver mailto maps market message mid mms modem mongodb moz ms-access ms-browser-extension ms-drive-to \
ms-enrollment ms-excel ms-gamebarservices ms-getoffice ms-help ms-infopath ms-media-stream-id ms-officeapp \
ms-people ms-project ms-powerpoint ms-publisher ms-search-repair ms-secondary-screen-controller \
ms-secondary-screen-setup ms-settings ms-settings-airplanemode ms-settings-bluetooth ms-settings-camera \
ms-settings-cellular ms-settings-cloudstorage ms-settings-connectabledevices ms-settings-displays-topology \
ms-settings-emailandaccounts ms-settings-language ms-settings-location ms-settings-lock \
ms-settings-nfctransactions ms-settings-notifications ms-settings-power ms-settings-privacy ms-settings-proximity \
ms-settings-screenrotation ms-settings-wifi ms-settings-workplace ms-spd ms-sttoverlay ms-transit-to \
ms-virtualtouchpad ms-visio ms-walk-to ms-whiteboard ms-whiteboard-cmd ms-word msnim msrp msrps mtqp mumble \
mupdate mvn news nfs ni nih nntp notes ocf oid onenote onenote-cmd opaquelocktoken pack palm paparazzi pkcs11 \
platform pop pres prospero proxy pwid psyc qb query redis rediss reload res resource rmi rsync rtmfp rtmp rtsp \
rtsps rtspu secondlife service session sftp sgn shttp sieve sip sips skype smb sms smtp snews snmp soap.beep \
soap.beeps soldat spotify ssh steam stun stuns submit svn tag teamspeak tel teliaeid telnet tftp things \
thismessage tip tn3270 tool turn turns tv udp unreal urn ut2004 v-event vemmi ventrilo videotex vnc view-source \
wais webcal wpid ws wss wtai wyciwyg xcon xcon-userid xfire xmlrpc.beep xmlrpc.beeps xmpp xri ymsgr z39.50 \
z39.50r z39.50s";

/// No entry of [`SCHEMES`] is longer.
const MAX_SCHEME: usize = 32;

/// Official: a run of domain characters this long is not a domain.
const MAX_DOMAIN: usize = 65;

fn is_domain_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || ".-_".contains(c)
}

/// Official `_matchUrl`: up to a blank or a quote, without closing punctuation (and the bracket opened before it).
fn url_end(text: &[char], from: usize, open: Option<char>) -> usize {
    let mut end = from;
    while end < text.len() && !matches!(text[end], '\n' | '\r' | '\t' | ' ' | '"') {
        end += 1;
    }
    let close = match open {
        Some('(') => ')',
        Some('[') => ']',
        Some('{') => '}',
        Some('<') => '>',
        _ => '.',
    };
    while end > from && (matches!(text[end - 1], ',' | '.') || text[end - 1] == close) {
        end -= 1;
    }
    end
}

/// Official `_findUrl`: end of the link that starts at `at` (`separator`: next `://` at or after it).
fn link_end(
    text: &[char],
    at: usize,
    separator: Option<usize>,
    open: Option<char>,
) -> Option<usize> {
    let prefix = if text[at..].starts_with(&['w', 'w', 'w', '.']) {
        4
    } else {
        separator
            .filter(|s| (1..=MAX_SCHEME).contains(&(s - at)))
            .filter(|s| {
                let scheme: String = text[at..*s].iter().collect();
                SCHEMES.split(' ').any(|known| known == scheme)
            })
            .map_or(0, |s| s + 3 - at)
    };
    if prefix > 0 {
        let end = url_end(text, at + prefix, open);
        return (end > at + prefix).then_some(end);
    }
    let run = text[at..]
        .iter()
        .take(MAX_DOMAIN)
        .take_while(|c| is_domain_char(**c))
        .count();
    if run == MAX_DOMAIN {
        return None;
    }
    let domain: String = text[at..at + run].iter().collect();
    let popular = domain
        .rsplit_once('.')
        .is_some_and(|(head, tld)| !head.is_empty() && POPULAR_TLDS.contains(&tld));
    if !popular || domain.contains("..") {
        return None;
    }
    let end = url_end(text, at, open);
    (end > at).then_some(end)
}

/// Official `findFirstUrl(text, acceptAtEnd, includeEmail)`. While typing (`at_end` false) a link counts only once a
/// space or a new line follows it.
#[must_use]
pub fn first_url(text: &str, at_end: bool, include_email: bool) -> Option<String> {
    let raw: Vec<char> = text.chars().collect();
    if raw.len() < 4 {
        return None;
    }
    let lower: Vec<char> = raw.iter().map(char::to_ascii_lowercase).collect();
    let separator_from =
        |at: usize| (at..lower.len()).find(|i| lower[*i..].starts_with(&[':', '/', '/']));
    let mut separator = separator_from(0);
    let mut open = None;
    let mut at = 0;
    while at < raw.len() {
        match raw[at] {
            c @ ('(' | '[' | '{' | '<') => open = Some(c),
            ')' | ']' | '}' | '>' => open = None,
            _ => {}
        }
        if separator.is_some_and(|s| s < at) {
            separator = separator_from(at);
        }
        let Some(end) = link_end(&lower, at, separator, open) else {
            at += 1;
            continue;
        };
        if !at_end && !matches!(raw.get(end), Some(' ' | '\n')) {
            return None;
        }
        if !include_email && at > 0 && raw[at - 1] == '@' {
            at = end + 1;
            open = None;
            continue;
        }
        let url: String = raw[at..end].iter().collect();
        return (include_email || !url.contains('@')).then_some(url);
    }
    None
}

/// Official `isMultiURL`.
fn has_several_urls(text: &str) -> bool {
    first_url(text, true, false).is_some_and(|url| {
        text.split_once(url.as_str())
            .is_some_and(|(_, rest)| first_url(rest, true, false).is_some())
    })
}

/// What the card above the message box does after the draft changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkCheck {
    /// Nothing changes (also when the link's text was deleted: the card stays until it is closed or sent).
    Keep,
    /// The card goes away.
    Close,
    /// The card goes away and the same link may get one again (several links in the draft).
    CloseAndForget,
    /// Read the card of this link.
    Load(String),
}

/// Official `_controlPreviews` + `_checkInputLink`. `shown` is the link of the card on screen, `last` the link looked
/// up last in this draft: closing the card must not bring it back while the link stays the same.
#[must_use]
pub fn check_draft(
    text: &str,
    shown: Option<&str>,
    last: Option<&str>,
    quoting: bool,
    pasted: bool,
) -> LinkCheck {
    if quoting {
        return LinkCheck::Close;
    }
    let Some(url) = first_url(text, pasted || shown.is_some(), false) else {
        return LinkCheck::Keep;
    };
    if has_several_urls(text) {
        return LinkCheck::CloseAndForget;
    }
    if url.encode_utf16().count() > MAX_URL {
        return LinkCheck::Close;
    }
    let bare = |u: &str| u.split_once("://").map_or(u, |(_, rest)| rest).to_owned();
    if shown == Some(url.as_str()) || last.is_some_and(|l| bare(l) == bare(&url)) {
        return LinkCheck::Keep;
    }
    LinkCheck::Load(url)
}

/// Reads the card of `link`; the second value is a shape-only log line (ADR-008).
pub async fn load_link_card<T: Transport>(
    api: &ZaloApi<T>,
    link: &str,
) -> (Option<LinkCard>, Option<String>) {
    match api.fetch_link_card(link).await {
        Ok(Some(card)) => (Some(card), None),
        Ok(None) => (None, Some("linkcard: page has no preview".to_owned())),
        Err(e) => (
            None,
            Some(match e.session_error() {
                Some(s) => format!("linkcard: failed code={}", s.code),
                None => "linkcard: failed".to_owned(),
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Made-up drafts with the answers of the official code (Zalo PC 26.11) run in node: text, link while typing,
    /// link at the end of the text, several links.
    #[test]
    fn matches_official_detection() {
        let wrong: Vec<String> = include_str!("../tests/golden/link_detection.tsv")
            .lines()
            .filter_map(|line| {
                let cols: Vec<&str> = line.split('\t').collect();
                let text: String = serde_json::from_str(cols[0]).unwrap();
                let url = |c: &str| serde_json::from_str::<Option<String>>(c).unwrap();
                let got = (
                    first_url(&text, false, false),
                    first_url(&text, true, false),
                    has_several_urls(&text),
                );
                let want = (url(cols[1]), url(cols[2]), cols[3] == "1");
                (got != want).then(|| format!("{text:?}: got {got:?}, want {want:?}"))
            })
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn card_follows_the_draft() {
        let load = |u: &str| LinkCheck::Load(u.to_owned());
        let a = Some("https://a.vn");
        // While typing nothing is read before the link is finished; a paste is read at once.
        assert_eq!(
            check_draft("https://a.v", None, None, false, false),
            LinkCheck::Keep
        );
        assert_eq!(
            check_draft("https://a.vn", None, None, false, false),
            LinkCheck::Keep
        );
        assert_eq!(
            check_draft("https://a.vn ", None, None, false, false),
            load("https://a.vn")
        );
        assert_eq!(
            check_draft("https://a.vn", None, None, false, true),
            load("https://a.vn")
        );
        // Shown, or closed by hand: not read again. Another link is.
        assert_eq!(
            check_draft("https://a.vn nhé", a, a, false, false),
            LinkCheck::Keep
        );
        assert_eq!(
            check_draft("a.vn nhé", None, a, false, false),
            LinkCheck::Keep
        );
        assert_eq!(
            check_draft("https://b.vn nhé", a, a, false, false),
            load("https://b.vn")
        );
        // The text of the link was deleted: the card stays.
        assert_eq!(check_draft("nhé", a, a, false, false), LinkCheck::Keep);
        assert_eq!(
            check_draft("https://a.vn https://b.vn ", a, a, false, false),
            LinkCheck::CloseAndForget
        );
        assert_eq!(
            check_draft("https://a.vn ", a, a, true, false),
            LinkCheck::Close
        );
        let long = format!("https://a.vn/{} ", "x".repeat(MAX_URL));
        assert_eq!(check_draft(&long, a, a, false, false), LinkCheck::Close);
    }
}
