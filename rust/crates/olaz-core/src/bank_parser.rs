//! Bank account detection in a sent text (official `BankParser`, Zalo PC 26.11 `main-dist/mainless-worker.js`):
//! after a text is sent, a number next to a bank name is submitted to `/api/transfer/card` and the server posts the
//! bank card (with its QR) into the chat. Keyword trie + scoring, no network; data in `bank_parser_data`.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::bank_parser_data::{BANKS, KEYWORDS, PATTERNS};

/// Official `min_bank_num` / `max_bank_num` / `max_non_label_offset_distance`.
const MIN_DIGITS: usize = 5;
const MAX_DIGITS: usize = 16;
const MAX_DISTANCE: usize = 15;
/// A label touching one of these on both sides is not a label.
const LABEL_WRAP: &str = ":;/-?@#%^&*!~+_=\\[]{}<>|`$'\"";
/// A number between two of these is not an account number.
const NUMBER_WRAP: &str = "(/)?@#%^&*!~+_=\\[]{}<>|`$'\"";
const MONEY_AFTER: [&str; 5] = ["vnd", "d", "dong", "ti", "ty"];
const MONEY_BEFORE: [&str; 4] = ["so tien", "khoan tien", "khoang tien", "luong tien"];

/// One detected account: the first one is what the official client submits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankMatch {
    pub bin: i64,
    pub bank_name: &'static str,
    pub number: String,
}

#[derive(Clone, Copy)]
struct Keyword {
    code: u8,
    group: u8,
    m: u8,
}

struct Tables {
    keywords: HashMap<&'static str, Keyword>,
    max_words: usize,
    patterns: HashMap<&'static str, Vec<Vec<usize>>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut keywords = HashMap::new();
        for entry in KEYWORDS.split(';') {
            let f: Vec<&str> = entry.split('|').collect();
            let num = |i: usize| f[i].parse::<u8>().unwrap_or(0);
            keywords.insert(
                f[0],
                Keyword {
                    code: num(1),
                    group: num(2),
                    m: num(3).max(1),
                },
            );
        }
        let max_words = keywords
            .keys()
            .map(|k| k.split(' ').count())
            .max()
            .unwrap_or(1);
        let mut patterns = HashMap::new();
        for entry in PATTERNS.split(';') {
            let f: Vec<&str> = entry.split('|').collect();
            let outputs = f[2]
                .split(' ')
                .map(|o| o.split(',').filter_map(|i| i.parse().ok()).collect())
                .collect();
            patterns.insert(f[1], outputs);
        }
        Tables {
            keywords,
            max_words,
            patterns,
        }
    })
}

/// A folded word (lower-case, no diacritics, letters and digits only) and its byte range in the text.
struct Word {
    text: String,
    start: usize,
    end: usize,
    line: usize,
}

enum Tok {
    Word,
    Label { kw: Keyword },
    Num { digits: String },
}

impl Tok {
    fn group(&self) -> u8 {
        match self {
            Self::Label { kw } => kw.group,
            _ => 0,
        }
    }
}

fn class(code: u8) -> usize {
    usize::from(code.min(5))
}

fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut cur: Option<Word> = None;
    let mut line = 0;
    for (i, ch) in text.char_indices() {
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            if let Some(w) = cur.as_mut() {
                w.end = i + ch.len_utf8();
            }
            continue;
        }
        let folded = crate::messages::fold_contact_str(&ch.to_string()).to_lowercase();
        if !folded.is_empty() && folded.chars().all(char::is_alphanumeric) {
            let w = cur.get_or_insert_with(|| Word {
                text: String::new(),
                start: i,
                end: i,
                line,
            });
            w.text.push_str(&folded);
            w.end = i + ch.len_utf8();
        } else {
            out.extend(cur.take());
        }
        if ch == '\n' {
            line += 1;
        }
    }
    out.extend(cur);
    out
}

fn char_before(text: &str, at: usize) -> Option<char> {
    text[..at].chars().next_back()
}

fn char_after(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

fn wrapped(text: &str, start: usize, end: usize, set: &str) -> bool {
    let inside = |c: Option<char>| c.is_some_and(|c| set.contains(c));
    inside(char_before(text, start)) && inside(char_after(text, end))
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Official `checkIsPhoneNumber`, on digits.
fn is_phone(d: &str) -> bool {
    let n = d
        .strip_prefix("84")
        .map_or_else(|| d.to_owned(), |r| format!("0{r}"));
    (n.starts_with('0') && (n.len() == 10 || n.len() == 11))
        || ((n.starts_with("1800") || n.starts_with("1900")) && (8..=10).contains(&n.len()))
}

/// Official `isMoney`: `1.000.000`, round amounts, or a number followed by a currency / preceded by "số tiền".
fn is_money(span: &str, digits: &str, words: &[Word], first: usize, last: usize) -> bool {
    let grouped = {
        let mut parts = span.split(['.', ',']);
        let head = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        !rest.is_empty()
            && is_digits(head)
            && head.len() <= 3
            && !head.starts_with('0')
            && rest.iter().all(|p| p.len() == 3 && is_digits(p))
    };
    let round = {
        let lead = digits.trim_end_matches('0');
        let zeros = digits.len() - lead.len();
        (1..=3).contains(&lead.len()) && !lead.contains('0') && (3..=8).contains(&zeros)
    };
    if grouped || round {
        return true;
    }
    if digits.len() < 5 || digits.starts_with('0') {
        return false;
    }
    let after = words
        .get(last + 1)
        .is_some_and(|w| MONEY_AFTER.contains(&w.text.as_str()));
    let before = first >= 2 && {
        let two = format!("{} {}", words[first - 2].text, words[first - 1].text);
        MONEY_BEFORE.iter().any(|p| two.ends_with(p))
    };
    after || before
}

/// Official `checkValidAccountNumber`.
fn valid_number(text: &str, words: &[Word], first: usize, last: usize, digits: &str) -> bool {
    let (start, end) = (words[first].start, words[last].end);
    let span = &text[start..end];
    if !(MIN_DIGITS..=MAX_DIGITS).contains(&digits.len()) {
        return false;
    }
    if span.contains([',', '.', '-']) {
        let segments: Vec<&str> = span
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .collect();
        if segments.len() == 2 || segments.iter().any(|s| s.len() < 3) {
            return false;
        }
    }
    !wrapped(text, start, end, NUMBER_WRAP) && !is_money(span, digits, words, first, last)
}

fn tokens(text: &str, words: &[Word], range: std::ops::Range<usize>) -> Vec<Tok> {
    let t = tables();
    let mut out = Vec::new();
    let mut i = range.start;
    'outer: while i < range.end {
        for n in (1..=t.max_words.min(range.end - i)).rev() {
            let phrase = words[i..i + n]
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(kw) = t.keywords.get(phrase.as_str())
                && !wrapped(text, words[i].start, words[i + n - 1].end, LABEL_WRAP)
            {
                out.push(Tok::Label { kw: *kw });
                i += n;
                continue 'outer;
            }
        }
        if is_digits(&words[i].text) {
            let mut last = i;
            while last + 1 < range.end && is_digits(&words[last + 1].text) {
                let gap = &text[words[last].end..words[last + 1].start];
                if !gap.chars().all(|c| " ,.-".contains(c)) || gap.matches('-').count() > 1 {
                    break;
                }
                last += 1;
            }
            let digits: String = words[i..=last].iter().map(|w| w.text.as_str()).collect();
            if valid_number(text, words, i, last, &digits) {
                out.push(Tok::Num { digits });
            } else {
                out.extend((i..=last).map(|_| Tok::Word));
            }
            i = last + 1;
            continue;
        }
        out.push(Tok::Word);
        i += 1;
    }
    out
}

/// Entities (labels and numbers) around token `at`, up to `MAX_DISTANCE` plain words on each side.
fn window(toks: &[Tok], at: usize) -> Vec<usize> {
    let mut out = vec![at];
    let mut plain = 0;
    for i in (0..at).rev() {
        if matches!(toks[i], Tok::Word) {
            plain += 1;
            if plain > MAX_DISTANCE {
                break;
            }
        } else {
            out.insert(0, i);
        }
    }
    plain = 0;
    for (i, tok) in toks.iter().enumerate().skip(at + 1) {
        if matches!(tok, Tok::Word) {
            plain += 1;
            if plain > MAX_DISTANCE {
                break;
            }
        } else {
            out.push(i);
        }
    }
    out
}

fn distinct_banks(toks: &[Tok], w: &[usize]) -> usize {
    let mut codes: Vec<u8> = w
        .iter()
        .filter_map(|&i| match toks[i] {
            Tok::Label { kw } if kw.code >= 6 => Some(kw.code),
            _ => None,
        })
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes.len()
}

/// Official simple rule: per-class probabilities (capped at 1), first class of phone, ID, other, payment to reach
/// 0.5 wins; a payment win gives the bank label nearest the number.
fn simple(toks: &[Tok], w: &[usize], at: usize) -> Option<u8> {
    let Tok::Num { digits, .. } = &toks[at] else {
        return None;
    };
    let phone_like = is_phone(digits);
    let mut sums = [0.0_f64; 6];
    let (mut phone_label, mut generic_payment) = (false, false);
    for &i in w {
        let Tok::Label { kw } = toks[i] else { continue };
        let c = class(kw.code);
        phone_label |= c == 2;
        generic_payment |= kw.code == 5;
        if c == 2 && !phone_like {
            continue;
        }
        sums[c] = (sums[c] + 1.0 / f64::from(kw.m)).min(1.0);
    }
    if phone_label && !phone_like && !generic_payment {
        return None;
    }
    let winner = (2..=5).find(|&c| sums[c] >= 0.5 - 1e-9)?;
    if winner != 5 {
        return None;
    }
    w.iter()
        .filter_map(|&i| match toks[i] {
            Tok::Label { kw } if kw.code >= 6 => Some((i.abs_diff(at), kw.code)),
            _ => None,
        })
        .min_by_key(|(d, _)| *d)
        .map(|(_, code)| code)
}

fn resolve(toks: &[Tok], at: usize) -> Option<u8> {
    let w = window(toks, at);
    let numbers = w
        .iter()
        .filter(|&&i| matches!(toks[i], Tok::Num { .. }))
        .count();
    let (mut classes, mut generic): (Vec<usize>, Vec<u8>) = (Vec::new(), Vec::new());
    for &i in &w {
        if let Tok::Label { kw } = toks[i] {
            classes.push(class(kw.code));
            if [2, 3, 4, 5].contains(&kw.code) {
                generic.push(kw.code);
            }
        }
    }
    classes.sort_unstable();
    classes.dedup();
    generic.sort_unstable();
    generic.dedup();
    let complex = numbers >= 2 && (classes.len() > 1 || generic.len() >= 2);
    if complex {
        let key = w
            .iter()
            .map(|&i| toks[i].group().to_string())
            .collect::<Vec<_>>()
            .join(",");
        if let Some(outputs) = tables().patterns.get(key.as_str()) {
            let pos = w.iter().position(|&i| i == at)?;
            let sub: Vec<usize> = outputs
                .iter()
                .find(|o| o.contains(&pos))?
                .iter()
                .filter_map(|&k| w.get(k).copied())
                .collect();
            return simple(toks, &sub, at);
        }
        if distinct_banks(toks, &w) >= 2 {
            return None;
        }
    } else if numbers == 1 && distinct_banks(toks, &w) >= 2 {
        return None;
    }
    simple(toks, &w, at)
}

fn parse_range(text: &str, words: &[Word], range: std::ops::Range<usize>) -> Option<BankMatch> {
    let toks = tokens(text, words, range);
    let labels = || {
        toks.iter().filter_map(|t| {
            if let Tok::Label { kw } = t {
                Some(kw.code)
            } else {
                None
            }
        })
    };
    if !labels().any(|c| c >= 6) {
        return None;
    }
    toks.iter()
        .enumerate()
        .filter(|(_, t)| matches!(t, Tok::Num { .. }))
        .find_map(|(at, tok)| {
            let code = resolve(&toks, at)?;
            let Tok::Num { digits, .. } = tok else {
                return None;
            };
            let &(_, name, bin) = BANKS.iter().find(|b| b.0 == code)?;
            Some(BankMatch {
                bin,
                bank_name: name,
                number: digits.clone(),
            })
        })
}

/// The account the official client would submit for this text: each line, then each part of a line split by a
/// wide gap (3+ separators), then the whole text; the first scope with a result wins.
#[must_use]
pub fn parse(text: &str) -> Option<BankMatch> {
    let words = words(text);
    let mut scopes: Vec<std::ops::Range<usize>> = Vec::new();
    let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
    let mut parts: Vec<std::ops::Range<usize>> = Vec::new();
    let mut line_start = 0;
    let mut part_start = 0;
    for i in 1..=words.len() {
        let end = i == words.len();
        if end || words[i].line != words[i - 1].line {
            lines.push(line_start..i);
            parts.push(part_start..i);
            line_start = i;
            part_start = i;
        } else if text[words[i - 1].end..words[i].start].chars().count() >= 3 {
            parts.push(part_start..i);
            part_start = i;
        }
    }
    scopes.extend(lines.iter().cloned());
    scopes.extend(parts.into_iter().filter(|p| !lines.contains(p)));
    if lines.len() > 1 {
        scopes.push(0..words.len());
    }
    scopes
        .into_iter()
        .find_map(|r| parse_range(text, &words, r))
}

/// Official `isMessageParsable` minus the type / E2EE checks: no link in the text.
#[must_use]
pub fn has_link(text: &str) -> bool {
    const TLDS: [&str; 12] = [
        "com", "vn", "net", "org", "io", "me", "info", "biz", "co", "app", "dev", "xyz",
    ];
    text.split_whitespace().any(|w| {
        let w = w.to_lowercase();
        w.contains("://")
            || w.starts_with("www.")
            // shortcut: a known TLD after a dot with a letter before it; the official `findFirstUrl` linkifier knows more TLDs.
            || w.split('/').next().unwrap_or("").rsplit_once('.').is_some_and(|(head, tld)| {
                let tld = tld.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
                TLDS.contains(&tld) && head.chars().any(char::is_alphabetic)
            })
    })
}

/// Official `formatMessageContent`: the text without its @mentions (UTF-16 `pos` / `len`).
#[must_use]
pub fn without_mentions(text: &str, mentions: &[olaz_wire::Mention]) -> String {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut ranges: Vec<(usize, usize)> = mentions
        .iter()
        .filter_map(|m| Some((usize::try_from(m.pos).ok()?, usize::try_from(m.len).ok()?)))
        .filter(|(p, l)| p + l <= units.len())
        .collect();
    ranges.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
    for (p, l) in ranges {
        units.drain(p..p + l);
    }
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Option<(i64, String)> {
        parse(text).map(|m| (m.bin, m.number))
    }

    /// Outputs of the official parser (Zalo PC 26.11 `mainless-worker.js`) run in node on the same inputs.
    #[test]
    fn matches_official_parser() {
        let some = |bin: i64, n: &str| Some((bin, n.to_owned()));
        let cases: [(&str, Option<(i64, String)>); 19] = [
            ("Vietcombank 0123456789", some(970436, "0123456789")),
            ("0123456789 vietcombank", some(970436, "0123456789")),
            ("Vietcombank 0912345678", some(970436, "0912345678")),
            ("stk 0123456789 mb", some(970422, "0123456789")),
            (
                "STK: 1903 4567 8901 23 Techcombank Nguyen Van A",
                some(970407, "19034567890123"),
            ),
            (
                "so tk 190345678 tcb, sdt 0912345678",
                some(970407, "190345678"),
            ),
            ("Agribank\n12345", some(970405, "12345")),
            (
                "Chuyển khoản giúp mình nhé: ACB 12345678 NGUYEN VAN A",
                some(970416, "12345678"),
            ),
            ("vcb 0011004455667", some(970436, "0011004455667")),
            ("TK: 123456789 - Ngân hàng MB", some(970422, "123456789")),
            ("sdt 0912345678, stk 1234567 bidv", some(970418, "1234567")),
            ("BIDV 12 345", some(970418, "12345")),
            ("stk 0123456789", None),
            ("mb 0123456789", None),
            ("sdt 0912345678 vcb", None),
            ("chuyển 5.000.000 vcb", None),
            ("Số tài khoản Techcombank: 19036-7890-12", None),
            ("vietinbank 1234567890123456789", None),
            ("", None),
        ];
        for (text, want) in cases {
            assert_eq!(found(text), want, "{text}");
        }
    }

    #[test]
    fn links_and_mentions() {
        assert!(has_link("xem https://x.y nhé"));
        assert!(has_link("vào zalo.me/abc"));
        assert!(!has_link("Vietcombank 0123456789"));
        assert!(!has_link("chuyển 5.000.000 vcb"));
        let m = olaz_wire::Mention {
            uid: "1".into(),
            pos: 0,
            len: 5,
            is_all: false,
        };
        assert_eq!(
            without_mentions("@Anh vcb 0123456789", &[m]),
            "vcb 0123456789"
        );
    }
}
