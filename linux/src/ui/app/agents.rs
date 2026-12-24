//! Settings ▸ "Agent": which chats AI agents may use over MCP, how much they may send, and what they did.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_agent::{Access, News};
use olaz_core::Phase;
use olaz_core::conversations::ConversationSummary;

use super::settings::{setting, wrapped};
use crate::ui::{Ui, parts, rows};

const ON: &str = "olaz.agent";
/// Agents may send files out of this folder.
const FOLDER: &str = "olaz.agentFolder";
const PER_MINUTE: &str = "olaz.agentPerMinute";
const LIMITS: [(usize, &str); 5] = [
    (0, "Chỉ đọc, không gửi"),
    (5, "5 tin mỗi phút"),
    (10, "10 tin mỗi phút"),
    (20, "20 tin mỗi phút"),
    (30, "30 tin mỗi phút"),
];
const USUAL: usize = 5;
/// How many of the last things agents did are shown before "Xem tất cả".
const FEW: usize = 10;
/// How each agent is told to start Olaz: its name, what is copied, and what to do with that where it is not a command.
const SETUPS: [(&str, &str, Option<&str>); 5] = [
    ("Claude Code", "claude mcp add --scope user olaz -- olaz --mcp", None),
    (
        "Claude (ứng dụng)",
        r#"{
  "mcpServers": {
    "olaz": { "command": "olaz", "args": ["--mcp"] }
  }
}"#,
        Some(
            "Trong Claude, mở Settings ▸ Developer ▸ Edit Config, dán đoạn JSON vào tệp, lưu rồi mở lại Claude. \
             Tệp đã có nội dung thì chỉ thêm phần còn thiếu.",
        ),
    ),
    ("Codex", "codex mcp add olaz -- olaz --mcp", None),
    ("Antigravity", "agy mcp add olaz -- olaz --mcp", None),
    ("Hermes Agent", "hermes mcp add olaz --command olaz --args --mcp", None),
];

struct Done {
    at_ms: i64,
    agent: String,
    chat: Option<String>,
    what: String,
}

#[derive(Default)]
pub(super) struct AgentTab {
    /// Its own: each thing an agent does would draw the other tabs again too.
    rev: Cell<u32>,
    /// What the engine was told last.
    told: RefCell<Option<Access>>,
    here: RefCell<BTreeMap<u64, String>>,
    /// The last things agents did, newest first. Kept in memory only.
    done: RefCell<VecDeque<Done>>,
    /// "Xem tất cả" was pressed.
    every: Cell<bool>,
}

/// The chats are the account's: another one that signs in here starts with none.
fn chats_key(account: &str) -> String {
    format!("olaz.agentChats.{account}")
}

impl Ui {
    fn agent_limit(&self) -> usize {
        let kept = self.prefs.get(PER_MINUTE).and_then(|v| usize::try_from(v.as_u64()?).ok());
        kept.filter(|n| LIMITS.iter().any(|l| l.0 == *n)).unwrap_or(USUAL)
    }

    fn agent_folder(&self) -> Option<PathBuf> {
        self.prefs.text(FOLDER).map(Into::into)
    }

    fn agent_chat_ids(&self, account: &str) -> BTreeSet<String> {
        let kept = self.prefs.get(&chats_key(account));
        let ids = kept.as_ref().and_then(|v| v.as_array()).into_iter().flatten();
        ids.filter_map(|id| id.as_str()).map(str::to_owned).collect()
    }

    /// The picked chats that are not hidden; none until it is known which are.
    fn agent_chats(&self) -> Vec<ConversationSummary> {
        let model = self.model.borrow();
        let Some(me) = model.session.profile.as_ref().filter(|_| model.flags.hidden_known) else { return Vec::new() };
        let picked = self.agent_chat_ids(&me.user_id);
        let chats = model.conversations.iter().filter(|c| picked.contains(&c.id) && !model.flags.is_hidden(&c.id));
        chats.cloned().collect()
    }

    /// Tells the engine what agents may do now. Runs after every change, so it compares first.
    pub(in crate::ui) fn share_agents(&self) {
        let access = self.prefs.bool(ON, false).then(|| {
            let ready = {
                let model = self.model.borrow();
                let me = model.session.profile.as_ref().map(|p| p.user_id.clone());
                me.filter(|_| model.session.phase == Phase::Ready && model.flags.hidden_known)
            };
            Access {
                chats: if ready.is_some() { self.agent_chats() } else { Vec::new() },
                store: ready.and_then(|me| crate::host::store_path(&crate::data_dir(), &me)),
                locked: self.is_locked(),
                per_minute: self.agent_limit(),
                folder: self.agent_folder(),
            }
        });
        let told = &self.app.settings.agents.told;
        if *told.borrow() != access {
            told.replace(access.clone());
            if let Some(engine) = &self.engine {
                engine.agents.allow(access);
            }
        }
    }

    pub(in crate::ui) fn on_agent(self: &Rc<Self>, news: News) {
        let tab = &self.app.settings.agents;
        match news {
            News::Came(guest, name) => {
                self.show_toast(&format!("{name} vừa kết nối vào Olaz"));
                tab.here.borrow_mut().insert(guest, name);
            }
            News::Went(guest) => drop(tab.here.borrow_mut().remove(&guest)),
            News::Did { guest, agent, chat, what } => {
                // Newer agents say their name with each request, not when they connect.
                if let Some(name) = tab.here.borrow_mut().get_mut(&guest) {
                    name.clone_from(&agent);
                }
                let mut done = tab.done.borrow_mut();
                // An agent that keeps asking the same fills one line.
                if done.front().is_some_and(|d| (&d.agent, &d.chat, &d.what) == (&agent, &chat, &what)) {
                    done.pop_front();
                }
                done.push_front(Done { at_ms: crate::now_ms(), agent, chat, what });
                done.truncate(50);
            }
            News::Failed(text) => self.show_toast(&text),
        }
        tab.rev.set(tab.rev.get().wrapping_add(1));
        self.refresh_settings();
    }

    pub(super) fn agents_key(&self) -> String {
        let chats: Vec<_> = self.agent_chats().into_iter().map(|c| (c.id, c.name, c.avatar)).collect();
        let rev = self.app.settings.agents.rev.get();
        format!("{rev} {:?} {chats:?}", self.model.borrow().session.profile.is_some())
    }

    pub(super) fn draw_agents(self: &Rc<Self>, page: &gtk::Box) {
        let on = self.prefs.bool(ON, false);
        let list = parts::list(page);
        self.switch(
            &list,
            "Cho agent dùng Olaz",
            "Claude, Codex, Antigravity, Hermes Agent và các agent hỗ trợ MCP trên máy này nhắn tin được bằng tài khoản của bạn, trong những \
             cuộc trò chuyện bạn chọn.",
            Some(on),
            |ui, on| {
                ui.keep(ON, on);
                ui.share_agents();
                ui.settings_changed();
                if on && ui.engine.is_none() {
                    ui.demo_agent();
                }
            },
        );
        if !on {
            return;
        }
        let limit = self.agent_limit();
        self.choice(
            &list,
            "Agent được gửi",
            "Olaz không hỏi lại trước khi gửi. Tính chung tin nhắn, tệp và cảm xúc của mọi agent.",
            &LIMITS.map(|l| l.1),
            LIMITS.iter().position(|l| l.0 == limit),
            |ui, i| {
                ui.keep(PER_MINUTE, LIMITS.get(i).map_or(USUAL, |l| l.0));
                ui.share_agents();
            },
        );
        let note = wrapped(
            "Tin nhắn agent đọc, kể cả tin mã hóa đầu cuối, được gửi tới dịch vụ AI của agent đó. Người nhắn cho bạn có \
             thể viết tin để lừa agent làm theo ý họ.",
            &["small", "dim", "foot"],
        );
        page.append(&note);

        let add = parts::link_button("Thêm");
        add.set_sensitive(self.model.borrow().flags.hidden_known);
        self.on_click(&add, |ui| ui.pick_agent_chats());
        let list = parts::section(page, "Cuộc trò chuyện agent được dùng", Some(add));
        let chats = self.agent_chats();
        if chats.is_empty() {
            setting(&list, "", "Chưa chọn cuộc trò chuyện nào", None);
        }
        for chat in chats {
            let id = chat.id.clone();
            let out = self.press("Bỏ", move |ui| {
                ui.change_agent_chats(|picked| {
                    picked.remove(&id);
                });
            });
            let row = setting(&list, &chat.name, "", Some(out.upcast_ref()));
            out.update_property(&[gtk::accessible::Property::Label(&format!("Bỏ {}", chat.name))]);
            row.prepend(&rows::avatar(chat.avatar.as_deref(), &chat.name, 30, &self.images));
        }

        let folder = self.agent_folder();
        let pick = parts::link_button(if folder.is_some() { "Đổi" } else { "Chọn thư mục" });
        self.on_click(&pick, |ui| ui.pick_agent_folder());
        let list = parts::section(page, "Thư mục agent được lấy tệp để gửi", Some(pick));
        if let Some(folder) = folder {
            let out = self.press("Bỏ", |ui| ui.set_agent_folder(None));
            out.update_property(&[gtk::accessible::Property::Label("Bỏ thư mục")]);
            setting(&list, &folder.to_string_lossy(), "", Some(out.upcast_ref()));
        } else {
            setting(&list, "", "Chưa chọn thư mục nào, agent không gửi được tệp", None);
        }
        let note = "Agent gửi được mọi tệp trong thư mục này và các thư mục con, trừ tệp ẩn. Nên chọn một thư mục riêng, \
                    chỉ để những tệp bạn muốn gửi.";
        page.append(&wrapped(note, &["small", "dim", "foot"]));

        let list = parts::section(page, "Kết nối", None);
        for (agent, text, note) in SETUPS {
            let copy = self.press("Sao chép", move |ui| {
                ui.window.clipboard().set_text(text);
                ui.settings_say("Đã sao chép");
            });
            setting(&list, agent, note.unwrap_or(text), Some(copy.upcast_ref()));
        }
        setting(&list, "Agent khác", "Thêm một máy chủ MCP với lệnh olaz và tham số --mcp", None);
        let here = self.app.settings.agents.here.borrow();
        let names: Vec<_> = here.values().map(String::as_str).collect();
        let names = if names.is_empty() { "Chưa có agent nào".to_owned() } else { names.join(", ") };
        setting(&list, "Đang kết nối", &names, None);
        let how = "Với các lệnh: dán vào Terminal và chạy một lần, trong lúc Olaz đang mở.";
        page.append(&wrapped(how, &["small", "dim", "foot"]));

        // The name of a hidden chat is not told.
        let done: Vec<(String, String)> = {
            let model = self.model.borrow();
            let done = self.app.settings.agents.done.borrow();
            let seen = done.iter().filter_map(|d| {
                let chat = match &d.chat {
                    Some(id) if model.flags.is_hidden(id) => return None,
                    Some(id) => model.conversation(id).map(|c| c.name.clone()),
                    None => None,
                };
                let time = rows::local(d.at_ms).and_then(|t| t.format("%H:%M").ok()).map(String::from);
                let parts = [time, Some(d.agent.clone()), chat];
                Some((d.what.clone(), parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")))
            });
            seen.collect()
        };
        if !done.is_empty() {
            let every = self.app.settings.agents.every.get();
            let more = (done.len() > FEW).then(|| {
                let button = parts::link_button(if every { "Thu gọn" } else { "Xem tất cả" });
                // Keeps the focus when the tab is drawn anew.
                button.set_widget_name("every-doing");
                self.on_click(&button, move |ui| {
                    ui.app.settings.agents.every.set(!every);
                    ui.settings_changed();
                });
                button
            });
            let list = parts::section(page, "Agent vừa làm", more);
            let shown = done.iter().take(if every { usize::MAX } else { FEW });
            shown.for_each(|(what, detail)| drop(setting(&list, what, detail, None)));
        }
    }

    fn pick_agent_chats(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(over) = ui.settings_over() else { return };
            let choices = {
                let (model, now) = (ui.model.borrow(), ui.agent_chats());
                let free = |c: &&ConversationSummary| {
                    !model.flags.is_hidden(&c.id) && now.iter().all(|picked| picked.id != c.id)
                };
                let choice = |c: &ConversationSummary| parts::Choice {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    avatar: c.avatar.clone(),
                };
                model.conversations.iter().filter(free).map(choice).collect()
            };
            let ask = parts::Pick {
                title: "Cho agent dùng",
                search: "Tìm cuộc trò chuyện",
                hint: "Chọn cuộc trò chuyện",
                empty: "Không còn cuộc trò chuyện nào",
                yes: "Thêm",
                limit: usize::MAX,
            };
            if let Some(ids) = ui.pick_over(&over, ask, choices).await {
                ui.change_agent_chats(|picked| picked.extend(ids));
            }
        });
    }

    fn pick_agent_folder(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(over) = ui.settings_over() else { return };
            let dialog = gtk::FileDialog::builder().title("Thư mục agent được lấy tệp để gửi").modal(true).build();
            // An error is the user closing the dialog.
            let Ok(picked) = dialog.select_folder_future(Some(&over)).await else { return };
            match picked.path().and_then(|p| p.into_os_string().into_string().ok()) {
                Some(folder) => ui.set_agent_folder(Some(folder)),
                None => ui.settings_say("Không dùng được thư mục này"),
            }
        });
    }

    fn set_agent_folder(self: &Rc<Self>, folder: Option<String>) {
        self.keep(FOLDER, folder);
        self.share_agents();
        self.settings_changed();
    }

    fn change_agent_chats(self: &Rc<Self>, change: impl FnOnce(&mut BTreeSet<String>)) {
        let account = self.model.borrow().session.profile.as_ref().map(|p| p.user_id.clone());
        let Some(account) = account else { return };
        let mut picked = self.agent_chat_ids(&account);
        change(&mut picked);
        self.keep(&chats_key(&account), picked.into_iter().collect::<Vec<_>>());
        self.share_agents();
        self.settings_changed();
    }

    /// What the page looks like with an agent at work.
    fn demo_agent(self: &Rc<Self>) {
        let first = self.model.borrow().conversations.first().map(|c| c.id.clone());
        self.on_agent(News::Came(0, "Claude Code".to_owned()));
        for (chat, what) in [(None, "Xem danh sách cuộc trò chuyện"), (first, "Đọc tin nhắn")] {
            self.on_agent(News::Did { guest: 0, agent: "Claude Code".to_owned(), chat, what: what.to_owned() });
        }
    }
}
