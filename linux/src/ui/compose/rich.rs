//! Formatted text and mentions in the field, as text tags. On the wire they are ranges in UTF-16 units.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, pango};
use olaz_wire::{Mention, TextStyle};

use super::super::parts::column;
use super::super::{Ui, icon_button, style};

/// Every format of the bar, in the order the official client writes them (`normalizeFormat`). Tag names are these.
const TOKENS: [&str; 10] = ["b", "i", "u", "f_13", "f_18", "s", "c_db342e", "c_f27806", "c_f7b503", "c_15a85f"];
const COLORS: [(&str, &str); 4] =
    [("c_db342e", "Màu đỏ"), ("c_f27806", "Màu cam"), ("c_f7b503", "Màu vàng"), ("c_15a85f", "Màu xanh lá")];

/// A mention in the field. Its tag is its own, so two mentions side by side stay two.
pub struct Token {
    tag: gtk::TextTag,
    uid: String,
    label: String,
    is_all: bool,
}

/// What the field holds.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Content {
    pub text: String,
    pub styles: Vec<TextStyle>,
    pub mentions: Vec<Mention>,
}

impl Content {
    /// `other` after `self`, one line below when both have text.
    pub fn with(mut self, mut other: Self) -> Self {
        if self.text.is_empty() {
            return other;
        }
        if !other.text.is_empty() {
            self.text.push('\n');
            let shift = units(&self.text);
            other.styles.iter_mut().for_each(|s| s.start += shift);
            other.mentions.iter_mut().for_each(|m| m.pos += shift);
            self.text.push_str(&other.text);
            self.styles.append(&mut other.styles);
            self.mentions.append(&mut other.mentions);
        }
        self
    }
}

fn units(text: &str) -> i64 {
    i64::try_from(text.encode_utf16().count()).unwrap_or(0)
}

/// Neighbouring runs of one look become one range.
fn styles<'a>(runs: impl IntoIterator<Item = (&'a str, String)>) -> Vec<TextStyle> {
    let mut out: Vec<TextStyle> = Vec::new();
    let mut start = 0;
    for (text, st) in runs {
        let len = units(text);
        match out.last_mut().filter(|last| last.st == st && last.start + last.len == start) {
            Some(last) => last.len += len,
            None if st.is_empty() || len == 0 => {}
            None => out.push(TextStyle { start, len, st }),
        }
        start += len;
    }
    out
}

/// Where the UTF-16 range starts and ends in characters; `None` when it leaves the text or cuts an emoji.
fn chars(text: &str, start: i64, len: i64) -> Option<(i32, i32)> {
    let (mut unit, mut from, end) = (0, None, start.checked_add(len)?);
    let ends = text.chars().map(|c| i64::try_from(c.len_utf16()).unwrap_or(1)).chain([1]);
    for (at, size) in ends.enumerate() {
        if unit == start {
            from = Some(i32::try_from(at).ok()?);
        }
        if unit == end {
            return Some((from?, i32::try_from(at).ok()?));
        }
        unit += size;
    }
    None
}

/// The "@…" that ends at the caret: what is typed after the "@", which starts the text or follows a space.
pub fn mention_query(before: &str) -> Option<&str> {
    let at = before.rfind('@')?;
    let typed = &before[at + 1..];
    let starts_a_word = before[..at].chars().next_back().is_none_or(char::is_whitespace);
    (starts_a_word && !typed.contains('\n') && !typed.starts_with(' ') && units(typed) < 40).then_some(typed)
}

/// `token` in or out of `format`; a colour or a size takes the place of the other one.
fn change(format: &mut Vec<&'static str>, token: &'static str, on: bool) {
    let kind = &token[..token.len().min(2)];
    format.retain(|t| *t != token && !(kind.ends_with('_') && t.starts_with(kind)));
    if on && TOKENS.contains(&token) {
        format.push(token);
        format.sort_by_key(|t| TOKENS.iter().position(|x| x == t));
    }
}

fn format_at(at: &gtk::TextIter) -> Vec<&'static str> {
    let on: Vec<_> = at.tags().iter().filter_map(TextTagExt::name).collect();
    TOKENS.into_iter().filter(|t| on.iter().any(|name| name == t)).collect()
}

impl Ui {
    pub(super) fn connect_rich(self: &Rc<Self>) {
        let buffer = self.composer.buffer();
        for token in TOKENS {
            let tag = gtk::TextTag::builder().name(token);
            let tag = match token {
                "b" => tag.weight(600),
                "i" => tag.style(pango::Style::Italic),
                "u" => tag.underline(pango::Underline::Single),
                "s" => tag.strikethrough(true),
                "f_13" => tag.scale(0.86),
                "f_18" => tag.scale(1.25),
                color => tag.foreground(format!("#{}", &color[2..])),
            };
            buffer.tag_table().add(&tag.build());
        }
        let weak = Rc::downgrade(self);
        buffer.connect_insert_text(move |_, at, text| {
            if let (Some(ui), Ok(len)) = (weak.upgrade(), i32::try_from(text.chars().count())) {
                ui.compose.inserted.set(Some((at.offset(), len)));
            }
        });
        let weak = Rc::downgrade(self);
        buffer.connect_cursor_position_notify(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.compose.next.replace(None);
                ui.refresh_query();
            }
        });
        // A mention goes as a whole.
        let weak = Rc::downgrade(self);
        buffer.connect_delete_range(move |buffer, start, end| {
            let Some(ui) = weak.upgrade() else { return };
            let (mut from, mut to) = (*start, *end);
            for token in ui.compose.tokens.borrow().iter() {
                if from.has_tag(&token.tag) && !from.starts_tag(Some(&token.tag)) {
                    from.backward_to_tag_toggle(Some(&token.tag));
                }
                if to.has_tag(&token.tag) && !to.starts_tag(Some(&token.tag)) {
                    to.forward_to_tag_toggle(Some(&token.tag));
                }
            }
            if from != *start || to != *end {
                buffer.stop_signal_emission_by_name("delete-range");
                buffer.delete(&mut from, &mut to);
            }
        });
    }

    /// After each change: typing goes on in the look of the character before it, or in what the bar chose.
    pub(super) fn dress_inserted(&self) {
        let Some((start, len)) = self.compose.inserted.take() else { return };
        let buffer = self.composer.buffer();
        let format = self
            .compose
            .next
            .take()
            .unwrap_or_else(|| if start == 0 { Vec::new() } else { format_at(&buffer.iter_at_offset(start - 1)) });
        let (from, to) = (buffer.iter_at_offset(start), buffer.iter_at_offset(start + len));
        for token in TOKENS {
            if format.contains(&token) {
                buffer.apply_tag_by_name(token, &from, &to);
            } else {
                buffer.remove_tag_by_name(token, &from, &to);
            }
        }
    }

    /// A mention someone typed into is only text from then on.
    pub(super) fn drop_broken_mentions(&self) {
        let buffer = self.composer.buffer();
        let table = buffer.tag_table();
        self.compose.tokens.borrow_mut().retain(|token| {
            let mut at = buffer.start_iter();
            let mut whole = false;
            while at.has_tag(&token.tag) || at.forward_to_tag_toggle(Some(&token.tag)) {
                let mut end = at;
                end.forward_to_tag_toggle(Some(&token.tag));
                if at == end {
                    break;
                }
                if buffer.text(&at, &end, false) == token.label {
                    whole = true;
                } else {
                    buffer.remove_tag(&token.tag, &at, &end);
                }
                at = end;
            }
            if !whole {
                table.remove(&token.tag);
            }
            whole
        });
    }

    pub(super) fn content(&self) -> Content {
        let buffer = self.composer.buffer();
        let (tokens, mut at) = (self.compose.tokens.borrow(), buffer.start_iter());
        let (mut runs, mut mentions, mut unit) = (Vec::new(), Vec::<Mention>::new(), 0);
        while !at.is_end() {
            let mut end = at;
            end.forward_to_tag_toggle(None::<&gtk::TextTag>);
            let text = buffer.text(&at, &end, false);
            let len = units(&text);
            if let Some(token) = tokens.iter().find(|t| at.has_tag(&t.tag)) {
                // A format inside a mention cuts it into runs.
                match mentions.last_mut().filter(|_| !at.starts_tag(Some(&token.tag))) {
                    Some(last) => last.len += len,
                    None => mentions.push(Mention { uid: token.uid.clone(), pos: unit, len, is_all: token.is_all }),
                }
            }
            unit += len;
            runs.push((text, format_at(&at).join(",")));
            at = end;
        }
        let text = runs.iter().map(|r| r.0.as_str()).collect();
        Content { text, styles: styles(runs.iter().map(|(t, st)| (t.as_str(), st.clone()))), mentions }
    }

    /// Writes `content` after what is in the field.
    pub(super) fn append_content(&self, content: &Content) {
        let buffer = self.composer.buffer();
        let base = buffer.char_count();
        self.compose.next.replace(Some(Vec::new()));
        buffer.insert(&mut buffer.end_iter(), &content.text);
        let range = |start: i64, len: i64| {
            chars(&content.text, start, len)
                .map(|(from, to)| (buffer.iter_at_offset(base + from), buffer.iter_at_offset(base + to)))
        };
        for style in &content.styles {
            let Some((from, to)) = range(style.start, style.len) else { continue };
            for token in style.st.split(',').filter(|t| TOKENS.contains(t)) {
                buffer.apply_tag_by_name(token, &from, &to);
            }
        }
        for m in &content.mentions {
            let Some((from, to)) = range(m.pos, m.len) else { continue };
            let label = buffer.text(&from, &to, false).to_string();
            self.mark_mention(&from, &to, Token { tag: mention_tag(), uid: m.uid.clone(), label, is_all: m.is_all });
        }
        buffer.place_cursor(&buffer.end_iter());
    }

    fn mark_mention(&self, from: &gtk::TextIter, to: &gtk::TextIter, token: Token) {
        let buffer = self.composer.buffer();
        buffer.tag_table().add(&token.tag);
        buffer.apply_tag(&token.tag, from, to);
        self.compose.tokens.borrow_mut().push(token);
    }

    /// Puts "@name " in the place of the "@…" at the caret.
    pub(super) fn insert_mention(&self, uid: &str, name: &str, is_all: bool) {
        let Some(typed) = self.typed_mention() else { return };
        let buffer = self.composer.buffer();
        let mut end = buffer.iter_at_offset(buffer.cursor_position());
        let mut start = end;
        start.backward_chars(i32::try_from(typed.chars().count() + 1).unwrap_or(0));
        let (at, label) = (start.offset(), format!("@{}", name.replace('\n', " ")));
        buffer.begin_user_action();
        buffer.delete(&mut start, &mut end);
        self.compose.next.replace(Some(Vec::new()));
        buffer.insert(&mut start, &label);
        let (from, to) = (buffer.iter_at_offset(at), buffer.iter_at_offset(start.offset()));
        let uid = if is_all { "-1" } else { uid };
        self.mark_mention(&from, &to, Token { tag: mention_tag(), uid: uid.to_owned(), label, is_all });
        buffer.insert(&mut buffer.iter_at_offset(to.offset()), " ");
        buffer.end_user_action();
        self.composer.grab_focus();
    }

    /// What follows the "@" at the caret, when a mention is being typed there.
    pub(super) fn typed_mention(&self) -> Option<String> {
        let buffer = self.composer.buffer();
        if buffer.has_selection() {
            return None;
        }
        let end = buffer.iter_at_offset(buffer.cursor_position());
        let mut start = end;
        start.backward_chars(42);
        let before = buffer.text(&start, &end, false);
        let typed = mention_query(&before)?;
        let mut at = end;
        at.backward_chars(i32::try_from(typed.chars().count() + 1).ok()?);
        let in_token = self.compose.tokens.borrow().iter().any(|t| at.has_tag(&t.tag));
        (!in_token).then(|| typed.to_owned())
    }

    /// Changes the selection (a toggle goes off when all of it has it), or what is typed next. `None` takes the colour
    /// or the size away: `token` then only names the kind.
    fn format(&self, token: &'static str, toggle: bool) {
        let buffer = self.composer.buffer();
        let clear = !TOKENS.contains(&token);
        let Some((start, end)) = buffer.selection_bounds() else {
            let caret = buffer.cursor_position();
            let mut now =
                self.compose.next.borrow().clone().unwrap_or_else(|| {
                    if caret == 0 { Vec::new() } else { format_at(&buffer.iter_at_offset(caret - 1)) }
                });
            let on = !clear && !(toggle && now.contains(&token));
            change(&mut now, token, on);
            self.compose.next.replace(Some(now));
            return;
        };
        let (mut at, mut runs) = (start, Vec::new());
        while at < end {
            let mut to = at;
            to.forward_to_tag_toggle(None::<&gtk::TextTag>);
            let to = to.min(end);
            runs.push((at.offset(), to.offset(), format_at(&at)));
            at = to;
        }
        let on = !clear && !(toggle && runs.iter().all(|r| r.2.contains(&token)));
        for (from, to, mut format) in runs {
            let (from, to) = (buffer.iter_at_offset(from), buffer.iter_at_offset(to));
            for old in &format {
                buffer.remove_tag_by_name(old, &from, &to);
            }
            change(&mut format, token, on);
            for new in format {
                buffer.apply_tag_by_name(new, &from, &to);
            }
        }
    }

    /// Ctrl+B, I, U and Ctrl+Shift+X.
    pub(super) fn format_key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        let token = match key.to_lower() {
            _ if !control || modifiers.contains(gdk::ModifierType::ALT_MASK) => return false,
            gdk::Key::b if !shift => "b",
            gdk::Key::i if !shift => "i",
            gdk::Key::u if !shift => "u",
            gdk::Key::x if shift => "s",
            _ => return false,
        };
        self.format(token, true);
        true
    }

    /// "Định dạng tin nhắn".
    pub(super) fn format_button(self: &Rc<Self>) -> gtk::MenuButton {
        let bar = column(10);
        bar.add_css_class("format-bar");
        let line = |spacing| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, spacing);
            bar.append(&line);
            line
        };
        let (tools, colors, sizes) = (line(4), line(8), line(6));
        let act = |button: &gtk::Button, token: &'static str, toggle: bool| {
            // The selection and the caret stay as they are.
            button.set_focus_on_click(false);
            self.on_click(button, move |ui| ui.format(token, toggle));
        };
        for (icon, tip, token) in [
            ("format-text-bold-symbolic", "In đậm (Ctrl+B)", "b"),
            ("format-text-italic-symbolic", "In nghiêng (Ctrl+I)", "i"),
            ("format-text-underline-symbolic", "Gạch chân (Ctrl+U)", "u"),
            ("format-text-strikethrough-symbolic", "Gạch ngang (Ctrl+Shift+X)", "s"),
        ] {
            let button = icon_button(icon, tip);
            act(&button, token, true);
            tools.append(&button);
        }
        for (token, tip) in [("c_", "Màu mặc định")].into_iter().chain(COLORS) {
            let class = if token == "c_" { "c_none" } else { token };
            let button = gtk::Button::builder().css_classes(["swatch", class]).tooltip_text(tip).build();
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            act(&button, token, false);
            colors.append(&button);
        }
        for (token, name) in [("f_13", "Chữ nhỏ"), ("f_", "Chữ thường"), ("f_18", "Chữ lớn")] {
            let button = gtk::Button::with_label(name);
            act(&button, token, false);
            sizes.append(&button);
        }
        let popover =
            gtk::Popover::builder().child(&bar).css_classes(["olaz"]).position(gtk::PositionType::Top).build();
        let composer = self.composer.clone();
        // Enter sends again, instead of opening the bar a second time.
        popover.connect_closed(move |_| {
            composer.grab_focus();
        });
        let tip = "Định dạng tin nhắn";
        let button = gtk::MenuButton::builder()
            .icon_name("format-text-rich-symbolic")
            .popover(&popover)
            .tooltip_text(tip)
            .valign(gtk::Align::End)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        button
    }
}

fn mention_tag() -> gtk::TextTag {
    let accent = style::fill(true, false);
    gtk::TextTag::builder().weight(600).foreground_rgba(&accent).background_rgba(&accent.with_alpha(0.12)).build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_count_utf16_units() {
        let runs = [("Tiếng 🎒", "b"), (" Việt", "b"), (" xin ", ""), ("👍", "b,i"), ("x", "i")];
        let got = styles(runs.map(|(t, st)| (t, st.to_owned())));
        let want = [(0, 13, "b"), (18, 2, "b,i"), (20, 1, "i")];
        assert_eq!(got, want.map(|(start, len, st)| TextStyle { start, len, st: st.to_owned() }));
    }

    #[test]
    fn ranges_come_back_as_characters() {
        assert_eq!(chars("🎒 Lan", 3, 3), Some((2, 5)));
        assert_eq!(chars("🎒 Lan", 0, 2), Some((0, 1)));
        // Cuts the emoji, or leaves the text.
        assert_eq!(chars("🎒 Lan", 1, 2), None);
        assert_eq!(chars("Lan", 2, 5), None);
        assert_eq!(chars("Lan", i64::MAX, 1), None);
    }

    #[test]
    fn a_draft_comes_back_below() {
        let mention = |pos| Mention { uid: "2".into(), pos, len: 4, is_all: false };
        let failed = Content { text: "@Lan ơi".into(), styles: Vec::new(), mentions: vec![mention(0)] };
        assert_eq!(Content::default().with(failed.clone()), failed);
        let both = Content { text: "🎒".into(), ..Content::default() }.with(failed);
        assert_eq!((both.text.as_str(), both.mentions[0].pos), ("🎒\n@Lan ơi", 3));
    }

    #[test]
    fn a_mention_starts_a_word() {
        assert_eq!(mention_query("Chào @Ngọc L"), Some("Ngọc L"));
        assert_eq!(mention_query("@"), Some(""));
        for no in ["a@b", "@ x", "@Lan\nx", "không có", &format!("@{}", "x".repeat(40))] {
            assert_eq!(mention_query(no), None, "{no:?}");
        }
    }

    #[test]
    fn one_colour_and_one_size_at_a_time() {
        let mut f = vec!["b", "c_db342e"];
        change(&mut f, "c_15a85f", true);
        change(&mut f, "f_18", true);
        change(&mut f, "i", true);
        assert_eq!(f, ["b", "i", "f_18", "c_15a85f"]);
        change(&mut f, "c_", false);
        change(&mut f, "f_13", true);
        change(&mut f, "b", false);
        assert_eq!(f, ["i", "f_13"]);
    }
}
