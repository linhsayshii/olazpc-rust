//! Text emoticons (`:)`, `/-heart`) shown as emoji. Table and rules of the Mac's `Emoticon`, which are Zalo PC's:
//! case does not matter, the longest wins, and it must stand alone, so `10:30` and `http://` stay. Only what is shown
//! changes, never the stored or sent text.

use std::borrow::Cow;

use olaz_wire::ChatMessage;

const TABLE: &[(&str, &str)] = &[
    (":d", "😁"),
    ("b-)", "😄"),
    (":')", "😂"),
    (":>", "🤣"),
    (":))", "😎"),
    (":-bye", "👋"),
    ("$-)", "🤑"),
    (":)", "🙂"),
    (":$", "😊"),
    (";p", "🤭"),
    ("/-showlove", "🤗"),
    (";-d", "😌"),
    (":b", "😍"),
    (":-*", "😘"),
    (":*", "😚"),
    (":3", "😊"),
    (":p", "😜"),
    (";g", "😋"),
    ("8-)", "😎"),
    (":;", "😎"),
    (";-)", "😉"),
    ("x-)", "😏"),
    (":v", "😮"),
    (";f", "🤔"),
    (";d", "🤔"),
    (":-l", "😒"),
    (":-<", "😑"),
    (":|", "😤"),
    (":l", "😓"),
    (":-r", "😣"),
    (";-x", "🤫"),
    (":handclap", "🙏"),
    (":-dig", "🤧"),
    (">-|", "😡"),
    (":(", "🙁"),
    (";o", "😕"),
    ("p-(", "🥺"),
    (":--|", "😢"),
    (":((", "😭"),
    ("8*", "🥹"),
    (";!", "😵"),
    (":!", "😳"),
    (":-((", "😭"),
    (":-h", "😡"),
    (";-s", "😠"),
    (":q", "😫"),
    (";8", "😫"),
    (";xx", "🔨"),
    (";-/", "🤕"),
    (";?", "😵‍💫"),
    (":o", "😮"),
    (";-a", "🤧"),
    ("8*)", "😳"),
    (":x", "🤐"),
    ("--b", "😓"),
    (":wipe", "😅"),
    ("&-(", "😥"),
    (":~", "😖"),
    (":-f", "😵"),
    (":t", "🤮"),
    ("|-)", "🥱"),
    (":-o", "🥱"),
    (":z", "😴"),
    (";-!", "😴"),
    ("/-beer", "🍺"),
    ("/-coffee", "☕"),
    ("/-rose", "🌹"),
    ("/-fade", "🥀"),
    ("/-bd", "🔪"),
    ("/-bome", "💣"),
    ("/-cake", "🎂"),
    ("/-heart", "❤️"),
    ("/-break", "💔"),
    ("/-shit", "💩"),
    ("/-li", "⚡"),
    ("/-strong", "👍"),
    ("/-weak", "👎"),
    ("/-ok", "👌"),
    ("/-v", "✌️"),
    ("/-thanks", "🙏"),
    ("/-punch", "✊"),
    ("/-share", "🤝"),
    ("_()_", "🙏"),
    ("/-no", "☝️"),
    ("/-bad", "✋"),
    ("/-loveu", "🤟"),
    ("/-flag", "🇻🇳"),
    (":-|", "🥵"),
    (":+", "😤"),
];

/// Character ranges of the emoticons in `text` with their emoji.
pub fn matches(text: &str) -> Vec<(std::ops::Range<usize>, &'static str)> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let fits = |key: &str| {
            let mut here = chars[at..].iter();
            key.chars().all(|k| here.next().is_some_and(|c| c.to_ascii_lowercase() == k))
        };
        match TABLE.iter().filter(|(key, _)| fits(key)).max_by_key(|(key, _)| key.len()) {
            Some((key, emoji)) => {
                found.push((at..at + key.len(), *emoji));
                at += key.len();
            }
            None => at += 1,
        }
    }
    let space = |c: Option<&char>| c.is_none_or(|c| matches!(c, ' ' | '\n' | '\r'));
    let alone = |i: usize| {
        let (start, end) = (found[i].0.start, found[i].0.end);
        let before = start.checked_sub(1).map(|b| &chars[b]);
        (space(before) || (i > 0 && found[i - 1].0.end == start))
            && (space(chars.get(end)) || found.get(i + 1).is_some_and(|next| next.0.start == end))
    };
    (0..found.len()).filter(|i| alone(*i)).map(|i| found[i].clone()).collect()
}

pub fn replacing(text: &str) -> String {
    let (mut out, mut chars, mut at) = (String::new(), text.chars(), 0);
    for (range, emoji) in matches(text) {
        out.extend(chars.by_ref().take(range.start - at));
        out.push_str(emoji);
        chars.by_ref().take(range.len()).for_each(drop);
        at = range.end;
    }
    out.extend(chars);
    out
}

/// The message as it is shown, with its mentions and styles moved to where their words are now.
pub fn dressed(m: &ChatMessage) -> Cow<'_, ChatMessage> {
    let found = matches(&m.text);
    if found.is_empty() {
        return Cow::Borrowed(m);
    }
    let units = |s: &str| i64::try_from(s.encode_utf16().count()).unwrap_or(0);
    let before: Vec<i64> = std::iter::once(0)
        .chain(m.text.chars().scan(0, |at, c| {
            *at += i64::try_from(c.len_utf16()).unwrap_or(1);
            Some(*at)
        }))
        .collect();
    let moved = |at: i64| {
        let passed = found.iter().filter(|(range, _)| before[range.end] <= at);
        at + passed.map(|(range, emoji)| units(emoji) - i64::try_from(range.len()).unwrap_or(0)).sum::<i64>()
    };
    let mut out = m.clone();
    for x in &mut out.mentions {
        (x.pos, x.len) = (moved(x.pos), moved(x.pos + x.len) - moved(x.pos));
    }
    for x in &mut out.text_styles {
        (x.start, x.len) = (moved(x.start), moved(x.start + x.len) - moved(x.start));
    }
    out.text = replacing(&m.text);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use olaz_wire::Mention;

    use super::*;

    #[test]
    fn a_mention_stays_on_its_name() {
        let mut m = crate::demo::message("c", "1", ("2", "An"), 0, "🎒 :) @Hà :((");
        m.mentions = vec![Mention { uid: "2".into(), pos: 6, len: 3, is_all: false }];
        let shown = dressed(&m);
        assert_eq!(shown.text, "🎒 🙂 @Hà 😭");
        assert_eq!((shown.mentions[0].pos, shown.mentions[0].len), (6, 3));
        m.text = ":(( 🎒 @Hà".to_owned();
        m.mentions[0].pos = 7;
        assert_eq!(dressed(&m).mentions[0].pos, 6);
    }

    #[test]
    fn only_those_that_stand_alone() {
        for (text, shown) in [
            ("chào :)", "chào 🙂"),
            (":D :d", "😁 😁"),
            (":((", "😭"),
            (":):)", "🙂🙂"),
            ("/-heart nhé", "❤️ nhé"),
            ("10:30 http://x a:) <3", "10:30 http://x a:) <3"),
            ("Tiếng Việt 🎒 :z\nhết", "Tiếng Việt 🎒 😴\nhết"),
            ("", ""),
        ] {
            assert_eq!(replacing(text), shown, "{text}");
        }
    }
}
