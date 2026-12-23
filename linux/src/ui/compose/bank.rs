//! "Gửi nhanh số tài khoản": saved accounts sent with one click, their list and the form (the Mac's `BankCardSheet`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use olaz_api::{BankCardRow, BankRow};
use olaz_core::bank_card::{self, CardChange};
use olaz_wire::Kind;

use super::super::parts::{column, waiting};
use super::super::{Ui, icon_button, rows};
use super::cards::wrapped;

const TITLE: &str = "Gửi nhanh số tài khoản";

/// One opening of the dialog; closing it drops everything.
struct Bank {
    id: String,
    dialog: adw::Dialog,
    pages: adw::NavigationView,
    send: gtk::Box,
    manage: gtk::Box,
    notice: gtk::Label,
    banks: RefCell<Vec<BankRow>>,
    cards: RefCell<Vec<BankCardRow>>,
    form: RefCell<Option<Rc<Form>>>,
}

fn failed() -> CardChange {
    CardChange { ok: false, text: bank_card::ERROR_TEXT.to_owned() }
}

fn clear(into: &gtk::Box) {
    while let Some(child) = into.first_child() {
        into.remove(&child);
    }
}

fn page(title: &str, content: &gtk::Box) -> adw::NavigationPage {
    content.add_css_class("sheet");
    content.add_css_class("olaz");
    let view = adw::ToolbarView::builder().content(content).build();
    view.add_top_bar(&adw::HeaderBar::new());
    adw::NavigationPage::builder().title(title).child(&view).build()
}

impl Ui {
    pub(super) fn send_bank_card(self: &Rc<Self>) {
        let Some(id) = self.selected.borrow().clone() else { return };
        let pages = adw::NavigationView::new();
        let dialog = adw::Dialog::builder().title(TITLE).child(&pages).content_width(380).content_height(460).build();
        let (send, manage) = (column(8), column(8));
        let notice = wrapped("", &["small", "dim"]);
        let bank = Rc::new(Bank {
            id,
            dialog: dialog.clone(),
            pages: pages.clone(),
            send: send.clone(),
            manage,
            notice,
            banks: RefCell::default(),
            cards: RefCell::default(),
            form: RefCell::default(),
        });
        pages.push(&page(TITLE, &send));
        let owned = RefCell::new(Some(Rc::clone(&bank)));
        dialog.connect_closed(move |_| drop(owned.take()));
        dialog.present(Some(&self.window));
        self.load_bank_cards(&bank);
    }

    fn load_bank_cards(self: &Rc<Self>, bank: &Rc<Bank>) {
        clear(&bank.send);
        bank.send.append(&waiting());
        let (ui, bank) = (Rc::clone(self), Rc::downgrade(bank));
        glib::spawn_future_local(async move {
            let loaded = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    engine.ask(async move { load(&api).await }).await.flatten()
                }
                None => Some((crate::demo::banks(), ui.compose.demo_cards.borrow().clone())),
            };
            let Some(bank) = bank.upgrade() else { return };
            // Without the list of banks the rows could not name theirs.
            if let Some((banks, cards)) = loaded {
                bank.banks.replace(banks);
                bank.cards.replace(cards);
                ui.draw_bank_pages(&bank);
            } else {
                clear(&bank.send);
                bank.send.append(&wrapped(bank_card::LIST_ERROR_TEXT, &["dim"]));
                let again = gtk::Button::builder().label("Thử lại").halign(gtk::Align::Center).build();
                let weak = Rc::downgrade(&bank);
                ui.on_click(&again, move |ui| {
                    if let Some(bank) = weak.upgrade() {
                        ui.load_bank_cards(&bank);
                    }
                });
                bank.send.append(&again);
            }
        });
    }

    fn draw_bank_pages(self: &Rc<Self>, bank: &Rc<Bank>) {
        clear(&bank.send);
        clear(&bank.manage);
        let cards = bank.cards.borrow();
        if cards.is_empty() {
            self.draw_no_cards(bank, &bank.send, "");
            self.draw_no_cards(bank, &bank.manage, "Chưa có số tài khoản");
            bank.manage.append(&bank.notice);
            return;
        }
        let list = |into: &gtk::Box| {
            let list = column(4);
            let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
            into.append(&scroll.vexpand(true).build());
            list
        };
        let (send, manage) = (list(&bank.send), list(&bank.manage));
        for card in cards.iter() {
            let button = gtk::Button::builder().child(&self.card_line(bank, card)).css_classes(["flat"]).build();
            let (weak, chosen) = (Rc::downgrade(bank), card.clone());
            self.on_click(&button, move |ui| {
                if let Some(bank) = weak.upgrade() {
                    ui.deliver_bank_card(&bank.id, chosen.clone());
                    bank.dialog.close();
                }
            });
            send.append(&button);

            let line = self.card_line(bank, card);
            let edit = icon_button("document-edit-symbolic", "Chỉnh sửa số tài khoản");
            let delete = icon_button("user-trash-symbolic", "Xoá số tài khoản");
            for (button, edits) in [(edit, true), (delete, false)] {
                button.add_css_class("flat");
                let (weak, card) = (Rc::downgrade(bank), card.clone());
                self.on_click(&button, move |ui| {
                    let Some(bank) = weak.upgrade() else { return };
                    if edits { ui.show_bank_form(&bank, Some(&card)) } else { ui.delete_bank_card(&bank, card.clone()) }
                });
                line.append(&button);
            }
            manage.append(&line);
        }
        let more = gtk::Button::builder().label("Quản lý").halign(gtk::Align::End).build();
        let weak = Rc::downgrade(bank);
        more.connect_clicked(move |_| {
            let Some(bank) = weak.upgrade() else { return };
            // The page before it goes when the user turns back, and its content with it.
            if let Some(old) = bank.manage.parent().and_downcast::<adw::ToolbarView>() {
                old.set_content(gtk::Widget::NONE);
            }
            bank.pages.push(&page("Quản lý số tài khoản", &bank.manage));
        });
        bank.send.append(&more);
        bank.manage.append(&bank.notice);
        bank.manage.append(&self.add_button(bank));
    }

    fn draw_no_cards(self: &Rc<Self>, bank: &Rc<Bank>, into: &gtk::Box, title: &str) {
        let middle = column(10);
        middle.set_valign(gtk::Align::Center);
        middle.set_vexpand(true);
        middle.append(&gtk::Image::builder().icon_name("auth-smartcard-symbolic").pixel_size(40).build());
        for (text, class) in [(title, "name"), ("Thêm số tài khoản để gửi nhanh mà không cần nhập tay", "dim")]
        {
            if !text.is_empty() {
                let label = wrapped(text, &[class]);
                label.set_xalign(0.5);
                label.set_justify(gtk::Justification::Center);
                middle.append(&label);
            }
        }
        middle.append(&self.add_button(bank));
        into.append(&middle);
    }

    fn add_button(self: &Rc<Self>, bank: &Rc<Bank>) -> gtk::Button {
        let add = gtk::Button::builder().label("Thêm số tài khoản").halign(gtk::Align::Center).build();
        add.add_css_class("suggested-action");
        let weak = Rc::downgrade(bank);
        self.on_click(&add, move |ui| {
            if let Some(bank) = weak.upgrade() {
                ui.show_bank_form(&bank, None);
            }
        });
        add
    }

    fn logo(&self, bank: Option<&BankRow>, size: i32) -> gtk::Image {
        let view = gtk::Image::builder().icon_name("auth-smartcard-symbolic").pixel_size(size).build();
        let weak = view.downgrade();
        if let Some(bank) = bank.filter(|b| !b.logo.is_empty()) {
            self.images.load(&bank.logo, move |texture| {
                if let Some(view) = weak.upgrade() {
                    view.set_paintable(Some(texture));
                }
            });
        }
        view
    }

    fn card_line(&self, bank: &Bank, card: &BankCardRow) -> gtk::Box {
        let banks = bank.banks.borrow();
        let of = banks.iter().find(|b| b.bin == card.bin);
        let line = gtk::Box::builder().spacing(12).css_classes(["bank-line"]).build();
        line.append(&self.logo(of, 32));
        let text = column(2);
        text.set_hexpand(true);
        let head = gtk::Box::builder().spacing(6).build();
        head.append(&rows::label(&card.bank_number, &["name"]));
        if card.is_default {
            head.append(&rows::label("Mặc định", &["tag"]));
        }
        text.append(&head);
        let short = of.map(|b| b.short_name.as_str()).unwrap_or_default();
        let who = rows::label(&format!("{short} • {}", card.holder_name), &["small", "dim"]);
        who.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&who);
        line.append(&text);
        line
    }

    fn deliver_bank_card(self: &Rc<Self>, id: &str, card: BankCardRow) {
        let Some(engine) = &self.engine else {
            self.demo_sent(id, |sent| {
                sent.kind = Kind::Text;
                sent.text = format!("{} {}", card.bank_number, card.holder_name);
            });
            return;
        };
        let (api, id, ui) = (Arc::clone(&engine.api), id.to_owned(), Rc::clone(self));
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            let done = engine.ask(async move { bank_card::send_card(&api, &id, &card).await }).await;
            let done = done.unwrap_or_else(failed);
            if !done.ok {
                ui.show_toast(&done.text);
            }
        });
    }

    fn delete_bank_card(self: &Rc<Self>, bank: &Rc<Bank>, card: BankCardRow) {
        let (ui, weak) = (Rc::clone(self), Rc::downgrade(bank));
        glib::spawn_future_local(async move {
            let text = format!("Số tài khoản {} sẽ được xóa. Bạn có chắc chắn muốn xóa?", card.bank_number);
            if !ui.confirm("Xoá số tài khoản", &text, "Xoá").await {
                return;
            }
            let done = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    engine.ask(async move { bank_card::delete_card(&api, &card).await }).await.unwrap_or_else(failed)
                }
                None => {
                    ui.compose.demo_cards.borrow_mut().retain(|c| *c != card);
                    CardChange { ok: true, text: bank_card::DELETED_TEXT.to_owned() }
                }
            };
            if let Some(bank) = weak.upgrade() {
                bank.notice.set_label(&done.text);
                if done.ok {
                    ui.load_bank_cards(&bank);
                }
            }
        });
    }

    /// The official form: the bank from a list with a search, the number and the holder.
    fn show_bank_form(self: &Rc<Self>, bank: &Rc<Bank>, card: Option<&BankCardRow>) {
        bank.notice.set_label("");
        let content = column(6);
        content.append(&rows::label("Ngân hàng", &["name"]));
        let choose = gtk::MenuButton::new();
        choose.update_property(&[gtk::accessible::Property::Label("Chọn ngân hàng")]);
        content.append(&choose);
        let field = |title: &str, hint: &str, old: &str| {
            content.append(&rows::label(title, &["name"]));
            let field = gtk::Entry::builder().placeholder_text(hint).text(old).build();
            field.update_property(&[gtk::accessible::Property::Label(title)]);
            content.append(&field);
            let error = wrapped("", &["small", "danger"]);
            content.append(&error);
            (field, error)
        };
        let old = card.map_or(("", ""), |c| (c.bank_number.as_str(), c.holder_name.as_str()));
        let (number, number_error) = field("Số tài khoản", "Nhập số tài khoản", old.0);
        let (holder, holder_error) = field("Chủ tài khoản", "Nhập chủ tài khoản", old.1);
        let error = wrapped("", &["small", "danger"]);
        error.set_vexpand(true);
        content.append(&error);
        let save = gtk::Button::builder().css_classes(["suggested-action"]).halign(gtk::Align::End).build();
        save.set_label(if card.is_some() { "Lưu chỉnh sửa" } else { "Thêm số tài khoản" });
        content.append(&save);
        let form = Rc::new(Form {
            account: card.map(|c| c.account_id.clone()).unwrap_or_default(),
            bin: Cell::new(card.map(|c| c.bin)),
            choose,
            number,
            number_error,
            holder,
            holder_error,
            error,
            save,
        });
        for entry in [&form.number, &form.holder] {
            let weak = Rc::downgrade(&form);
            entry.connect_changed(move |_| {
                if let Some(form) = weak.upgrade() {
                    form.check();
                }
            });
        }
        form.check();
        self.show_chosen_bank(bank, &form);
        form.choose.set_popover(Some(&self.bank_list(bank, &form)));
        let (weak, of) = (Rc::downgrade(bank), Rc::downgrade(&form));
        self.on_click(&form.save, move |ui| {
            if let (Some(bank), Some(form)) = (weak.upgrade(), of.upgrade()) {
                ui.save_bank_card(&bank, &form);
            }
        });
        bank.form.replace(Some(form));
        let title = if card.is_some() { "Chỉnh sửa số tài khoản" } else { "Thêm số tài khoản" };
        bank.pages.push(&page(title, &content));
    }

    fn show_chosen_bank(&self, bank: &Bank, form: &Form) {
        let banks = bank.banks.borrow();
        let now = banks.iter().find(|b| Some(b.bin) == form.bin.get());
        let line = gtk::Box::builder().spacing(8).build();
        line.append(&self.logo(now, 20));
        line.append(&rows::label(now.map_or("Chọn ngân hàng", |b| &b.short_name), &[]));
        form.choose.set_child(Some(&line));
        form.check();
    }

    fn bank_list(self: &Rc<Self>, bank: &Rc<Bank>, form: &Rc<Form>) -> gtk::Popover {
        let content = column(8);
        content.set_size_request(320, 340);
        content.append(&rows::label("Danh sách ngân hàng", &["name"]));
        let search = gtk::SearchEntry::builder().placeholder_text("Tìm kiếm").build();
        content.append(&search);
        let list = column(2);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
        content.append(&scroll.vexpand(true).build());
        let popover = gtk::Popover::builder().child(&content).css_classes(["olaz"]).build();
        let (ui, bank, form, menu) =
            (Rc::downgrade(self), Rc::downgrade(bank), Rc::downgrade(form), popover.downgrade());
        let fill = move |query: &str| {
            let (Some(ui), Some(of)) = (ui.upgrade(), bank.upgrade()) else { return };
            clear(&list);
            for found in bank_card::search_banks(&of.banks.borrow(), query) {
                let line = gtk::Box::builder().spacing(8).build();
                line.append(&ui.logo(Some(&found), 32));
                let text = column(1);
                text.append(&rows::label(&found.short_name, &["name"]));
                let name = rows::label(&found.name, &["small", "dim"]);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                text.append(&name);
                line.append(&text);
                let button = gtk::Button::builder().child(&line).css_classes(["flat"]).build();
                let (bank, form, menu) = (bank.clone(), form.clone(), menu.clone());
                ui.on_click(&button, move |ui| {
                    let (Some(bank), Some(form), Some(menu)) = (bank.upgrade(), form.upgrade(), menu.upgrade()) else {
                        return;
                    };
                    form.bin.set(Some(found.bin));
                    ui.show_chosen_bank(&bank, &form);
                    menu.popdown();
                });
                list.append(&button);
            }
        };
        fill("");
        search.connect_search_changed(move |search| fill(&search.text()));
        popover
    }

    fn save_bank_card(self: &Rc<Self>, bank: &Rc<Bank>, form: &Rc<Form>) {
        let Some(bin) = form.bin.get() else { return };
        let (number, holder) = (form.number.text().to_string(), form.holder.text().trim().to_owned());
        let (ui, weak, form, account) = (Rc::clone(self), Rc::downgrade(bank), Rc::clone(form), form.account.clone());
        form.save.set_sensitive(false);
        glib::spawn_future_local(async move {
            let done = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    let work = async move { bank_card::save_card(&api, &account, bin, &number, &holder).await };
                    engine.ask(work).await.unwrap_or_else(failed)
                }
                None => {
                    let mut cards = ui.compose.demo_cards.borrow_mut();
                    let new = BankCardRow {
                        account_id: if account.is_empty() { crate::now_ms().to_string() } else { account },
                        bin,
                        bank_number: number,
                        holder_name: holder,
                        is_default: false,
                    };
                    let text = match cards.iter_mut().find(|c| c.account_id == new.account_id) {
                        Some(old) => {
                            *old = BankCardRow { is_default: old.is_default, ..new };
                            bank_card::SAVED_TEXT
                        }
                        None => {
                            cards.push(new);
                            bank_card::ADDED_TEXT
                        }
                    };
                    CardChange { ok: true, text: text.to_owned() }
                }
            };
            form.check();
            let Some(bank) = weak.upgrade() else { return };
            if done.ok {
                bank.notice.set_label(&done.text);
                bank.pages.pop();
                ui.load_bank_cards(&bank);
            } else {
                form.error.set_label(&done.text);
            }
        });
    }
}

struct Form {
    /// Empty for a new one.
    account: String,
    bin: Cell<Option<i64>>,
    choose: gtk::MenuButton,
    number: gtk::Entry,
    number_error: gtk::Label,
    holder: gtk::Entry,
    holder_error: gtk::Label,
    error: gtk::Label,
    save: gtk::Button,
}

impl Form {
    fn check(&self) {
        let (number, holder) = (self.number.text(), self.holder.text());
        self.number_error.set_label(bank_card::number_error(&number).unwrap_or_default());
        self.holder_error.set_label(bank_card::holder_error(&holder).unwrap_or_default());
        self.save.set_sensitive(bank_card::form_is_valid(self.bin.get(), &number, &holder));
    }
}

type Loaded = Option<(Vec<BankRow>, Vec<BankCardRow>)>;

// shortcut: all pages at once as on the Mac, 20 of them at most; people keep a handful of accounts.
async fn load<T: olaz_net::Transport>(api: &olaz_api::ZaloApi<T>) -> Loaded {
    let (banks, log) = bank_card::load_banks(api).await;
    let mut cards = Vec::new();
    let mut logs = vec![log];
    for page in 0..20 {
        let (rows, more, log) = bank_card::load_cards(api, page).await;
        logs.push(log);
        let Some(rows) = rows else {
            if page == 0 {
                return None;
            }
            break;
        };
        let last = !more || rows.is_empty();
        cards.extend(rows);
        if last {
            break;
        }
    }
    for log in logs.into_iter().flatten() {
        eprintln!("olaz: {log}");
    }
    Some((banks?, cards))
}
