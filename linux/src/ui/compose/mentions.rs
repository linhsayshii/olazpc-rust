//! The list of members over the field while "@…" is typed (the Mac's `MentionSuggestions`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};
use olaz_core::Command;
use olaz_core::groups::{MentionCandidate, filter_mention_candidates};
use olaz_wire::is_group_id;

use super::super::parts::column;
use super::super::{Ui, rows};

const ROW: i32 = 40;
// shortcut: the first 60 of a big group; typing the name finds the others, a list view would hold them all.
const MOST: usize = 60;

#[derive(Default)]
pub struct Members {
    pub root: gtk::ScrolledWindow,
    list: gtk::ListBox,
    found: RefCell<Vec<MentionCandidate>>,
    /// The "@…" the list was made for; `None` while it is closed.
    query: RefCell<Option<String>>,
    turn: Cell<u32>,
}

impl Members {
    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    fn select(&self, step: i32) {
        let count = i32::try_from(self.found.borrow().len()).unwrap_or(0);
        let now = self.list.selected_row().map_or(0, |r| r.index());
        let next = (now + step).rem_euclid(count.max(1));
        self.list.select_row(self.list.row_at_index(next).as_ref());
        self.root.vadjustment().clamp_page(f64::from(next * ROW), f64::from((next + 1) * ROW + 12));
    }
}

impl Ui {
    pub(super) fn connect_mention_list(self: &Rc<Self>) {
        let members = &self.compose.members;
        members.root.set_child(Some(&members.list));
        members.root.set_hscrollbar_policy(gtk::PolicyType::Never);
        members.root.set_propagate_natural_height(true);
        members.root.set_max_content_height(ROW * 13 / 2);
        members.root.add_css_class("above");
        members.list.add_css_class("members");
        members.list.update_property(&[gtk::accessible::Property::Label("Gợi ý nhắc thành viên")]);
        let weak = Rc::downgrade(self);
        members.list.connect_row_activated(move |_, row| {
            if let Some(ui) = weak.upgrade() {
                ui.pick_member(row.index());
            }
        });
    }

    /// After a change of the text or the caret.
    pub(super) fn refresh_query(self: &Rc<Self>) {
        let group = self.selected.borrow().clone().filter(|id| is_group_id(id));
        let query = group.as_ref().and_then(|_| self.typed_mention());
        let members = &self.compose.members;
        if *members.query.borrow() == query {
            return;
        }
        members.query.replace(query.clone());
        members.turn.set(members.turn.get() + 1);
        let turn = members.turn.get();
        let (Some(group_id), Some(query)) = (group, query) else { return self.show_members(Vec::new()) };
        let excluding: Vec<String> = self.content().mentions.into_iter().map(|m| m.uid).collect();
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            glib::timeout_future(Duration::from_millis(40)).await;
            if ui.compose.members.turn.get() != turn {
                return;
            }
            let found = match &ui.engine {
                Some(engine) => {
                    let command = Command::MentionCandidates { group_id, query, excluding };
                    engine.core.request_mention_candidates(command).await
                }
                None => {
                    let all = MentionCandidate { id: "-1".into(), name: "All".into(), avatar: None, is_all: true };
                    let model = ui.model.borrow();
                    let people = model.groups.member_cache.get(&group_id).cloned().unwrap_or_default();
                    let people: Vec<_> = [all].into_iter().chain(people).collect();
                    filter_mention_candidates(&people, &query, &excluding, &Default::default())
                }
            };
            if ui.compose.members.turn.get() == turn {
                ui.show_members(found);
            }
        });
    }

    fn show_members(self: &Rc<Self>, mut found: Vec<MentionCandidate>) {
        found.truncate(MOST);
        let members = &self.compose.members;
        members.list.remove_all();
        for m in &found {
            let line = gtk::Box::builder().spacing(10).height_request(ROW - 4).build();
            let name = if m.is_all { "Tất cả" } else { &m.name };
            let picture = if m.is_all {
                gtk::Label::builder()
                    .label("@")
                    .css_classes(["at"])
                    .valign(gtk::Align::Center)
                    .build()
                    .upcast::<gtk::Widget>()
            } else {
                rows::avatar(m.avatar.as_deref(), &m.name, 26, &self.images).upcast()
            };
            line.append(&picture);
            let text = column(0);
            text.set_valign(gtk::Align::Center);
            let label = rows::label(name, &["name"]);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&label);
            if m.is_all {
                text.append(&rows::label("Nhắc tất cả thành viên", &["small", "dim"]));
            }
            line.append(&text);
            // The keyboard stays in the field, whose arrows and Enter work this list.
            let row = gtk::ListBoxRow::builder().child(&line).focusable(false).build();
            let says =
                if m.is_all { "Nhắc tất cả thành viên".to_owned() } else { format!("Nhắc {}", m.name) };
            row.update_property(&[gtk::accessible::Property::Label(&says)]);
            members.list.append(&row);
        }
        members.root.set_visible(!found.is_empty());
        members.found.replace(found);
        members.list.select_row(members.list.row_at_index(0).as_ref());
        self.refresh_suggestions();
    }

    fn pick_member(self: &Rc<Self>, index: i32) {
        let chosen = usize::try_from(index).ok().and_then(|i| self.compose.members.found.borrow().get(i).cloned());
        if let Some(m) = chosen {
            self.insert_mention(&m.id, &m.name, m.is_all);
        }
    }

    /// Arrows, Tab, Enter and Escape while the list is open.
    pub(super) fn member_key(self: &Rc<Self>, key: gdk::Key) -> bool {
        let members = &self.compose.members;
        if !members.is_open() {
            return false;
        }
        match key {
            gdk::Key::Down => members.select(1),
            gdk::Key::Up => members.select(-1),
            gdk::Key::Tab | gdk::Key::Return | gdk::Key::KP_Enter => {
                self.pick_member(members.list.selected_row().map_or(0, |r| r.index()));
            }
            // The query stays known, so the list comes back only with the next letter.
            gdk::Key::Escape => {
                members.turn.set(members.turn.get() + 1);
                self.show_members(Vec::new());
            }
            _ => return false,
        }
        true
    }
}
