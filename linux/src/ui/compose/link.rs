//! The card of a link over the field (the Mac's `LinkPreview`). `olaz_core::links` decides when a draft gets one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use olaz_api::LinkCard;
use olaz_core::links::{LinkCheck, check_draft, load_link_card};

use super::super::parts::column;
use super::super::{Ui, icon_button, rows};

/// The longest time a message waits for its card (official `MAX_DELAY`), in steps of `STEP`.
const WAIT: Duration = Duration::from_secs(2);
const STEP: Duration = Duration::from_millis(50);

/// Empty until the server answered.
type Answer = RefCell<Option<Option<LinkCard>>>;

#[derive(Default)]
pub struct Preview {
    pub root: gtk::Box,
    link: RefCell<Option<String>>,
    card: RefCell<Option<LinkCard>>,
    /// Where the answer about `link` will be, also after the card was handed over.
    answer: RefCell<Rc<Answer>>,
    /// The last link looked up in this draft: a card closed by hand stays closed while the link is the same.
    last: RefCell<Option<String>>,
    /// The draft before this change, in characters.
    before: Cell<usize>,
}

impl Preview {
    pub fn has_card(&self) -> bool {
        self.card.borrow().is_some()
    }
}

impl Ui {
    pub(super) fn check_link(self: &Rc<Self>, text: &str) {
        let preview = &self.compose.preview;
        let length = text.chars().count();
        // Typing adds one character at a time; more at once is a paste, whose link is complete.
        let pasted = length > preview.before.replace(length) + 1;
        if text.is_empty() && preview.link.borrow().is_none() {
            preview.last.replace(None);
        }
        let quoting = self.reply.borrow().is_some();
        let found = {
            let (link, last) = (preview.link.borrow(), preview.last.borrow());
            check_draft(text, link.as_deref(), last.as_deref(), quoting, pasted)
        };
        match found {
            LinkCheck::Keep => {}
            LinkCheck::Close => self.close_link(),
            LinkCheck::CloseAndForget => {
                self.close_link();
                preview.last.replace(None);
            }
            LinkCheck::Load(link) => {
                self.close_link();
                preview.last.replace(Some(link.clone()));
                self.load_link(link);
            }
        }
    }

    pub(super) fn close_link(self: &Rc<Self>) {
        let preview = &self.compose.preview;
        preview.link.replace(None);
        preview.card.replace(None);
        self.draw_link_strip();
    }

    /// The next draft starts anew.
    pub(super) fn forget_link(self: &Rc<Self>) {
        self.close_link();
        self.compose.preview.last.replace(None);
        self.compose.preview.before.set(0);
    }

    fn load_link(self: &Rc<Self>, link: String) {
        self.compose.preview.link.replace(Some(link.clone()));
        self.draw_link_strip();
        let (ui, answer) = (Rc::clone(self), Rc::<Answer>::default());
        self.compose.preview.answer.replace(Rc::clone(&answer));
        glib::spawn_future_local(async move {
            let card = ui.fetch_card(link.clone()).await;
            answer.replace(Some(card.clone()));
            if ui.compose.preview.link.borrow().as_ref() != Some(&link) {
                return;
            }
            match card {
                Some(card) => {
                    ui.compose.preview.card.replace(Some(card));
                    ui.draw_link_strip();
                }
                None => ui.close_link(),
            }
        });
    }

    async fn fetch_card(&self, link: String) -> Option<LinkCard> {
        let Some(engine) = &self.engine else {
            glib::timeout_future(Duration::from_millis(600)).await;
            let text = |s: &str| s.to_owned();
            return Some(LinkCard {
                href: link,
                src: text("example.org"),
                title: text("Homestay trên đồi, cách thị trấn 3 km"),
                desc: text("Phòng cho 6 người, có bếp và sân nướng."),
                thumb: text("demo:wallpaper-lotus"),
                media: String::new(),
            });
        };
        let api = std::sync::Arc::clone(&engine.api);
        let (card, log) = engine.ask(async move { load_link_card(&api, &link).await }).await?;
        if let Some(log) = log {
            eprintln!("olaz: {log}");
        }
        card
    }

    /// Hands the card to the message being sent, waiting a little for one still on its way.
    pub(super) fn take_link(self: &Rc<Self>) -> impl Future<Output = Option<LinkCard>> + use<> {
        let preview = &self.compose.preview;
        let (link, card, answer) = (preview.link.take(), preview.card.take(), preview.answer.borrow().clone());
        preview.last.replace(None);
        preview.before.set(0);
        self.draw_link_strip();
        async move {
            if card.is_some() || link.is_none() {
                return card;
            }
            let mut waited = Duration::ZERO;
            while waited < WAIT && answer.borrow().is_none() {
                glib::timeout_future(STEP).await;
                waited += STEP;
            }
            answer.take().flatten()
        }
    }

    fn draw_link_strip(self: &Rc<Self>) {
        let preview = &self.compose.preview;
        while let Some(child) = preview.root.first_child() {
            preview.root.remove(&child);
        }
        let link = preview.link.borrow().clone();
        preview.root.set_visible(link.is_some());
        self.refresh_send();
        let Some(link) = link else { return };
        let card = preview.card.borrow();
        let thumb = adw::Bin::builder().css_classes(["thumb"]).overflow(gtk::Overflow::Hidden).build();
        thumb.set_size_request(64, 64);
        thumb.set_valign(gtk::Align::Center);
        let text = column(2);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        let line = |what: &str, classes: &[&str]| {
            let label = rows::label(what, classes);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&label);
        };
        match &*card {
            None => {
                thumb.set_child(Some(&gtk::Spinner::builder().spinning(true).build()));
                line("Đang lấy thông tin...", &["name"]);
                line(&link, &["small", "dim"]);
            }
            Some(card) => {
                let icon = gtk::Image::builder().icon_name("insert-link-symbolic").pixel_size(20).build();
                thumb.set_child(Some(&icon));
                if !card.thumb.is_empty() {
                    let weak = thumb.downgrade();
                    self.images.load(&card.thumb, move |texture| {
                        let picture = gtk::Picture::for_paintable(texture);
                        picture.set_content_fit(gtk::ContentFit::Cover);
                        if let Some(thumb) = weak.upgrade() {
                            thumb.set_child(Some(&picture));
                        }
                    });
                }
                line(if card.title.is_empty() { &card.href } else { &card.title }, &["name"]);
                if !card.desc.is_empty() {
                    line(&card.desc, &["small", "dim"]);
                }
                line(if card.src.is_empty() { &link } else { &card.src }, &["small", "dim"]);
            }
        }
        preview.root.append(&thumb);
        preview.root.append(&text);
        let close = icon_button("window-close-symbolic", "Đóng xem trước liên kết");
        close.add_css_class("flat");
        self.on_click(&close, Self::close_link);
        preview.root.append(&close);
    }
}
