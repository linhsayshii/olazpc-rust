//! Splits a CDN link into what goes over the wire and the cipher carried in it (Swift `ZaloMediaURL.parse`).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use percent_encoding::percent_decode_str;
use url::Url;

use crate::secure::{Algorithm, SecureChoice, SecureSpec};

/// Query keys that only the client reads.
const CLIENT_KEYS: [&str; 4] = ["jxlstatus", "e2esession", "version", "cloudkeyversion"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaLink {
    /// The https link to request, without the client-only query keys.
    pub url: String,
    /// `Invalid` when the link says it is encrypted but its key is unusable: never show those bytes.
    pub secure: SecureChoice,
    /// The `/jpg/` copy the server keeps of an unencrypted JPEG XL photo.
    pub jpg_twin: Option<String>,
}

impl MediaLink {
    #[must_use]
    pub fn parse(link: &str) -> Option<Self> {
        // Some links carry a second `?` (`….jxl?jxlstatus=1?e2esession=…`).
        let query = link.split_once('?').map_or("", |(_, tail)| tail);
        let query = query.split('#').next().unwrap_or_default();
        let param = |name: &str| {
            let mut all = query.split(['&', '?']).filter_map(|kv| {
                let (key, value) = kv.split_once('=').unwrap_or((kv, ""));
                (key == name).then_some(value)
            });
            all.next_back()
        };
        let secure = param("e2esession").map_or(SecureChoice::None, |session| {
            session_cipher(session, param("version").unwrap_or_default())
        });

        let base = link.split("?e2esession").next().unwrap_or(link);
        let mut url = Url::parse(base).ok()?;
        if url.scheme() == "http" {
            url.set_scheme("https").ok()?;
        }
        if url.scheme() != "https" || url.host_str().is_none_or(str::is_empty) {
            return None;
        }
        let kept: Vec<&str> = url
            .query()
            .unwrap_or_default()
            .split('&')
            .filter(|kv| {
                let key = kv.split('=').next().unwrap_or_default();
                !kv.is_empty() && !CLIENT_KEYS.contains(&key.to_ascii_lowercase().as_str())
            })
            .collect();
        let kept = (!kept.is_empty()).then(|| kept.join("&"));
        url.set_query(kept.as_deref());

        let jxl = url.path().to_ascii_lowercase().ends_with(".jxl");
        let mut jpg_twin = None;
        if secure == SecureChoice::None && (jxl || param("jxlstatus") == Some("1")) {
            let mut path = url.path().replace("/jxl/", "/jpg/");
            if jxl {
                path.truncate(path.len() - 4);
                path.push_str(".jpg");
            }
            if path != url.path() {
                let mut twin = url.clone();
                twin.set_path(&path);
                jpg_twin = Some(twin.into());
            }
        }
        Some(Self {
            url: url.into(),
            secure,
            jpg_twin,
        })
    }
}

/// The text form of an `e2esession` token.
#[must_use]
pub fn session_text(token: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(token)
}

/// 60 bytes: one AES-256-GCM stream, `key(32) iv(12) tag(16)`. 48 bytes: AES-256-CTR in 4096-byte blocks, `key(32) iv(16)`.
fn session_cipher(session: &str, version: &str) -> SecureChoice {
    let text = percent_decode_str(session).decode_utf8_lossy();
    let text: String = text
        .chars()
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    let Ok(raw) = STANDARD_NO_PAD.decode(text) else {
        return SecureChoice::Invalid;
    };
    let spec = |algorithm, iv: &[u8], tag: Option<&[u8]>, block| {
        SecureChoice::Stream(SecureSpec {
            algorithm,
            key: raw.get(..32).unwrap_or_default().to_vec(),
            iv: iv.to_vec(),
            tag: tag.map(<[u8]>::to_vec),
            block,
            block_size: 4096,
        })
    };
    match (version, raw.len()) {
        (_, 48) => spec(
            Algorithm::Ctr,
            raw.get(32..).unwrap_or_default(),
            None,
            true,
        ),
        ("" | "1", 60) => spec(
            Algorithm::Gcm,
            raw.get(32..44).unwrap_or_default(),
            raw.get(44..),
            false,
        ),
        _ => SecureChoice::Invalid,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use base64::engine::general_purpose::STANDARD;

    #[test]
    fn the_key_in_the_link_opens_the_file_and_never_leaves() {
        let (cipher, token) = crate::encrypt_e2ee_file(b"noi dung", &[251; 32], &[9; 12]).unwrap();
        let token = STANDARD.encode(token);
        for link in [
            format!("https://f.dlfl.vn/dead?e2esession={token}"),
            format!(
                "https://f.dlfl.vn/dead?e2esession={}",
                token.replace('+', "%2B").replace('/', "_")
            ),
        ] {
            let link = MediaLink::parse(&link).unwrap();
            assert_eq!(link.url, "https://f.dlfl.vn/dead");
            assert_eq!(link.jpg_twin, None);
            let SecureChoice::Stream(spec) = link.secure else {
                panic!("no cipher")
            };
            assert_eq!(spec.decrypt(&cipher).unwrap(), b"noi dung");
        }
    }

    #[test]
    fn a_second_question_mark_and_a_block_cipher() {
        let token = STANDARD.encode([7_u8; 48]);
        let link = format!("http://p.zdn.vn/jxl/1/a.jxl?jxlstatus=1?e2esession={token}&version=2");
        let link = MediaLink::parse(&link).unwrap();
        assert_eq!(link.url, "https://p.zdn.vn/jxl/1/a.jxl");
        assert_eq!(link.jpg_twin, None);
        assert!(matches!(link.secure, SecureChoice::Stream(s)
            if s.algorithm == Algorithm::Ctr && s.block && s.iv.len() == 16));
    }

    #[test]
    fn plain_links_keep_their_query_and_find_the_jpeg() {
        let link = MediaLink::parse("https://p.zdn.vn/jxl/1/a.jxl?k=1&jxlstatus=1").unwrap();
        assert_eq!(link.url, "https://p.zdn.vn/jxl/1/a.jxl?k=1");
        assert_eq!(link.secure, SecureChoice::None);
        assert_eq!(
            link.jpg_twin.as_deref(),
            Some("https://p.zdn.vn/jpg/1/a.jpg?k=1")
        );
        assert_eq!(
            MediaLink::parse("https://p.zdn.vn/jpg/a.jpg")
                .unwrap()
                .jpg_twin,
            None
        );
    }

    #[test]
    fn a_damaged_key_is_never_taken_for_no_key() {
        for session in ["", "abc", "%%%", &STANDARD.encode([1_u8; 32])] {
            let link = MediaLink::parse(&format!("https://h/a?e2esession={session}")).unwrap();
            assert_eq!(link.secure, SecureChoice::Invalid, "{session}");
        }
        assert_eq!(MediaLink::parse("file:///etc/passwd"), None);
    }
}
