//! What is written for a chat: kept per chat while the program runs, sent, and given back when it did not leave.

use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::composer::ComposerOutcome;
use olaz_core::{CardActionOutcome, StickerEntry, StickerSource};
use olaz_wire::{ChatMessage, Kind};

use super::super::tray::{self, Waiting};
use super::super::{Ui, parts, rows};
use super::rich::Content;
use crate::demo;
use crate::engine::Outgoing;

/// Everything over and in the field.
// shortcut: gone with the program, as on the Mac; write them to the store when drafts should survive a restart.
#[derive(Clone, Default)]
pub struct Draft {
    pub content: Content,
    pub urgency: i64,
    pub reply: Option<ChatMessage>,
    pub items: Vec<Rc<Waiting>>,
}

impl Draft {
    fn is_empty(&self) -> bool {
        self.content.text.trim().is_empty() && self.reply.is_none() && self.items.is_empty()
    }

    /// Only plain text can be the description of a photo.
    fn is_plain(&self) -> bool {
        self.reply.is_none() && self.urgency == 0 && self.content.styles.is_empty() && self.content.mentions.is_empty()
    }
}

impl Ui {
    /// Replaces the text; not a step that can be undone.
    pub(super) fn set_content(self: &Rc<Self>, content: &Content) {
        let buffer = self.composer.buffer();
        self.compose.filling.set(true);
        buffer.begin_irreversible_action();
        // ibus still holds the word it has just put in, and puts it in again when the text changes: let it do that now.
        self.composer.reset_im_context();
        buffer.set_text("");
        self.append_content(content);
        buffer.end_irreversible_action();
        self.compose.filling.set(false);
        self.draft_changed();
    }

    /// Empties the composer.
    fn take_draft(self: &Rc<Self>) -> Draft {
        let draft = Draft {
            content: self.content(),
            urgency: self.compose.urgency.get(),
            reply: self.reply.borrow().clone(),
            items: self.tray.take(),
        };
        self.set_reply(None);
        self.set_urgency(0);
        self.set_content(&Content::default());
        draft
    }

    /// Before another chat is opened.
    pub(in crate::ui) fn keep_draft(self: &Rc<Self>) {
        let id = self.selected.borrow().clone();
        self.forget_link();
        let draft = self.take_draft();
        if let Some(id) = id.filter(|_| !draft.is_empty()) {
            self.compose.drafts.borrow_mut().insert(id, draft);
        }
    }

    pub(in crate::ui) fn restore_draft(self: &Rc<Self>, id: &str) {
        let Some(draft) = self.compose.drafts.borrow_mut().remove(id) else { return };
        self.set_content(&draft.content);
        self.set_urgency(draft.urgency);
        self.set_reply(draft.reply);
        self.tray.put(draft.items);
    }

    /// What was not sent comes back after whatever was written meanwhile, now or when its chat is open again.
    pub(super) fn give_back(self: &Rc<Self>, id: &str, failed: Draft) {
        let here = self.selected.borrow().as_deref() == Some(id);
        let mut now =
            if here { self.take_draft() } else { self.compose.drafts.borrow_mut().remove(id).unwrap_or_default() };
        now.content = now.content.with(failed.content);
        now.reply = now.reply.or(failed.reply);
        now.urgency = now.urgency.max(failed.urgency);
        self.compose.drafts.borrow_mut().insert(id.to_owned(), now);
        if here {
            self.restore_draft(id);
        }
    }

    fn is_empty(&self) -> bool {
        let buffer = self.composer.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        text.trim().is_empty()
            && !self.compose.suggestions.composing.get()
            && self.tray.is_empty()
            && !self.compose.preview.has_card()
    }

    /// 👍 while there is nothing to send, the arrow otherwise.
    pub(in crate::ui) fn refresh_send(&self) {
        let empty = self.is_empty();
        if self.send.has_css_class("round") == empty {
            return;
        }
        let tip = if empty { "Gửi biểu tượng thích" } else { "Gửi" };
        if empty {
            self.send.set_label("👍");
        } else {
            self.send.set_icon_name("go-up-symbolic");
        }
        self.send.set_css_classes(if empty { &["round", "like"] } else { &["send"] });
        self.send.set_tooltip_text(Some(tip));
        self.send.update_property(&[gtk::accessible::Property::Label(tip)]);
    }

    pub(in crate::ui) fn press_send(self: &Rc<Self>) {
        if !self.is_empty() {
            return self.send_draft();
        }
        let Some(id) = self.selected.borrow().clone() else { return };
        let like = Outgoing { text: "👍".to_owned(), ..Outgoing::default() };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if !ui.deliver_text(&id, like, None).await {
                ui.show_toast("Không gửi được biểu tượng 👍. Hãy thử lại.");
            }
        });
    }

    pub(in crate::ui) fn send_draft(self: &Rc<Self>) {
        let Some(id) = self.selected.borrow().clone().filter(|_| !self.is_empty()) else { return };
        let link = self.take_link();
        let draft = self.take_draft();
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let text = draft.content.text.trim().to_owned();
            let link = link.await;
            // A caption cannot carry an answer or a format: the text then goes on its own, before the photo.
            let caption = link.is_none() && draft.is_plain() && tray::text_is_caption(&draft.items, &text);
            if !caption && (!text.is_empty() || link.is_some()) {
                let href = link.as_ref().map(|l| l.href.clone()).unwrap_or_default();
                let message = Outgoing {
                    // Untrimmed: the core moves the ranges when it trims.
                    text: draft.content.text.clone(),
                    styles: draft.content.styles.clone(),
                    mentions: draft.content.mentions.clone(),
                    quote_id: draft.reply.as_ref().map(|m| m.id.clone()),
                    urgency: draft.urgency,
                    link,
                };
                if !ui.deliver_text(&id, message, draft.reply.as_ref()).await {
                    let content = if text.is_empty() {
                        Content { text: href, ..Content::default() }
                    } else {
                        draft.content.clone()
                    };
                    ui.give_back(&id, Draft { content, items: Vec::new(), ..draft.clone() });
                    ui.not_sent().await;
                }
            }
            for item in &draft.items {
                let caption = if caption { text.clone() } else { item.caption() };
                ui.deliver_file(&id, item, caption).await;
            }
        });
    }

    async fn not_sent(&self) {
        let why = "Nội dung đã được trả lại vào ô soạn thảo. Hãy thử gửi lại.";
        let dialog = adw::AlertDialog::new(Some("Chưa gửi được tin nhắn"), Some(why));
        dialog.add_response("ok", "OK");
        dialog.choose_future(Some(&self.window)).await;
        self.composer.grab_focus();
    }

    /// False when nothing was sent.
    async fn deliver_text(self: &Rc<Self>, id: &str, message: Outgoing, reply: Option<&ChatMessage>) -> bool {
        if let Some(engine) = &self.engine {
            return engine.send_text(id.to_owned(), message).await;
        }
        self.demo_sent(id, |sent| {
            sent.kind = match &message.link {
                Some(card) => Kind::Link {
                    title: card.title.clone(),
                    url: Some(card.href.clone()),
                    thumbnail: Some(card.thumb.clone()),
                    description: card.desc.clone(),
                    source: card.src.clone(),
                },
                None => Kind::Text,
            };
            (sent.text_styles, sent.mentions, sent.urgency) = (message.styles, message.mentions, message.urgency);
            sent.text = message.text.trim_end().to_owned();
            sent.quote = reply.map(demo::quote);
        });
        true
    }

    async fn deliver_file(self: &Rc<Self>, id: &str, item: &Rc<Waiting>, caption: String) {
        let Some(engine) = &self.engine else {
            item.ours.set(false);
            let id = self.demo_sent(id, |sent| {
                sent.kind = match crate::video::read(&item.path).filter(|_| item.media) {
                    Some(v) => Kind::Video { thumbnail: None, duration: v.duration_ms / 1000, url: None },
                    None => demo::attachment(&item.path, item.photo),
                };
                sent.text = caption;
            });
            return self.demo_upload(&id);
        };
        match engine.send_file(id.to_owned(), &item.path, item.media, caption).await {
            ComposerOutcome::Failed(why) => self.show_toast(&why),
            // The upload still reads our copy; the next start removes it.
            ComposerOutcome::Pending(why) => {
                item.ours.set(false);
                if !why.is_empty() {
                    self.show_toast(&why);
                }
            }
            ComposerOutcome::Done | ComposerOutcome::Cancelled => {}
        }
    }

    /// The failure's text, and whether the sticker may have left all the same.
    pub(in crate::ui) async fn deliver_sticker(
        self: &Rc<Self>,
        id: &str,
        sticker: StickerEntry,
        source: StickerSource,
    ) -> Result<(), (String, bool)> {
        let Some(engine) = &self.engine else {
            self.demo_sent(id, |sent| sent.kind = Kind::Sticker { url: Some(sticker.url) });
            return Ok(());
        };
        let command = engine.sticker_command(id.to_owned(), sticker, source);
        match engine.core.request_card_action(command).await {
            CardActionOutcome::Pending(why) => Err((why, true)),
            CardActionOutcome::Locked(why) | CardActionOutcome::Failed(why) | CardActionOutcome::Unsupported(why) => {
                Err((why, false))
            }
            _ => Ok(()),
        }
    }

    pub(super) fn demo_sent(self: &Rc<Self>, id: &str, fill: impl FnOnce(&mut ChatMessage)) -> String {
        let now = crate::now_ms();
        let id = {
            let mut model = self.model.borrow_mut();
            let window = model.windows.entry(id.to_owned()).or_default();
            let mut sent = demo::message(id, &format!("sent{now}-{}", window.len()), ("1", "Tôi"), now, "");
            fill(&mut sent);
            let id = sent.id.clone();
            window.push(sent);
            id
        };
        self.refresh_chat();
        id
    }

    /// Lets the user choose files or folders for the tray.
    pub(super) fn pick_files(self: &Rc<Self>, what: Pick) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let title = match what {
                Pick::Media => "Ảnh hoặc Video",
                Pick::Files => "Tệp",
                Pick::Folders => "Thư mục",
            };
            let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
            if what == Pick::Media {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some(title));
                filter.add_mime_type("image/*");
                filter.add_mime_type("video/*");
                dialog.set_default_filter(Some(&filter));
            }
            let chat = ui.selected.borrow().clone();
            let picked = match what {
                Pick::Folders => dialog.select_multiple_folders_future(Some(&ui.window)).await,
                _ => dialog.open_multiple_future(Some(&ui.window)).await,
            };
            // An error is the user closing the dialog.
            let Ok(picked) = picked else { return };
            if *ui.selected.borrow() == chat {
                let new = picked.iter::<gio::File>().flatten().filter_map(|f| f.path());
                ui.tray.add(new.map(|p| if what == Pick::Media { Waiting::new(p, false) } else { Waiting::file(p) }));
                ui.composer.grab_focus();
            }
        });
    }

    /// Whether any of them is a file on this computer.
    pub(in crate::ui) fn attach_files(&self, files: &[gio::File]) -> bool {
        let items: Vec<Waiting> = files.iter().filter_map(gio::File::path).map(|p| Waiting::new(p, false)).collect();
        let any = !items.is_empty();
        self.tray.add(items);
        self.composer.grab_focus();
        any
    }

    pub(in crate::ui) fn paste(self: &Rc<Self>, clipboard: gdk::Clipboard) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let chat = ui.selected.borrow().clone();
            let list = clipboard.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await;
            let files = list.ok().and_then(|v| v.get::<gdk::FileList>().ok()).map(|l| l.files()).unwrap_or_default();
            if *ui.selected.borrow() != chat || ui.attach_files(&files) {
                return;
            }
            let formats = clipboard.formats().union_deserialize_types();
            if formats.contains_type(glib::Type::STRING) {
                // Links that are not files.
                return ui.composer.buffer().paste_clipboard(&clipboard, None, true);
            }
            let Ok(Some(picture)) = clipboard.read_texture_future().await else { return };
            let save = move || {
                let dir = crate::host::make_outgoing_dir(&crate::data_dir()).ok()?;
                let copy = Waiting::new(dir.join(format!("Ảnh chụp {}.png", crate::now_ms())), true);
                picture.save_to_png(&copy.path).is_ok().then_some(copy)
            };
            // A copy that arrives after the chat was left is dropped, and its file with it.
            match gio::spawn_blocking(save).await.ok().flatten() {
                None => ui.show_toast("Không đọc được ảnh đã sao chép. Hãy thử lại."),
                Some(copy) if *ui.selected.borrow() == chat => ui.tray.add([copy]),
                Some(_) => {}
            }
        });
    }

    /// A photo of the tray, large.
    pub(super) fn show_waiting(&self, path: &Path) {
        let picture = gtk::Picture::for_filename(path);
        picture.set_content_fit(gtk::ContentFit::ScaleDown);
        picture.set_vexpand(true);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        picture.set_alternative_text(Some(&name));
        let content = parts::column(8);
        content.append(&picture);
        let label = rows::label(&name, &["small", "dim"]);
        label.set_halign(gtk::Align::Center);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_margin_bottom(10);
        content.append(&label);
        let (width, height) = (self.window.width() * 9 / 10, self.window.height() * 9 / 10);
        Self::sheet("Ảnh", width, height, &content).present(Some(&self.window));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Media,
    Files,
    Folders,
}
