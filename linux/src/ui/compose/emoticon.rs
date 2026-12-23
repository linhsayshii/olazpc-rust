//! Text emoticons (`:)`, `/-heart`) shown as emoji. Table and rules of the Mac's `Emoticon`, which are Zalo PC's:
//! case does not matter, the longest wins, and it must stand alone, so `10:30` and `http://` stay. Only what is shown
//! changes, never the stored or sent text.

use std::collections::BTreeSet;
use std::sync::LazyLock;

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
pub fn matches(chars: &[char]) -> Vec<(std::ops::Range<usize>, &'static str)> {
    // Every chat text comes by here, and few letters start an emoticon.
    static STARTS: LazyLock<BTreeSet<char>> =
        LazyLock::new(|| TABLE.iter().filter_map(|(key, _)| key.chars().next()).collect());
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if !STARTS.contains(&chars[at].to_ascii_lowercase()) {
            at += 1;
            continue;
        }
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
    for (range, emoji) in matches(&text.chars().collect::<Vec<_>>()) {
        out.extend(chars.by_ref().take(range.start - at));
        out.push_str(emoji);
        chars.by_ref().take(range.len()).for_each(drop);
        at = range.end;
    }
    out.extend(chars);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
