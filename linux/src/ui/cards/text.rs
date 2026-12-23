//! The text of a bubble as Pango markup: styles, lists, links, mentions, emoticons.
//! The rules are the Mac's `RichText`, `SelectableMessageText` and `Emoticon`.

use gtk::{glib, pango, prelude::*};
use olaz_core::conversations::renaming_mentions;
use olaz_wire::{ChatMessage, UNKNOWN_NAME};

use super::seen::person;
use crate::ui::rows::Paint;
use crate::ui::style;

/// In a link's address: opens the profile of this person.
pub(super) const PERSON: &str = "olaz-person:";

#[derive(Clone, Default, PartialEq)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<String>,
    /// Font size in the points of the wire, where 14 is normal.
    size: Option<i64>,
    /// Which of the text's links this letter belongs to.
    link: Option<usize>,
    mention: bool,
    /// A mention of me or of everyone.
    calls_me: bool,
}

/// The text of a message, to read and to select.
pub(super) fn label(m: &ChatMessage, paint: &Paint) -> gtk::Label {
    let (mut me, mut named) = (String::new(), None);
    if let Some(ui) = paint.ui.upgrade().filter(|_| !m.mentions.is_empty()) {
        let model = ui.model.borrow();
        me = model.my_uid();
        // The name of today, not of the day it was written. Styles count the letters of what was sent.
        if m.text_styles.is_empty() {
            let name = |uid: &str| {
                let name = person(&model, uid).name;
                (uid != "-1" && !name.is_empty() && !["Bạn", UNKNOWN_NAME].contains(&name.as_str())).then_some(name)
            };
            let (text, mentions) = renaming_mentions(&m.text, &m.mentions, name);
            named = Some(ChatMessage { text, mentions, ..m.clone() });
        }
    }
    let m = named.as_ref().unwrap_or(m);
    let view = gtk::Label::builder()
        .use_markup(true)
        .label(markup(m, &me, paint.dark))
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .max_width_chars(58)
        .xalign(0.0)
        .selectable(true)
        .build();
    // Without a floor GTK lays the text out one letter per line to find the smallest width, ten times the cost of all
    // the rest of a row. Half the letters, so a short text gets no wider.
    view.set_width_chars(i32::try_from(m.text.chars().count() / 2).map_or(16, |n| n.min(16)));
    // A label that can be selected takes the keyboard focus on click and would steal it from the composer's Tab order.
    view.set_focusable(false);
    let ui = paint.ui.clone();
    view.connect_activate_link(move |_, url| {
        if let Some(ui) = ui.upgrade() {
            ui.open_link(url);
        }
        glib::Propagation::Stop
    });
    view
}

/// `me` is my own id: a mention of me stands out.
fn markup(m: &ChatMessage, me: &str, dark: bool) -> String {
    let mut text: Vec<(char, Look)> = m.text.chars().map(|c| (c, Look::default())).collect();
    let places = Places::of(&m.text);
    let mut lists = Vec::new();
    for style in &m.text_styles {
        let range = places.range(style.start, style.len);
        for token in style.st.split(',') {
            let each = |text: &mut Vec<(char, Look)>, set: &dyn Fn(&mut Look)| {
                text[range.clone()].iter_mut().for_each(|(_, look)| set(look));
            };
            match token.trim() {
                "b" => each(&mut text, &|l| l.bold = true),
                "i" => each(&mut text, &|l| l.italic = true),
                "u" => each(&mut text, &|l| l.underline = true),
                "s" => each(&mut text, &|l| l.strike = true),
                "lst_1" => lists.push((range.clone(), false)),
                "lst_2" => lists.push((range.clone(), true)),
                other => {
                    if let Some(hex) = other.strip_prefix("c_").filter(|h| is_color(h)) {
                        each(&mut text, &|l| l.color = Some(hex.to_owned()));
                    } else if let Some(size) = other.strip_prefix("f_").and_then(|n| n.parse::<i64>().ok()) {
                        each(&mut text, &|l| l.size = Some(size.clamp(11, 24)));
                    }
                }
            }
        }
    }
    let mut links = Vec::new();
    for mention in &m.mentions {
        let range = places.range(mention.pos, mention.len);
        // The server's offsets can be wrong.
        if text.get(range.start).is_none_or(|(c, _)| *c != '@') || range.is_empty() {
            continue;
        }
        let link = (!mention.is_all && !mention.uid.is_empty()).then(|| {
            links.push(format!("{PERSON}{}", mention.uid));
            links.len() - 1
        });
        for (_, look) in &mut text[range] {
            look.mention = true;
            look.calls_me = mention.is_all || mention.uid == me;
            look.link = link;
        }
    }
    let plain: Vec<char> = text.iter().map(|(c, _)| *c).collect();
    for (range, address) in web_links(&plain) {
        if text[range.clone()].iter().all(|(_, look)| !look.mention) {
            text[range].iter_mut().for_each(|(_, look)| look.link = Some(links.len()));
            links.push(address);
        }
    }
    // From the end, so the places before stay right.
    let mut changes: Vec<(std::ops::Range<usize>, String)> = emoticons(&plain)
        .into_iter()
        .filter(|(range, _)| text[range.clone()].iter().all(|(_, look)| look.link.is_none()))
        .map(|(range, emoji)| (range, emoji.to_owned()))
        .collect();
    changes.extend(list_marks(&plain, &lists).into_iter().map(|(at, mark)| (at..at, mark)));
    changes.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    for (range, new) in changes {
        let look = if range.is_empty() { Look::default() } else { text[range.start].1.clone() };
        text.splice(range, new.chars().map(|c| (c, look.clone())));
    }

    let color = style::link(m.is_mine, dark);
    let mut out = String::with_capacity(m.text.len() + 32);
    for run in text.chunk_by(|a, b| a.1 == b.1) {
        let letters: String = run.iter().map(|(c, _)| *c).collect();
        push_run(&mut out, &glib::markup_escape_text(&letters), &run[0].1, &links, color, m.is_mine);
    }
    out
}

fn push_run(out: &mut String, text: &str, look: &Look, links: &[String], color: &str, mine: bool) {
    let mut span = String::new();
    let mut add = |name: &str, value: &str| span.push_str(&format!(" {name}=\"{value}\""));
    match &look.color {
        _ if look.mention || look.link.is_some() => add("foreground", color),
        Some(hex) => add("foreground", &format!("#{hex}")),
        None => {}
    }
    if look.bold {
        add("weight", "700");
    } else if look.mention {
        add("weight", "600");
    }
    if look.italic {
        add("style", "italic");
    }
    if look.underline || (look.link.is_some() && !look.mention) {
        add("underline", "single");
    }
    if look.strike {
        add("strikethrough", "true");
    }
    if let Some(size) = look.size.filter(|s| *s != 14) {
        add("size", &format!("{}%", size * 100 / 14));
    }
    if look.calls_me {
        add("background", if mine { "#FFFFFF" } else { "#0068FF" });
        add("background_alpha", if mine { "22%" } else { "16%" });
    }
    let text = if span.is_empty() { text.to_owned() } else { format!("<span{span}>{text}</span>") };
    match look.link.and_then(|i| links.get(i)) {
        Some(address) => out.push_str(&format!("<a href=\"{}\">{text}</a>", glib::markup_escape_text(address))),
        None => out.push_str(&text),
    }
}

fn is_color(hex: &str) -> bool {
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// From the UTF-16 offsets of the wire to letters.
struct Places(Vec<i64>);

impl Places {
    fn of(text: &str) -> Self {
        let mut at = 0;
        Self(
            text.chars()
                .map(|c| {
                    let start = at;
                    at += i64::try_from(c.len_utf16()).unwrap_or(1);
                    start
                })
                .collect(),
        )
    }

    /// Always inside the text.
    fn range(&self, start: i64, len: i64) -> std::ops::Range<usize> {
        let place = |offset: i64| self.0.partition_point(|at| *at < offset);
        let start_at = place(start.max(0));
        start_at..place(start.saturating_add(len.max(0))).max(start_at)
    }
}

/// "• " or "1. " before every line a list style touches; a line without the style starts the count again.
fn list_marks(text: &[char], lists: &[(std::ops::Range<usize>, bool)]) -> Vec<(usize, String)> {
    let (mut out, mut start, mut number) = (Vec::new(), 0, 0);
    if lists.is_empty() {
        return out;
    }
    for line in text.split(|c| *c == '\n') {
        let end = start + line.len();
        let kind = lists.iter().find(|(r, _)| r.start < end && r.end > start).filter(|_| !line.is_empty());
        match kind {
            Some((_, true)) => {
                number += 1;
                out.push((start, format!("{number}. ")));
            }
            Some((_, false)) => {
                number = 0;
                out.push((start, "• ".to_owned()));
            }
            None => number = 0,
        }
        start = end + 1;
    }
    out
}

/// What may follow the last dot of an address written without `http`.
const DOMAINS: &[&str] = &[
    "vn", "com", "net", "org", "edu", "gov", "info", "biz", "io", "me", "co", "app", "dev", "ai", "tv", "xyz", "shop",
    "store", "online", "site", "link", "page", "cloud", "tech", "news", "blog", "live", "pro", "asia", "eu", "us",
    "uk", "jp", "kr", "cn", "tw", "hk", "sg", "th", "my", "id", "au", "ca", "de", "fr", "it", "es", "nl", "ru", "in",
    "gg",
];

/// Web and mail addresses in a text, also without `http://`. Phone numbers stay text, as on the Mac.
fn web_links(text: &[char]) -> Vec<(std::ops::Range<usize>, String)> {
    let mut out = Vec::new();
    let mut start = 0;
    for word in text.split(|c| c.is_whitespace()) {
        let from = start;
        start += word.len() + 1;
        if !word.contains(&'.') && !word.contains(&':') {
            continue;
        }
        let lower: String = word.iter().map(char::to_ascii_lowercase).collect();
        let scheme = ["https://", "http://"].iter().filter_map(|s| lower.find(s)).min();
        // `find` counts bytes.
        let skip = scheme
            .map_or_else(|| word.iter().take_while(|c| !c.is_alphanumeric()).count(), |at| lower[..at].chars().count());
        let mut end = word.len();
        while end > skip && ".,;:!?)]}>\"'”’…*".contains(word[end - 1]) {
            // "(…/a_(b))": a bracket that was opened inside belongs to the address.
            let opened = |open: char, close: char| {
                word[end - 1] == close
                    && word[skip..end].iter().filter(|c| **c == open).count()
                        >= word[skip..end].iter().filter(|c| **c == close).count()
            };
            if opened('(', ')') || opened('[', ']') {
                break;
            }
            end -= 1;
        }
        let address: String = word[skip..end].iter().collect();
        let found = if scheme.is_some() {
            address.split_once("://").is_some_and(|(_, rest)| !rest.is_empty()).then(|| address.clone())
        } else if word[..skip].contains(&'@') {
            None
        } else {
            bare(&address)
        };
        if let Some(found) = found {
            out.push((from + skip..from + end, found));
        }
    }
    out
}

fn bare(address: &str) -> Option<String> {
    let host_end = address.find(['/', '?', '#', ':']).unwrap_or(address.len());
    let (mail, host) = match address[..host_end].split_once('@') {
        Some((user, host)) if !user.is_empty() && host_end == address.len() => (true, host),
        Some(_) => return None,
        None => (false, &address[..host_end]),
    };
    let label = |l: &str| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let last = host.rsplit_once('.')?.1.to_ascii_lowercase();
    let known = DOMAINS.contains(&last.as_str()) || host.to_ascii_lowercase().starts_with("www.");
    (host.split('.').all(label) && known).then(|| format!("{}{address}", if mail { "mailto:" } else { "http://" }))
}

/// Shortcuts that stand alone, with the emoji Zalo shows for them. Same rules as the Mac's `Emoticon.matches`.
fn emoticons(text: &[char]) -> Vec<(std::ops::Range<usize>, &'static str)> {
    let mut found: Vec<(std::ops::Range<usize>, &'static str)> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        // All of them are ASCII and at most 11 long.
        let same = |key: &str| {
            key.len() <= text.len() - at && key.chars().zip(&text[at..]).all(|(a, b)| a == b.to_ascii_lowercase())
        };
        let hit = if "$&-/18:;>_bpx|".contains(text[at].to_ascii_lowercase()) {
            EMOTICONS.iter().filter(|(key, _)| same(key)).max_by_key(|(key, _)| key.len())
        } else {
            None
        };
        match hit {
            Some((key, emoji)) => {
                found.push((at..at + key.len(), emoji));
                at += key.len();
            }
            None => at += 1,
        }
    }
    let space = |i: usize| text.get(i).is_none_or(|c| *c == ' ' || *c == '\n');
    let alone = |i: usize| {
        let range = &found[i].0;
        (range.start == 0 || space(range.start - 1) || (i > 0 && found[i - 1].0.end == range.start))
            && (space(range.end) || found.get(i + 1).is_some_and(|next| next.0.start == range.end))
    };
    (0..found.len()).filter(|i| alone(*i)).map(|i| found[i].clone()).collect()
}

/// Shortcut in lower case, emoji.
#[rustfmt::skip]
const EMOTICONS: &[(&str, &str)] = &[
    (":d", "😁"), ("b-)", "😄"), (":')", "😂"), (":>", "🤣"), (":))", "😎"), (":-bye", "👋"),
    ("$-)", "🤑"), (":)", "🙂"), (":$", "😊"), (";p", "🤭"), ("/-showlove", "🤗"), (";-d", "😌"),
    (":b", "😍"), (":-*", "😘"), (":*", "😚"), (":3", "😊"), (":p", "😜"), (";g", "😋"),
    ("8-)", "😎"), (":;", "😎"), (";-)", "😉"), ("x-)", "😏"), (":v", "😮"), (";f", "🤔"),
    (";d", "🤔"), (":-l", "😒"), (":-<", "😑"), (":|", "😤"), (":l", "😓"), (":-r", "😣"),
    (";-x", "🤫"), (":handclap", "🙏"), (":-dig", "🤧"), (">-|", "😡"), (":(", "🙁"), (";o", "😕"),
    ("p-(", "🥺"), (":--|", "😢"), (":((", "😭"), ("8*", "🥹"), (";!", "😵"), (":!", "😳"),
    (":-((", "😭"), (":-h", "😡"), (";-s", "😠"), (":q", "😫"), (";8", "😫"), (";xx", "🔨"),
    (";-/", "🤕"), (";?", "😵‍💫"), (":o", "😮"), (";-a", "🤧"), ("8*)", "😳"), (":x", "🤐"),
    ("--b", "😓"), (":wipe", "😅"), ("&-(", "😥"), (":~", "😖"), (":-f", "😵"), (":t", "🤮"),
    ("|-)", "🥱"), (":-o", "🥱"), (":z", "😴"), (";-!", "😴"), ("/-beer", "🍺"), ("/-coffee", "☕"),
    ("/-rose", "🌹"), ("/-fade", "🥀"), ("/-bd", "🔪"), ("/-bome", "💣"), ("/-cake", "🎂"), ("/-heart", "❤️"),
    ("/-break", "💔"), ("/-shit", "💩"), ("/-li", "⚡"), ("/-strong", "👍"), ("/-weak", "👎"), ("/-ok", "👌"),
    ("/-v", "✌️"), ("/-thanks", "🙏"), ("/-punch", "✊"), ("/-share", "🤝"), ("_()_", "🙏"), ("/-no", "☝️"),
    ("/-bad", "✋"), ("/-loveu", "🤟"), ("/-flag", "🇻🇳"), (":-|", "🥵"), (":+", "😤"),
];

#[cfg(test)]
mod tests {
    use olaz_wire::{Mention, TextStyle};

    use super::*;
    use crate::demo::message;

    fn mention(pos: i64, len: i64) -> Mention {
        Mention { uid: "2".into(), pos, len, is_all: false }
    }

    fn style(start: i64, len: i64, st: &str) -> TextStyle {
        TextStyle { start, len, st: st.into() }
    }

    /// The text a reader sees; fails on markup Pango would refuse.
    fn read(markup: &str) -> String {
        let plain = markup.replace("<a href=", "<span font_features=").replace("</a>", "</span>");
        gtk::pango::parse_markup(&plain, '\0').expect(markup).1.into()
    }

    #[test]
    fn text_becomes_safe_markup() {
        let mut m = message("c", "1", ("2", "An"), 0, "a < b & <b>đậm</b>");
        assert_eq!(markup(&m, "1", false), "a &lt; b &amp; &lt;b&gt;đậm&lt;/b&gt;");
        m.text = "xem https://x.example/?a=1&b=\"2\". nhé".into();
        let out = markup(&m, "1", false);
        assert!(out.contains("<a href=\"https://x.example/?a=1&amp;b=&quot;2\">"), "{out}");
        assert_eq!(read(&out), m.text);
    }

    /// Offsets are UTF-16: the emoji counts two.
    #[test]
    fn mentions_use_utf16_offsets() {
        let mut m = message("c", "1", ("2", "An"), 0, "🎒 @Hà đi & @Lan");
        m.mentions = vec![mention(3, 3), mention(12, 4)];
        let out = markup(&m, "1", false);
        let link = |name: &str| {
            format!("<a href=\"olaz-person:2\"><span foreground=\"#0068FF\" weight=\"600\">{name}</span></a>")
        };
        assert_eq!(out, format!("🎒 {} đi &amp; {}", link("@Hà"), link("@Lan")));
        assert!(markup(&m, "2", false).contains("background="));
        // Ranges the server got wrong must not break the markup.
        m.mentions = vec![mention(-4, 2), mention(3, 900), mention(4, 1), mention(500, 3), mention(3, i64::MAX)];
        assert_eq!(read(&markup(&m, "1", false)), m.text);
    }

    #[test]
    fn styles_and_lists() {
        let mut m = message("c", "1", ("2", "An"), 0, "🎒 đậm\nmột\nhai\n\nba");
        m.text_styles = vec![
            style(3, 3, "b,i,c_db342e,f_18"),
            style(7, 11, "lst_2"),
            style(0, 2, "c_\"><b>"),
            style(90, 5, "b"),
            style(1, i64::MAX, "u"),
        ];
        let out = markup(&m, "1", false);
        assert!(
            out.contains("foreground=\"#db342e\" weight=\"700\" style=\"italic\" underline=\"single\" size=\"128%\"")
        );
        assert_eq!(read(&out), "🎒 đậm\n1. một\n2. hai\n\n1. ba");
    }

    #[test]
    fn addresses_in_a_text() {
        let of = |text: &str| -> Vec<String> {
            web_links(&text.chars().collect::<Vec<_>>()).into_iter().map(|(_, address)| address).collect()
        };
        assert_eq!(of("vào zalo.me/g/abc, hoặc (WWW.vi-du.xyz)."), ["http://zalo.me/g/abc", "http://WWW.vi-du.xyz"]);
        assert_eq!(of("gửi an.b@vi-du.com nhé"), ["mailto:an.b@vi-du.com"]);
        assert_eq!(of("đây:HTTPS://a.vn/x_(y) !"), ["HTTPS://a.vn/x_(y)"]);
        assert!(of("v1.2.3 10:30 xong.rồi file.pdf 0912.345.678 a..vn @b.com https://").is_empty());
    }

    #[test]
    fn emoticons_stand_alone() {
        let of = |text: &str| {
            let m = message("c", "1", ("2", "An"), 0, text);
            read(&markup(&m, "1", false))
        };
        assert_eq!(of("chào :) :D/-heart"), "chào 🙂 😁❤️");
        assert_eq!(of("10:30 a:) http://x.vn"), "10:30 a:) http://x.vn");
        assert_eq!(of(":-(("), "😭");
    }
}
