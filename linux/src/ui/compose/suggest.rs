//! Stickers that fit the text being typed (the Mac's `TypingStickerStrip`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::{Command, StickerEntry, StickerSource, StickerSuggestSetting};

use super::super::{Ui, icon_button};
use super::Draft;

/// The shortest pause after the last letter.
const PAUSE: Duration = Duration::from_millis(120);

const SETTING: &str = "suggest-stickers";

#[derive(Default)]
pub struct Suggestions {
    pub root: gtk::Box,
    /// With the text they were found for; they show only while the draft still is that text.
    found: RefCell<(Vec<StickerEntry>, String)>,
    /// Hidden by hand, until the next change of the text.
    hidden: Cell<bool>,
    /// A sticker sent for this text had no answer: not offered again, nothing should invite a second send.
    held: RefCell<Option<String>>,
    sending: Cell<bool>,
    /// The input method holds a half-typed word.
    pub composing: Cell<bool>,
    turn: Cell<u32>,
}

impl Suggestions {
    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }
}

impl Ui {
    /// After each change of the text.
    pub(super) fn find_suggestions(self: &Rc<Self>, text: &str) {
        let s = &self.compose.suggestions;
        s.hidden.set(false);
        s.turn.set(s.turn.get() + 1);
        self.refresh_suggestions();
        let id = self.selected.borrow().clone();
        let Some(conv_id) = id.filter(|_| !text.trim().is_empty() && text.encode_utf16().count() <= 200) else {
            return;
        };
        let (ui, turn, text) = (Rc::clone(self), s.turn.get(), text.to_owned());
        glib::spawn_future_local(async move {
            let s = &ui.compose.suggestions;
            let Some(setting) = ui.suggest_setting().await.filter(|setting| setting.enabled) else { return };
            let pause = Duration::from_millis(u64::try_from(setting.debounce).unwrap_or(0));
            glib::timeout_future(PAUSE.max(pause)).await;
            // A half-typed syllable is never asked about.
            for _ in 0..20 {
                if !s.composing.get() || s.turn.get() != turn {
                    break;
                }
                glib::timeout_future(Duration::from_millis(300)).await;
            }
            let held = s.held.borrow().as_ref() == Some(&text);
            if s.turn.get() != turn || s.composing.get() || ui.compose.members.is_open() || held {
                return;
            }
            let command = Command::TypingStickerSuggestions { conv_id, text: text.clone(), is_e2ee: None };
            let found = match &ui.engine {
                Some(engine) => engine.core.request_sticker_entries(command).await.unwrap_or_default(),
                None => crate::demo::stickers(&command),
            };
            if s.turn.get() == turn {
                s.found.replace((found, text));
                ui.draw_suggestions();
            }
        });
    }

    /// `win.suggest-stickers`: the account's setting, for a switch anywhere in the window. Grey until it is known.
    pub(super) fn connect_suggest_setting(self: &Rc<Self>) {
        let action = gio::SimpleAction::new_stateful(SETTING, None, &true.to_variant());
        action.set_enabled(false);
        let weak = Rc::downgrade(self);
        action.connect_change_state(move |_, on| {
            let (Some(ui), Some(enabled)) = (weak.upgrade(), on.and_then(glib::Variant::get::<bool>)) else { return };
            glib::spawn_future_local(async move {
                let command = Command::SetStickerSuggest { enabled };
                let now = match &ui.engine {
                    Some(engine) => engine.core.request_sticker_suggest_setting(command).await.map(|s| s.enabled),
                    None => {
                        crate::demo::act(&mut ui.model.borrow_mut(), command);
                        ui.refresh();
                        Some(enabled)
                    }
                };
                if now != Some(enabled) {
                    ui.show_toast("Không thể đổi cài đặt này lúc này. Hãy thử lại sau.");
                }
            });
        });
        self.window.add_action(&action);
    }

    pub(super) fn refresh_suggest_setting(&self) {
        let known = self.model.borrow().sticker_suggest;
        let Some(action) = self.window.lookup_action(SETTING).and_downcast::<gio::SimpleAction>() else { return };
        action.set_enabled(known.is_some());
        action.set_state(&known.is_none_or(|s| s.enabled).to_variant());
    }

    pub(in crate::ui) async fn suggest_setting(&self) -> Option<StickerSuggestSetting> {
        let known = self.model.borrow().sticker_suggest;
        match &self.engine {
            Some(engine) if known.is_none() => {
                engine.core.request_sticker_suggest_setting(Command::StickerSetting).await
            }
            _ => known,
        }
    }

    pub(super) fn refresh_suggestions(&self) {
        let s = &self.compose.suggestions;
        let fits = {
            let found = s.found.borrow();
            !found.0.is_empty() && found.1 == self.content().text
        };
        s.root.set_visible(fits && !s.hidden.get() && !self.compose.members.is_open());
    }

    pub(super) fn hide_suggestions(&self) {
        self.compose.suggestions.hidden.set(true);
        self.refresh_suggestions();
    }

    fn draw_suggestions(self: &Rc<Self>) {
        let s = &self.compose.suggestions;
        while let Some(child) = s.root.first_child() {
            s.root.remove(&child);
        }
        let line = gtk::Box::builder().spacing(6).build();
        for sticker in &s.found.borrow().0 {
            let button = gtk::Button::builder()
                .child(&self.sticker_view(sticker, 56))
                .css_classes(["flat"])
                .tooltip_text("Gửi sticker này")
                .build();
            button.update_property(&[gtk::accessible::Property::Label("Gửi sticker gợi ý")]);
            let sticker = sticker.clone();
            self.on_click(&button, move |ui| ui.send_suggestion(sticker.clone()));
            line.append(&button);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&line)
            .hexpand(true)
            .build();
        s.root.append(&scroll);
        let hide = icon_button("window-close-symbolic", "Ẩn gợi ý");
        hide.set_tooltip_text(Some("Bấm phím Esc để ẩn"));
        hide.add_css_class("flat");
        self.on_click(&hide, |ui| ui.hide_suggestions());
        s.root.append(&hide);
        s.root.update_property(&[gtk::accessible::Property::Label("Gợi ý Sticker")]);
        self.refresh_suggestions();
    }

    /// The text is not sent; it comes back when the sticker did not leave.
    fn send_suggestion(self: &Rc<Self>, sticker: StickerEntry) {
        let s = &self.compose.suggestions;
        let Some(id) = self.selected.borrow().clone().filter(|_| s.is_open() && !s.composing.get()) else { return };
        if s.sending.replace(true) {
            return;
        }
        let content = self.content();
        self.set_content(&Default::default());
        self.composer.grab_focus();
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let s = &ui.compose.suggestions;
            let outcome = ui.deliver_sticker(&id, sticker, StickerSource::Suggestion).await;
            s.sending.set(false);
            let Err((why, may_have_left)) = outcome else { return };
            ui.show_toast(&why);
            if may_have_left {
                s.held.replace(Some(content.text));
            } else {
                ui.give_back(&id, Draft { content, ..Draft::default() });
            }
        });
    }
}
