//! Bank card template (zinstant 11845, Zalo PC 26.12): the server draws one HTML page per account. Every bank has the
//! same layout and white text; the background image, the logo and the QR are the parts that differ, as `url(…)` in the
//! CSS rule of each element's generated class (`_z…_N`, renumbered between revisions, so looked up through the
//! element's own stable class).

/// What the card shows on PC. `caption` is the account holder when the sender gave one, else "Quét để chuyển khoản nhanh".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BankCardFace {
    pub bank_name: String,
    pub number: String,
    pub caption: String,
    /// Empty when the page has none.
    pub background: String,
    pub logo: String,
    pub qr: String,
}

/// Reads the card out of the template's HTML; `None` when the number or the QR is missing.
#[must_use]
pub fn parse_bank_card_html(html: &str) -> Option<BankCardFace> {
    let (head, body) = html.split_once("<body")?;
    let image = |class: &str| {
        let (generated, _) = element(body, class)?;
        let (_, rule) = head.split_once(&format!(".{generated} {{"))?;
        css_url(rule.split('}').next()?)
    };
    let text = |class: &str| element(body, class).map(|(_, text)| text);
    Some(BankCardFace {
        bank_name: text("normal_text").unwrap_or_default(),
        number: text("number_text").filter(|n| !n.is_empty())?,
        caption: text("pc_element").unwrap_or_default(),
        background: head
            .split_once("background: url(")
            .and_then(|(_, rest)| css_url(&format!("url({rest}")))
            .unwrap_or_default(),
        logo: image("bank_logo").unwrap_or_default(),
        qr: image("qr")?,
    })
}

/// The generated class and the leading text of the first element that has `class`.
fn element<'a>(body: &'a str, class: &str) -> Option<(&'a str, String)> {
    body.split("class=\"").skip(1).find_map(|rest| {
        let (classes, rest) = rest.split_once('"')?;
        classes.split_whitespace().find(|c| *c == class)?;
        let generated = classes
            .split_whitespace()
            .find(|c| c.starts_with("_z"))
            .unwrap_or_default();
        let text = rest.split_once('>')?.1.split('<').next()?.trim();
        let text = text
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&");
        Some((generated, text))
    })
}

/// The first `url(https://…)` of a CSS text.
fn css_url(css: &str) -> Option<String> {
    let (url, _) = css.split_once("url(")?.1.split_once(')')?;
    let url = url.trim_matches(['"', '\'', ' ']);
    url.starts_with("https://").then(|| url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of a real card (template 11845 revision 25) that are read, with a made-up account.
    fn card(caption: &str) -> String {
        r#"<!DOCTYPE html><html><head><style type="text/css">
._z8i6_2 { width: 100%; content: url(.); }
._z8i6_21--theme-dark { color: #fff; }
._z8i6_10 { padding: 12px; background: url(https://res-zalo.zadn.vn/a/970422_BG_1.png) center center / cover no-repeat; }
._z8i6_21 { width: 32px; content: url(https://res-zalo.zadn.vn/a/970422_LOGO_1.png); }
._z8i6_33 { content: url(https://group-qr.zdn.vn/d/1/220/abc/8/1); width: 100px; }
</style></head><body class="_z8i6_0">
<img class="_z8i6_2"><p id="bank_bin">970422</p>
<div class="card_wrapper _z8i6_10" id="vw_card">
<img class="bank_logo _z8i6_21" style="border-radius: 6px;">
<p class="normal_text _z8i6_29">Ngân hàng MB Bank</p>
<p class="number_text _z8i6_30">0123456789</p>
CAPTION
<img class="qr qr_pc _z8i6_33" style="border-radius: 3px;"></div></body></html>"#
            .replace("CAPTION", caption)
    }

    #[test]
    fn reads_the_card() {
        let face = parse_bank_card_html(&card(
            "<p class=\"normal_text pc_element html_data_i18n _z8i6_31\">\n  Quét để chuyển khoản nhanh\n  <i18n class=\"_z8i6_38\">Scan to transfer money</i18n></p>",
        ))
        .unwrap();
        assert_eq!(
            face,
            BankCardFace {
                bank_name: "Ngân hàng MB Bank".into(),
                number: "0123456789".into(),
                caption: "Quét để chuyển khoản nhanh".into(),
                background: "https://res-zalo.zadn.vn/a/970422_BG_1.png".into(),
                logo: "https://res-zalo.zadn.vn/a/970422_LOGO_1.png".into(),
                qr: "https://group-qr.zdn.vn/d/1/220/abc/8/1".into(),
            }
        );
    }

    #[test]
    fn holder_takes_the_caption_and_other_pages_are_refused() {
        let html = card("<p class=\"normal_text pc_element _z8i6_28\">NGUYEN VAN A</p>");
        assert_eq!(parse_bank_card_html(&html).unwrap().caption, "NGUYEN VAN A");
        assert_eq!(
            parse_bank_card_html(&html.replace("number_text", "x")),
            None
        );
        assert_eq!(parse_bank_card_html("<html><body>404</body></html>"), None);
    }
}
