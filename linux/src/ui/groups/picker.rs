//! Friends to tick: a search, sections, the chosen ones as chips. Used by "Tạo nhóm" and "Gửi tin đồng thời".

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib, pango};

use crate::model::fold;
use crate::ui::parts::{Choice, column};
use crate::ui::{Ui, icon_button, rows};

#[derive(Clone, PartialEq)]
enum Line {
    Head(String),
    Person { id: String, name: String, avatar: Option<String>, on: bool, blocked: bool },
}

impl Line {
    fn id(&self) -> &str {
        match self {
            Self::Head(title) => title,
            Self::Person { id, .. } => id,
        }
    }
}

pub(super) struct Picker {
    pub(super) root: gtk::Box,
    pub(super) search: gtk::SearchEntry,
    chips: gtk::Box,
    chips_scroll: gtk::ScrolledWindow,
    list: gio::ListStore,
    shown: RefCell<Vec<Line>>,
    empty: gtk::Label,
    /// Title and people; a person may stand in two sections.
    sections: RefCell<Vec<(String, Vec<Choice>)>>,
    /// Friends I blocked: shown, but not to be chosen.
    blocked: HashSet<String>,
    chosen: RefCell<Vec<String>>,
    limit: usize,
    changed: RefCell<Option<Changed>>,
    ui: Weak<Ui>,
}

type Changed = Rc<dyn Fn(Option<Refusal>)>;

/// Why a click chose nobody.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Refusal {
    Full,
    Blocked,
}

impl Picker {
    pub(super) fn new(
        ui: &Rc<Ui>,
        hint: &str,
        limit: usize,
        chosen: Vec<String>,
        blocked: HashSet<String>,
    ) -> Rc<Self> {
        let search = gtk::SearchEntry::builder().placeholder_text(hint).css_classes(["search"]).build();
        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let chips_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&chips)
            .build();
        let list = gio::ListStore::new::<glib::BoxedAnyObject>();
        let view = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(list.clone())))
            .single_click_activate(true)
            .css_classes(["pick-people"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label("Bạn bè")]);
        view.set_factory(Some(&ui.factory(|ui, line: &Line| draw(ui, line))));
        let empty = gtk::Label::builder().css_classes(["dim"]).wrap(true).justify(gtk::Justification::Center);
        let empty = empty.margin_top(40).margin_start(20).margin_end(20).valign(gtk::Align::Start).build();
        let scroll =
            gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&view).vexpand(true);
        let body = gtk::Overlay::builder().child(&scroll.build()).build();
        body.add_overlay(&empty);
        let root = column(8);
        root.append(&search);
        root.append(&chips_scroll);
        root.append(&body);

        let (chosen, sections) = (RefCell::new(chosen), RefCell::default());
        let (shown, changed, ui) = (RefCell::default(), RefCell::default(), Rc::downgrade(ui));
        let out = Rc::new(Self {
            root,
            search,
            chips,
            chips_scroll,
            list,
            shown,
            empty,
            sections,
            blocked,
            chosen,
            limit,
            changed,
            ui,
        });
        let weak = Rc::downgrade(&out);
        view.connect_activate(move |_, at| {
            let Some(picker) = weak.upgrade() else { return };
            let id = usize::try_from(at).ok().and_then(|at| picker.shown.borrow().get(at).cloned());
            if let Some(Line::Person { id, .. }) = id {
                picker.toggle(&id);
            }
        });
        let weak = Rc::downgrade(&out);
        out.search.connect_search_changed(move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.fill();
            }
        });
        out
    }

    /// `empty` stands where nobody is.
    pub(super) fn show(self: &Rc<Self>, sections: Vec<(String, Vec<Choice>)>, empty: &str) {
        self.empty.set_label(empty);
        self.sections.replace(sections);
        self.fill();
    }

    pub(super) fn keep(self: &Rc<Self>, stays: impl Fn(&String) -> bool) {
        self.chosen.borrow_mut().retain(stays);
        self.tell(None);
    }

    /// Runs after every change of the chosen people.
    pub(super) fn on_change(&self, run: impl Fn(Option<Refusal>) + 'static) {
        self.changed.replace(Some(Rc::new(run)));
    }

    /// In the order they were chosen.
    pub(super) fn chosen(&self) -> Vec<String> {
        self.chosen.borrow().clone()
    }

    fn toggle(self: &Rc<Self>, id: &str) {
        let at = self.chosen.borrow().iter().position(|c| c == id);
        let refusal = match at {
            Some(at) => {
                self.chosen.borrow_mut().remove(at);
                None
            }
            None if self.blocked.contains(id) => Some(Refusal::Blocked),
            None if self.chosen.borrow().len() >= self.limit => Some(Refusal::Full),
            None => {
                self.chosen.borrow_mut().push(id.to_owned());
                None
            }
        };
        self.tell(refusal);
    }

    fn tell(self: &Rc<Self>, refusal: Option<Refusal>) {
        self.fill();
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed(refusal);
        }
    }

    fn fill(self: &Rc<Self>) {
        let query = fold(&self.search.text());
        let chosen = self.chosen.borrow();
        let mut lines = Vec::new();
        let mut seen = HashSet::new();
        let sections = self.sections.borrow();
        for (title, people) in &*sections {
            let found: Vec<Line> = people
                .iter()
                .filter(|p| query.is_empty() || fold(&p.name).contains(&query))
                // A search shows everyone once.
                .filter(|p| query.is_empty() || seen.insert(p.id.as_str()))
                .map(|p| Line::Person {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    avatar: p.avatar.clone(),
                    on: chosen.contains(&p.id),
                    blocked: self.blocked.contains(&p.id),
                })
                .collect();
            if !found.is_empty() && query.is_empty() && !title.is_empty() {
                lines.push(Line::Head(title.clone()));
            }
            lines.extend(found);
        }
        self.empty.set_visible(lines.is_empty());
        if !query.is_empty() {
            self.empty.set_label("Không tìm thấy kết quả");
        }
        self.draw_chips(&sections, &chosen);
        drop((chosen, sections));
        if let Some(ui) = self.ui.upgrade() {
            ui.splice(&self.list, &self.shown, lines, Line::id);
        }
    }

    fn draw_chips(self: &Rc<Self>, sections: &[(String, Vec<Choice>)], chosen: &[String]) {
        while let Some(child) = self.chips.first_child() {
            self.chips.remove(&child);
        }
        self.chips_scroll.set_visible(!chosen.is_empty());
        for id in chosen {
            let Some(person) = sections.iter().flat_map(|s| &s.1).find(|p| p.id == *id) else { continue };
            let chip = gtk::Box::builder().css_classes(["chip"]).spacing(4).build();
            let name = rows::label(&person.name, &["small"]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            name.set_max_width_chars(16);
            chip.append(&name);
            let remove = icon_button("window-close-symbolic", &format!("Bỏ chọn {}", person.name));
            let (picker, id) = (Rc::downgrade(self), id.clone());
            remove.connect_clicked(move |_| {
                // After the click: the button goes away with its chip.
                let (picker, id) = (picker.clone(), id.clone());
                glib::idle_add_local_once(move || {
                    if let Some(picker) = picker.upgrade() {
                        picker.keep(|chosen| *chosen != id);
                    }
                });
            });
            chip.append(&remove);
            self.chips.append(&chip);
        }
    }
}

fn draw(ui: &Rc<Ui>, line: &Line) -> gtk::Widget {
    match line {
        Line::Head(title) => rows::label(title, &["section", "dim"]).upcast(),
        Line::Person { name, avatar, on, blocked, .. } => {
            let person = gtk::Box::builder().spacing(10).css_classes(["person"]).build();
            // The row is what is clicked; the box only shows the state.
            let check = gtk::CheckButton::builder().active(*on).can_target(false).focusable(false).build();
            check.update_property(&[gtk::accessible::Property::Label(name)]);
            person.append(&check);
            person.append(&rows::avatar(avatar.as_deref(), name, 30, &ui.images));
            let label = rows::label(name, &[]);
            label.set_ellipsize(pango::EllipsizeMode::End);
            let text = column(0);
            text.set_valign(gtk::Align::Center);
            text.append(&label);
            if *blocked {
                text.append(&rows::label("Đã chặn", &["small", "dim"]));
                person.set_opacity(0.55);
            }
            person.append(&text);
            person.upcast()
        }
    }
}
