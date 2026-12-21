//! Bank account detection in a sent text (official `BankParser`, Zalo PC 26.11 and 26.12
//! `main-dist/mainless-worker.js`): after a text is sent, a number next to a bank name is submitted to
//! `/api/transfer/card` and the server posts the bank card (with its QR) into the chat. Keyword matching + scoring, no
//! network; data in `bank_parser_data`. A step-by-step port, quirks included: a different answer here means a card
//! that Zalo PC would not post, or a missing one.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use icu_properties::props::{Diacritic, GeneralCategory, GeneralCategoryGroup};
use icu_properties::{CodePointMapData, CodePointSetData};

use crate::bank_parser_data::{BANKS, KEYWORDS, PATTERNS};

/// Official `min_bank_num` / `max_bank_num` / `max_non_label_offset_distance`.
const MIN_DIGITS: usize = 5;
const MAX_DIGITS: usize = 16;
const MAX_DISTANCE: usize = 15;
/// Real spaces between two words of a line that start a new sub-section.
const SUB_SECTION_SPACES: usize = 3;
/// A label touching one of these on both sides is not a label.
const LABEL_WRAP: &str = ":;/-?@#%^&*!~+_=\\[]{}<>|`$'\"";
/// A number between two of these is not an account number.
const NUMBER_WRAP: &str = "(/)?@#%^&*!~+_=\\[]{}<>|`$'\"";
const MONEY_BEFORE: [&str; 4] = ["so tien", "khoan tien", "khoang tien", "luong tien"];
/// Label classes, in the order they win: 2 phone, 3 ID card, 4 other number, 5 payment (generic word or bank).
const PHONE: usize = 2;
const PAYMENT: usize = 5;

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
    probability: f64,
}

impl Keyword {
    fn class(self) -> usize {
        usize::from(self.code).min(PAYMENT)
    }

    fn is_bank(self) -> bool {
        self.code >= 6
    }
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
                    probability: 1.0 / f64::from(num(3).max(1)),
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

struct Word {
    text: String,
    /// UTF-16 offsets in the split text, `end` exclusive.
    start: usize,
    end: usize,
}

/// Inclusive word indexes.
type Range = (usize, usize);

/// Official `preProcessText`.
struct Text {
    /// Trimmed and lower-cased, with its accents.
    original: Vec<u16>,
    /// The same without diacritics. Word offsets index it although they count an emoji as one unit where this holds
    /// two: after an emoji every lookup is one unit early, as in the official client.
    plain: Vec<u16>,
    words: Vec<Word>,
    /// Each line having words, with its parts split by wide gaps.
    sections: Vec<(Range, Vec<Range>)>,
}

impl Text {
    fn new(text: &str) -> Self {
        let original = text.trim().to_lowercase();
        let marks = CodePointSetData::new::<Diacritic>();
        let categories = CodePointMapData::<GeneralCategory>::new();
        let in_word = |c: char| {
            GeneralCategoryGroup::Letter
                .union(GeneralCategoryGroup::Number)
                .contains(categories.get(c))
        };
        let plain: String = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd()
            .normalize(&original)
            .chars()
            .filter(|&c| !marks.contains(c))
            .map(|c| {
                if matches!(c, 'đ' | 'ð' | '₫' | '\u{89}') {
                    'd'
                } else {
                    c
                }
            })
            .collect();
        let split: Vec<u16> = plain
            .chars()
            .map(|c| if in_word(c) || c == '\n' { c } else { ' ' })
            .collect::<String>()
            .encode_utf16()
            .collect();
        let plain: Vec<u16> = plain.encode_utf16().collect();

        let mut words: Vec<Word> = Vec::new();
        let mut sections: Vec<(Range, Vec<Range>)> = Vec::new();
        let mut new_line = true;
        let mut spaces = 0;
        for (at, &unit) in split.iter().enumerate() {
            // A letter outside the BMP is two surrogates, neither of them a letter.
            if let Some(c) = char::from_u32(u32::from(unit)).filter(|&c| in_word(c)) {
                match words.last_mut().filter(|w| w.end == at) {
                    Some(word) => word.text.push(c),
                    None => {
                        let w = words.len();
                        match sections.last_mut().filter(|_| !new_line) {
                            Some((_, parts)) if spaces >= SUB_SECTION_SPACES => parts.push((w, w)),
                            Some(_) => {}
                            None => sections.push(((w, w), vec![(w, w)])),
                        }
                        words.push(Word {
                            text: c.into(),
                            start: at,
                            end: at,
                        });
                        (new_line, spaces) = (false, 0);
                    }
                }
                let last = words.len() - 1;
                words[last].end = at + 1;
                if let Some((line, parts)) = sections.last_mut() {
                    line.1 = last;
                    if let Some(part) = parts.last_mut() {
                        part.1 = last;
                    }
                }
            } else {
                new_line |= unit == u16::from(b'\n');
                spaces += usize::from(plain[at] == u16::from(b' '));
            }
        }
        Self {
            original: original.encode_utf16().collect(),
            plain,
            words,
            sections,
        }
    }

    fn char_at(&self, at: Option<usize>) -> Option<char> {
        char::from_u32(u32::from(*self.plain.get(at?)?))
    }

    fn slice(&self, start: usize, end: usize) -> String {
        let end = end.min(self.plain.len());
        String::from_utf16_lossy(&self.plain[start.min(end)..end])
    }

    fn wrapped(&self, first: usize, last: usize, set: &str) -> bool {
        let inside = |at| self.char_at(at).is_some_and(|c| set.contains(c));
        inside(self.words[first].start.checked_sub(1)) && inside(Some(self.words[last].end))
    }

    /// Official `findBNAMatchList`: the longest keyword at each word.
    fn labels(&self) -> Vec<Item> {
        let t = tables();
        let mut out = Vec::new();
        let mut first = 0;
        while first < self.words.len() {
            let longest = (1..=t.max_words.min(self.words.len() - first))
                .rev()
                .find_map(|n| {
                    let phrase: Vec<&str> = self.words[first..first + n]
                        .iter()
                        .map(|w| w.text.as_str())
                        .collect();
                    Some((n, *t.keywords.get(phrase.join(" ").as_str())?))
                });
            let mut last = first;
            if let Some((n, keyword)) = longest {
                last = first + n - 1;
                // The official check looks around the first word only.
                if !self.wrapped(first, first, LABEL_WRAP) {
                    out.push(Item {
                        first,
                        last,
                        kind: Kind::Label(keyword),
                    });
                }
            }
            first = last + 1;
        }
        out
    }

    /// Official `findBNUMatchList`: runs of digit words that read as one number.
    fn numbers(&self) -> Vec<Item> {
        let mut out = Vec::new();
        let mut run: Option<Range> = None;
        for (w, word) in self.words.iter().enumerate() {
            if !is_digits(&word.text) {
                out.extend(run.take().and_then(|r| self.number(r)));
                continue;
            }
            run = match run {
                Some(r) if self.joins(self.words[r.1].end, word.start) => Some((r.0, w)),
                other => {
                    out.extend(other.and_then(|r| self.number(r)));
                    Some((w, w))
                }
            };
        }
        out.extend(run.and_then(|r| self.number(r)));
        out
    }

    fn joins(&self, end: usize, start: usize) -> bool {
        if start - end > 1 {
            let gap = self.slice(end, start);
            return gap.chars().all(|c| c == ' ' || c == '-') && gap.matches('-').count() <= 1;
        }
        self.char_at(Some(end))
            .is_some_and(|c| " ,.-\u{A0}\u{2007}\u{202F}".contains(c))
    }

    /// Official `checkValidAccountNumber`.
    fn number(&self, (first, last): Range) -> Option<Item> {
        let words = &self.words[first..=last];
        let digits: String = words.iter().map(|w| w.text.as_str()).collect();
        let span = self.slice(words[0].start, self.words[last].end);
        let badly_split = span.contains([',', '.', '-'])
            && (words.len() == 2 || words.iter().any(|w| w.text.len() < 3));
        let valid = (MIN_DIGITS..=MAX_DIGITS).contains(&digits.len())
            && !badly_split
            && !self.wrapped(first, last, NUMBER_WRAP)
            && !self.is_money(&span, first, last);
        valid.then_some(Item {
            first,
            last,
            kind: Kind::Number(digits),
        })
    }

    /// Official `isMoney`: `1.000.000`, a round amount, or a number with a currency after or "số tiền" before it.
    fn is_money(&self, span: &str, first: usize, last: usize) -> bool {
        let mut groups = span.split(['.', ',']);
        let head = groups.next().unwrap_or("");
        let rest: Vec<&str> = groups.collect();
        let grouped = !rest.is_empty()
            && is_digits(head)
            && head.len() <= 3
            && !head.starts_with('0')
            && rest.iter().all(|g| g.len() == 3 && is_digits(g));
        let lead = span.trim_end_matches('0');
        let round = is_digits(lead)
            && lead.len() <= 3
            && !lead.contains('0')
            && (3..=8).contains(&(span.len() - lead.len()));
        if grouped || round {
            return true;
        }
        let leading_digits = span.bytes().take_while(u8::is_ascii_digit).count();
        if leading_digits < 5 || span.starts_with('0') {
            return false;
        }
        let after = self
            .words
            .get(last + 1)
            .is_some_and(|w| match w.text.as_str() {
                "vnd" | "d" => true,
                "dong" => self.has_accented(w.start, "đồng"),
                "ti" => self.has_accented(w.start, "tỉ"),
                "ty" => self.has_accented(w.start, "tỷ"),
                _ => false,
            });
        after
            || first >= 2 && {
                let before = self.slice(self.words[first - 2].start, self.words[first - 1].end);
                MONEY_BEFORE.iter().any(|m| before.ends_with(m))
            }
    }

    /// Official `doubleCheckAccentWord`: the accented word near the same place of the original text.
    fn has_accented(&self, at: usize, accented: &str) -> bool {
        let word: Vec<u16> = accented.encode_utf16().collect();
        let slack = self.plain.len().abs_diff(self.original.len()).min(10);
        let from = at.saturating_sub(slack);
        let to = (at + word.len() + slack).min(self.original.len());
        from < to
            && self.original[from..to]
                .windows(word.len())
                .any(|w| w == word.as_slice())
    }
}

#[derive(Clone)]
enum Kind {
    Label(Keyword),
    Number(String),
}

/// A keyword or an account number, on words `first..=last`.
#[derive(Clone)]
struct Item {
    first: usize,
    last: usize,
    kind: Kind,
}

impl Item {
    fn label(&self) -> Option<Keyword> {
        match self.kind {
            Kind::Label(keyword) => Some(keyword),
            Kind::Number(_) => None,
        }
    }

    fn number(&self) -> Option<&str> {
        match &self.kind {
            Kind::Label(_) => None,
            Kind::Number(digits) => Some(digits),
        }
    }
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Official `checkIsPhoneNumber`, on digits.
fn is_phone(digits: &str) -> bool {
    let n = digits
        .strip_prefix("84")
        .map_or_else(|| digits.to_owned(), |rest| format!("0{rest}"));
    match n.len() {
        10 if n.starts_with('0') => true,
        11 if n.starts_with('0') => true,
        8..=10 => n.starts_with("1800") || n.starts_with("1900"),
        _ => false,
    }
}

/// Labels of a scope: per-class probability without a cap, as the official ranking uses it.
struct Stats {
    payment: f64,
    only_payment: bool,
    len: usize,
}

impl Stats {
    fn new(items: &[Item]) -> Self {
        let labels = || items.iter().filter_map(Item::label);
        let payment = labels()
            .filter(|l| l.class() == PAYMENT)
            .map(|l| l.probability)
            .sum::<f64>();
        Self {
            payment,
            only_payment: payment > 0.0 && labels().all(|l| l.class() == PAYMENT),
            len: items.len(),
        }
    }

    fn optimal(&self) -> bool {
        self.only_payment && self.payment >= 1.0
    }

    fn rank(&self, other: &Self) -> Ordering {
        self.only_payment
            .cmp(&other.only_payment)
            .then(other.payment.total_cmp(&self.payment))
            .then(self.len.cmp(&other.len))
    }
}

/// Official `findConstraints`: each number with the items at most `MAX_DISTANCE` plain words away. A number reached
/// from an earlier one belongs to it and gets no group of its own.
fn constraints(items: &[Item]) -> Vec<Vec<usize>> {
    let mut plain_before = Vec::with_capacity(items.len());
    let (mut plain, mut prev_end) = (0_isize, 0_isize);
    for item in items {
        plain += item.first.saturating_sub(1).cast_signed() - prev_end;
        prev_end = item.last.cast_signed();
        plain_before.push(plain);
    }
    let near = |a: usize, b: usize| plain_before[a].abs_diff(plain_before[b]) <= MAX_DISTANCE;
    let numbers: Vec<usize> = (0..items.len())
        .filter(|&i| items[i].number().is_some())
        .collect();
    let mut out = vec![Vec::new(); numbers.len()];
    let mut next = 0;
    while next < numbers.len() {
        let group = next;
        let mut center = numbers[group];
        next += 1;
        let mut from = center;
        while from > 0 && near(center, from - 1) {
            from -= 1;
        }
        let mut to = center;
        while to + 1 < items.len() && near(center, to + 1) {
            to += 1;
            if items[to].number().is_some() {
                center = to;
                next += 1;
            }
        }
        out[group] = (from..=to).collect();
    }
    out
}

/// Official `checkIsPaymentResultSafe`: whether a number that is not a phone number may ignore a phone label.
fn safe_beside_phone_label(items: &[Item], group: &[usize], center: usize) -> bool {
    let banks = group
        .iter()
        .filter(|&&i| items[i].label().is_some_and(Keyword::is_bank))
        .count();
    let others: Vec<&str> = group
        .iter()
        .filter(|&&i| i != center)
        .filter_map(|&i| items[i].number())
        .collect();
    banks < 2 && others.len() < 2 && !others.iter().any(|n| is_phone(n))
}

/// Official `resolveEntities`: the accounts of one scope, in order.
fn resolve(items: &[Item]) -> Vec<BankMatch> {
    let mut found = Vec::new();
    let mut groups: Vec<(Option<usize>, Vec<usize>)> = constraints(items)
        .into_iter()
        .zip((0..items.len()).filter(|&i| items[i].number().is_some()))
        .map(|(group, center)| (Some(center), group))
        .collect();
    let mut at = 0;
    while at < groups.len() {
        let (center, all) = groups[at].clone();
        at += 1;
        let Some(center) = center else { continue };
        // One item per label, the most probable; `cut` is where a second number joins labels.
        let mut group: Vec<usize> = Vec::new();
        let (mut numbers, mut labels, mut complex, mut cut) = (0, 0, false, 0);
        for i in all {
            if let Some(label) = items[i].label() {
                labels += 1;
                let same = group.iter_mut().find_map(|g| {
                    let seen = items[*g].label().filter(|l| l.code == label.code)?;
                    Some((g, seen))
                });
                match same {
                    Some((g, seen)) if label.probability > seen.probability => *g = i,
                    Some(_) => {}
                    None => group.push(i),
                }
            } else {
                numbers += 1;
                group.push(i);
            }
            complex |= numbers > 1 && labels > 0;
            if !complex {
                cut = group.len();
            }
        }
        let banks = group
            .iter()
            .filter(|&&i| items[i].label().is_some_and(Keyword::is_bank))
            .count();
        if complex {
            let key: Vec<String> = group
                .iter()
                .map(|&i| items[i].label().map_or(0, |l| l.group).to_string())
                .collect();
            if let Some(outputs) = tables().patterns.get(key.join(",").as_str()) {
                at -= 1;
                for (n, output) in outputs.iter().enumerate() {
                    let split: Vec<usize> = output.iter().map(|&k| group[k]).collect();
                    let number = split.iter().copied().find(|&i| items[i].number().is_some());
                    if at + n < groups.len() {
                        groups[at + n] = (number, split);
                    } else {
                        groups.push((number, split));
                    }
                }
                continue;
            }
        }
        if banks > 1 && (complex || numbers < 2) {
            continue;
        }
        found.extend(resolve_number(items, &group, cut, center));
    }
    found
}

/// The class whose labels add up to 0.5 first wins; a payment win gives the first bank label.
/// (The official side weights only differ for generic words, which are never a bank.)
fn resolve_number(items: &[Item], group: &[usize], cut: usize, center: usize) -> Option<BankMatch> {
    let number = items[center].number()?;
    let mut sums = [0.0_f64; PAYMENT + 1];
    let mut bank = None;
    for &i in &group[..cut] {
        let Some(label) = items[i].label() else {
            continue;
        };
        if label.class() == PHONE && !is_phone(number) {
            if !safe_beside_phone_label(items, group, center) {
                return None;
            }
            continue;
        }
        let sum = &mut sums[label.class()];
        *sum = (*sum + label.probability).min(1.0);
        if label.is_bank() {
            bank = bank.or(Some(label.code));
        }
    }
    if (PHONE..=PAYMENT).find(|&c| sums[c] >= 0.5)? != PAYMENT {
        return None;
    }
    let code = bank?;
    let &(_, bank_name, bin) = BANKS.iter().find(|b| b.0 == code)?;
    Some(BankMatch {
        bin,
        bank_name,
        number: number.to_owned(),
    })
}

/// Official `slideMatchedLabelResult`.
fn within(items: &[Item], (first, last): Range) -> Vec<Item> {
    items
        .iter()
        .take_while(|i| i.last <= last)
        .filter(|i| i.first >= first)
        .cloned()
        .collect()
}

/// Official `checkIsNotContainsAbandonedLabel`: the part stands alone (a bank with a number, or a labelled phone).
fn stands_alone(part: &[Item]) -> bool {
    let mut numbers = part.iter().filter_map(Item::number);
    let first = numbers.next();
    let has = |test: fn(Keyword) -> bool| part.iter().filter_map(Item::label).any(test);
    part.is_empty()
        || first.is_some() && has(Keyword::is_bank)
        || first.is_some_and(is_phone) && has(|l| l.class() == PHONE)
}

/// Accounts with the stats of the scope they came from.
type Found = Vec<(BankMatch, std::rc::Rc<Stats>)>;

fn resolve_into(out: &mut Found, items: &[Item]) -> bool {
    let stats = std::rc::Rc::new(Stats::new(items));
    let before = out.len();
    out.extend(resolve(items).into_iter().map(|m| (m, stats.clone())));
    out.len() > before
}

/// Official `runForSubSections`: the parts of a line, when each one stands alone.
fn resolve_parts(out: &mut Found, items: &[Item], parts: &[Range]) -> bool {
    let parts: Vec<Vec<Item>> = parts.iter().map(|&p| within(items, p)).collect();
    if parts.len() < 2 || !parts.iter().all(|p| stands_alone(p)) {
        return false;
    }
    let mut any = false;
    for part in parts.iter().filter(|p| p.len() > 1) {
        any |= resolve_into(out, part);
    }
    any
}

/// The account the official client would submit for this text (`parseInternal`, first result): line by line, stopping
/// at a line that only talks about payment, then the whole text.
#[must_use]
pub fn parse(text: &str) -> Option<BankMatch> {
    let text = Text::new(text);
    let numbers = text.numbers();
    let mut items = text.labels();
    if numbers.is_empty() || !items.iter().filter_map(Item::label).any(Keyword::is_bank) {
        return None;
    }
    items.extend(numbers);
    items.sort_by_key(|i| i.last);

    let mut found = Found::new();
    let mut optimal = false;
    if let [(_, parts)] = text.sections.as_slice() {
        optimal = resolve_parts(&mut found, &items, parts) && Stats::new(&items).optimal();
    } else {
        for (line, parts) in &text.sections {
            let line = within(&items, *line);
            if line.len() > 1
                && (resolve_into(&mut found, &line) || resolve_parts(&mut found, &line, parts))
                && Stats::new(&line).optimal()
            {
                optimal = true;
                break;
            }
        }
        if !optimal {
            found.sort_by(|a, b| a.1.rank(&b.1));
        }
    }
    if !optimal {
        resolve_into(&mut found, &items);
    }
    found.into_iter().next().map(|(m, _)| m)
}

/// Official `isMessageParsable` minus the type / E2EE checks: no link in the text (`findFirstUrl`: a scheme or `www.`
/// with something after it, or a bare domain under one of the client's own short list of endings).
#[must_use]
pub fn has_link(text: &str) -> bool {
    const TLDS: [&str; 14] = [
        "vn", "com", "net", "info", "io", "ai", "org", "uk", "in", "jp", "my", "edu", "me", "sg",
    ];
    let text = text.to_lowercase();
    let opens = |marker: &str| {
        text.match_indices(marker).any(|(at, _)| {
            let rest = text[at + marker.len()..]
                .split(|c: char| c.is_whitespace() || c == '"')
                .next()
                .unwrap_or("");
            // shortcut: any scheme name counts, the official list has 267; add it if an unknown one ever matters.
            !rest.trim_end_matches([',', '.']).is_empty()
                && (marker == "www." || text[..at].ends_with(|c: char| c.is_ascii_alphanumeric()))
        })
    };
    opens("www.")
        || opens("://")
        || text
            .split(|c: char| !(c.is_ascii_alphanumeric() || ".-_".contains(c)))
            .filter_map(|run| run.rsplit_once('.'))
            .any(|(head, tld)| TLDS.contains(&tld) && !head.is_empty() && !head.ends_with('.'))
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

    /// Made-up messages with the official parser's answer (Zalo PC 26.12.10, `BIN:number` or `-`), one per line.
    #[test]
    fn matches_official_corpus() {
        let wrong: Vec<String> = include_str!("../tests/golden/bank_parser.tsv")
            .lines()
            .filter_map(|line| {
                let (text, want) = line.rsplit_once('\t').unwrap();
                let text: String = serde_json::from_str(text).unwrap();
                let got = parse(&text).map_or("-".into(), |m| format!("{}:{}", m.bin, m.number));
                (got != want).then(|| format!("{text:?}: got {got}, want {want}"))
            })
            .collect();
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn links_and_mentions() {
        // Answers of the official `findFirstUrl` (Zalo PC 26.12.10).
        for link in [
            "xem https://x.y nhé",
            "vào zalo.me/abc",
            "1.vn",
            "user@gmail.com vcb 0123456789",
            "vietcombank.com.vn",
            "x.info?y=1",
            "ftp://a.b",
            "tên.vn 0123456789",
            "Cty ABC.JP 0123456789",
            "0123456789.vn",
            "www.x",
        ] {
            assert!(has_link(link), "{link}");
        }
        for plain in [
            "Vietcombank 0123456789",
            "chuyển 5.000.000 vcb",
            "vcb 0123456789 shop.store",
            "NGUYEN VAN A.MB",
            "mb.bank 0123456789",
            "stk:0123456789.vcb",
            "Tp.HCM vcb 0123456789",
            "ck.nhé vcb 0123456789",
            "abc.co,",
            "(shop.online)",
            "https:/x",
            "https://",
            "bit.ly/x",
            "a..vn",
            "vcb 0123456789 a.vn.",
            "vcb 0123456789 www.",
        ] {
            assert!(!has_link(plain), "{plain}");
        }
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
