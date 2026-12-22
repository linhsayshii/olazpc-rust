//! What a search matches, shared by the index, the scan of one conversation (`olaz-store`) and the
//! messages in memory (`olaz-core`), so they cannot drift apart.
//!
//! - Query trim: Swift `String.trimmingCharacters(in: .whitespacesAndNewlines)` (Unicode whitespace
//!   + `U+200B` zero-width space).
//! - Words ([`search_words`], [`words_match`]): accents only count where the query has them.
//! - A query without any word (an emoji): Swift `lowercased().contains`, with full Unicode
//!   lowercase, NFC and combining-mark boundary checks.

use icu_normalizer::{ComposingNormalizer, DecomposingNormalizer};
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;
use olaz_wire::{ChatMessage, Kind};

/// Exact predicate matching Foundation's `CharacterSet.whitespacesAndNewlines` across all
/// Unicode scalar values (`char::is_whitespace()` + `U+200B` ZERO WIDTH SPACE).
#[inline]
#[must_use]
pub fn is_swift_whitespace_or_newline(c: char) -> bool {
    c.is_whitespace() || c == '\u{200B}'
}

/// Trims leading and trailing characters matching Swift's `.whitespacesAndNewlines`.
#[inline]
#[must_use]
pub fn trim_search_query(s: &str) -> &str {
    s.trim_matches(is_swift_whitespace_or_newline)
}

/// Shared search fold function: Unicode lowercase followed by NFC canonical composition.
///
/// Used by both `olaz-store` SQLite scalar functions (`olaz_fold`, `olaz_contains`) and
/// `olaz-core` in-memory search matching.
#[must_use]
pub fn fold_search_text(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let lower = s.to_lowercase();
    ComposingNormalizer::new_nfc()
        .normalize(&lower)
        .into_owned()
}

#[inline]
fn is_combining_mark(c: char) -> bool {
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(c),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// Returns `true` when `folded_haystack` (already produced by [`fold_search_text`]) contains
/// `folded_needle` (already produced by [`fold_search_text`]) on combining-mark boundaries,
/// matching Swift `String.lowercased().contains(...)`.
#[must_use]
pub fn folded_contains(folded_haystack: &str, folded_needle: &str) -> bool {
    if folded_needle.is_empty() || folded_needle.len() > folded_haystack.len() {
        return false;
    }
    if folded_haystack.is_ascii() && folded_needle.is_ascii() {
        return folded_haystack.contains(folded_needle);
    }
    let needle_starts_combining = folded_needle.chars().next().is_some_and(is_combining_mark);
    let mut offset = 0usize;
    while offset <= folded_haystack.len() - folded_needle.len() {
        let Some(rel) = folded_haystack[offset..].find(folded_needle) else {
            return false;
        };
        let pos = offset + rel;
        let end = pos + folded_needle.len();
        let start_ok = pos == 0 || !needle_starts_combining;
        let end_ok = end == folded_haystack.len()
            || !folded_haystack[end..]
                .chars()
                .next()
                .is_some_and(is_combining_mark);
        if start_ok && end_ok {
            return true;
        }
        let step = folded_haystack[pos..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        offset = pos + step;
    }
    false
}

/// Returns `true` when `haystack` matches pre-folded `folded_needle` (produced by
/// [`fold_search_text`]). Avoids heap allocation on the ASCII fast path.
#[must_use]
pub fn search_text_contains_folded(haystack: &str, folded_needle: &str) -> bool {
    if folded_needle.is_empty() {
        return false;
    }
    if haystack.is_ascii() && folded_needle.is_ascii() {
        let hay_bytes = haystack.as_bytes();
        let needle_bytes = folded_needle.as_bytes();
        if needle_bytes.len() > hay_bytes.len() {
            return false;
        }
        return hay_bytes
            .windows(needle_bytes.len())
            .any(|w| w.eq_ignore_ascii_case(needle_bytes));
    }
    let folded_hay = fold_search_text(haystack);
    folded_contains(&folded_hay, folded_needle)
}

/// One word of a message or a query, lowercase.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchWord {
    /// Without any accent (`duong` for `đường`): what the index holds.
    pub base: String,
    /// With the marks that make another letter (`đương`), decomposed.
    letters: String,
    /// The Vietnamese tone marks, apart: "hoà" and "hòa" are one word.
    tones: Vec<char>,
}

/// Splits `text` into [`SearchWord`]s at everything that is not a letter or a digit.
#[must_use]
pub fn search_words(text: &str) -> Vec<SearchWord> {
    let mut words = Vec::new();
    let mut word = SearchWord::default();
    let decomposed = DecomposingNormalizer::new_nfkd().normalize(text);
    for c in decomposed.chars().flat_map(char::to_lowercase) {
        if is_combining_mark(c) {
            if matches!(c, '\u{300}' | '\u{301}' | '\u{303}' | '\u{309}' | '\u{323}') {
                word.tones.push(c);
            } else if !word.base.is_empty() {
                word.letters.push(c);
            }
        } else if c.is_alphanumeric() {
            word.base.push(if c == 'đ' { 'd' } else { c });
            word.letters.push(c);
        } else {
            words.push(std::mem::take(&mut word));
        }
    }
    words.push(word);
    words.retain(|w| !w.base.is_empty());
    words
}

/// Every wanted word starts some word of `text`. One typed without accents matches any accents; in
/// one typed with accents the letters must be the same ("họp" is not "hộp") and so must the tone,
/// once typed ("việ" and "viê" both start "việt").
#[must_use]
pub fn words_match(text: &[SearchWord], wanted: &[SearchWord]) -> bool {
    wanted.iter().all(|q| {
        let plain = q.letters == q.base && q.tones.is_empty();
        text.iter().any(|w| {
            if plain {
                return w.base.starts_with(&q.base);
            }
            let rest = w.letters.strip_prefix(&q.letters);
            rest.is_some_and(|rest| !rest.starts_with(is_combining_mark))
                && q.tones.iter().all(|t| w.tones.contains(t))
        })
    })
}

/// What was typed in a search field, ready to be compared with messages.
#[derive(Debug, Clone)]
pub struct SearchQuery {
    /// Compared with [`words_match`].
    words: Vec<SearchWord>,
    /// The folded query, looked for as it is when it has no word in it (an emoji, "?!").
    symbols: String,
}

impl SearchQuery {
    /// `None` when `query` is blank.
    #[must_use]
    pub fn new(query: &str) -> Option<Self> {
        let trimmed = trim_search_query(query);
        (!trimmed.is_empty()).then(|| Self {
            words: search_words(trimmed),
            symbols: fold_search_text(trimmed),
        })
    }

    /// Whether a message whose [`message_search_fields`], joined by spaces, are `text` is found.
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        if self.words.is_empty() {
            return search_text_contains_folded(text, &self.symbols);
        }
        words_match(&search_words(text), &self.words)
    }
}

/// The part of `fields` to show for a match of `query`, cut into pieces that say whether they are a
/// matched word: the field with the most wanted words, on one line, from shortly before its first
/// match. Empty when no field has a match.
#[must_use]
pub fn search_snippet(fields: &[&str], query: &str) -> Vec<(String, bool)> {
    const LEAD: usize = 24;
    const LONGEST: usize = 240;
    let wanted = search_words(query);
    let hits = |text: &str| {
        let words = search_words(text);
        let wanted = wanted.iter();
        wanted
            .filter(|q| words_match(&words, std::slice::from_ref(q)))
            .count()
    };
    // `rev`: `max_by_key` keeps the last of equals, and the first field is the message's own text.
    let Some(field) = fields.iter().rev().max_by_key(|f| hits(f)) else {
        return Vec::new();
    };
    let line = field.split_whitespace().collect::<Vec<_>>().join(" ");
    let in_word = |c: char| c.is_alphanumeric() || is_combining_mark(c);
    let mut parts: Vec<(String, bool)> = Vec::new();
    for piece in line.split_inclusive(|c| !in_word(c)) {
        let word = piece.trim_end_matches(|c| !in_word(c));
        let matched = hits(word) > 0;
        for (text, matched) in [(word, matched), (&piece[word.len()..], false)] {
            match parts.last_mut() {
                Some(last) if last.1 == matched => last.0.push_str(text),
                _ if text.is_empty() => {}
                _ => parts.push((text.to_owned(), matched)),
            }
        }
    }
    if !parts.iter().any(|p| p.1) {
        return Vec::new();
    }
    if let Some((lead, false)) = parts.first_mut()
        && let Some((cut, _)) = lead.char_indices().rev().nth(LEAD)
    {
        let kept = lead[cut..].split_once(' ').map_or("", |(_, rest)| rest);
        *lead = format!("…{kept}");
    }
    let mut left = LONGEST;
    parts.retain_mut(|(text, _)| {
        if let Some((end, _)) = text.char_indices().nth(left) {
            text.truncate(end);
        }
        left -= text.chars().count();
        !text.is_empty()
    });
    parts
}

/// The texts a message can be found by; `None` for messages search skips (recalled, still
/// encrypted).
#[must_use]
pub fn message_search_fields(message: &ChatMessage) -> Option<Vec<&str>> {
    let mut fields = vec![message.text.as_str()];
    match &message.kind {
        Kind::Recalled => return None,
        Kind::Placeholder { .. } if message.is_e2ee => return None,
        Kind::File { name, .. } => fields.push(name),
        Kind::Link {
            title, description, ..
        } => fields.extend([title.as_str(), description]),
        Kind::ContactCard(card) => fields.push(&card.name),
        Kind::Location(info) => fields.extend([info.title.as_str(), &info.address]),
        Kind::Call { title, detail, .. } => fields.extend([title.as_str(), detail]),
        Kind::Ecard(card) => {
            fields.extend([card.title.as_str(), &card.description, &card.reminder_title]);
        }
        Kind::OaMessage(parts) => {
            for part in parts {
                fields.extend([part.title.as_str(), &part.description]);
            }
        }
        Kind::Poll(poll) => fields.extend([poll.question.as_str(), &poll.header]),
        Kind::StickerSet { title, .. } => fields.push(title),
        Kind::Zinstant { title, text, .. } => fields.extend([title.as_str(), text]),
        Kind::Notice { text, .. } => fields.push(text),
        Kind::Text
        | Kind::Photo { .. }
        | Kind::Sticker { .. }
        | Kind::Gif { .. }
        | Kind::Video { .. }
        | Kind::Voice { .. }
        | Kind::BankCard { .. }
        | Kind::Placeholder { .. }
        | Kind::System
        | Kind::Unsupported { .. } => {}
    }
    Some(fields)
}
