//! The icon in the system tray, for the desktops that have one (`org.kde.StatusNotifierItem`), and its menu
//! (`com.canonical.dbusmenu`). Without a tray it is simply not there. GTK 4 has nothing for this.

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib::{self, Variant};
use gtk::{gio, glib::variant::ObjectPath};

use crate::ui::Ui;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/StatusNotifierItem/Menu";

const XML: &str = r#"<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
    <method name="ProvideXdgActivationToken"><arg type="s" direction="in"/></method>
    <signal name="NewIcon"/>
    <signal name="NewToolTip"/>
  </interface>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/>
      <arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg type="ai" direction="in"/><arg type="as" direction="in"/><arg type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/>
      <arg type="u" direction="in"/>
    </method>
    <method name="EventGroup"><arg type="a(isvu)" direction="in"/><arg type="ai" direction="out"/></method>
    <method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
    <method name="AboutToShowGroup">
      <arg type="ai" direction="in"/><arg type="ai" direction="out"/><arg type="ai" direction="out"/>
    </method>
    <signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
  </interface>
</node>"#;

/// What the user wants of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    /// A click on the icon: opens the window, or closes the one in front.
    Toggle,
    Open,
    Quit,
}

/// The menu; the numbers of its lines start at 1, 0 is the menu itself.
const LINES: [(&str, Ask); 2] = [("Mở Olaz", Ask::Open), ("Thoát", Ask::Quit)];

#[derive(Default)]
pub(super) struct Indicator {
    unread: Rc<Cell<usize>>,
    /// The bus, once the icon is on it.
    bus: OnceCell<gio::DBusConnection>,
}

impl Indicator {
    /// A dot on the icon while a chat is unread, as many as they are in the tip.
    pub(super) fn count(&self, unread: usize) {
        self.unread.set(unread);
        for signal in ["NewIcon", "NewToolTip"] {
            let _ = self.bus.get().map(|bus| bus.emit_signal(None, ITEM_PATH, ITEM, signal, None));
        }
    }

    /// `ask` also gets the token with which Wayland lets the window come to the front.
    fn show(&self, bus: gio::DBusConnection, ask: impl Fn(Ask, Option<String>) + 'static) -> Result<(), glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(XML)?;
        let interface =
            |name| node.lookup_interface(name).ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, name));
        let token = Rc::new(Cell::new(None));
        let given = Rc::clone(&token);
        let ask = Rc::new(move |what| ask(what, given.take()));

        let unread = Rc::clone(&self.unread);
        let click = Rc::clone(&ask);
        bus.register_object(ITEM_PATH, &interface(ITEM)?)
            .property(move |_, _, _, _, name| icon_property(name, unread.get()))
            .method_call(move |_, _, _, _, method, args, call| {
                call.return_value(None);
                match method {
                    "ProvideXdgActivationToken" => token.set(args.child_value(0).get()),
                    "Activate" => click(Ask::Toggle),
                    _ => {}
                }
            })
            .build()?;
        bus.register_object(MENU_PATH, &interface(MENU)?)
            .property(|_, _, _, _, name| menu_property(name))
            .method_call(move |_, _, _, _, method, args, call| {
                match answer(method, &args) {
                    Some(answer) => call.return_value(Some(&answer)),
                    None => call.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "no such line"),
                }
                let events = match method {
                    "Event" => vec![args],
                    "EventGroup" => args.child_value(0).iter().collect(),
                    _ => Vec::new(),
                };
                events.iter().filter_map(clicked).for_each(|what| ask(what));
            })
            .build()?;
        // The tray may start later than Olaz, or start again.
        let _ = gio::bus_watch_name_on_connection(
            &bus,
            WATCHER,
            gio::BusNameWatcherFlags::NONE,
            |bus, _, _| {
                let (path, flags, own) = ((ITEM_PATH,).to_variant(), gio::DBusCallFlags::NONE, gio::Cancellable::NONE);
                let (to, name) = ("/StatusNotifierWatcher", "RegisterStatusNotifierItem");
                bus.call(Some(WATCHER), to, WATCHER, name, Some(&path), None, flags, -1, own, |said| {
                    if let Err(e) = said {
                        eprintln!("olaz: tray: {e}");
                    }
                });
            },
            |_, _| {},
        );
        let _ = self.bus.set(bus);
        Ok(())
    }
}

fn icon_property(name: &str, unread: usize) -> Variant {
    match name {
        "Category" => "Communications".to_variant(),
        "Id" => "app.olaz.linux".to_variant(),
        "Title" => "Olaz".to_variant(),
        "Status" => "Active".to_variant(),
        "IconName" => if unread > 0 { "app.olaz.linux-unread" } else { "app.olaz.linux" }.to_variant(),
        "ToolTip" => {
            let text = if unread > 0 { format!("{unread} cuộc trò chuyện chưa đọc") } else { String::new() };
            ("", Vec::<(i32, i32, Vec<u8>)>::new(), "Olaz", text).to_variant()
        }
        // The path is a valid one.
        "Menu" => ObjectPath::try_from(MENU_PATH).map_or_else(|_| ().to_variant(), |p| p.to_variant()),
        _ => false.to_variant(), // "ItemIsMenu"
    }
}

fn menu_property(name: &str) -> Variant {
    match name {
        "Version" => 3_u32.to_variant(),
        "TextDirection" => "ltr".to_variant(),
        "Status" => "normal".to_variant(),
        _ => Vec::<String>::new().to_variant(), // "IconThemePath"
    }
}

/// What a line of the menu looks like; `None` when there is no such line.
fn line(id: i32) -> Option<HashMap<&'static str, Variant>> {
    if id == 0 {
        return Some([("children-display", "submenu".to_variant())].into());
    }
    let (label, _) = LINES.get(usize::try_from(id - 1).ok()?)?;
    Some([("label", label.to_variant())].into())
}

/// The answer to a call to the menu.
fn answer(method: &str, args: &Variant) -> Option<Variant> {
    let ids = 0..=LINES.len() as i32;
    let id = || args.child_value(0).get::<i32>();
    Some(match method {
        "GetLayout" => {
            let id = id()?;
            let below = ids.filter(|below| id == 0 && *below > 0);
            let below = below.filter_map(|b| Some((b, line(b)?, Vec::<Variant>::new()).to_variant()));
            let layout = (id, line(id)?, below.collect::<Vec<_>>()).to_variant();
            Variant::tuple_from_iter([1_u32.to_variant(), layout])
        }
        "GetGroupProperties" => {
            let asked = args.child_value(0).get::<Vec<i32>>()?;
            // None asked for means all.
            let ids = ids.filter(|id| asked.is_empty() || asked.contains(id));
            (ids.filter_map(|id| Some((id, line(id)?))).collect::<Vec<_>>(),).to_variant()
        }
        "GetProperty" => (line(id()?)?.remove(args.child_value(1).str()?)?,).to_variant(),
        "EventGroup" => (Vec::<i32>::new(),).to_variant(),
        "AboutToShow" => (false,).to_variant(),
        "AboutToShowGroup" => (Vec::<i32>::new(), Vec::<i32>::new()).to_variant(),
        _ => ().to_variant(),
    })
}

/// What an event `(isvu)` of the menu asks for.
fn clicked(event: &Variant) -> Option<Ask> {
    let id = event.child_value(0).get::<i32>()?;
    let (_, ask) = LINES.get(usize::try_from(id - 1).ok()?)?;
    (event.child_value(1).str() == Some("clicked")).then_some(*ask)
}

impl Ui {
    pub(super) fn connect_indicator(self: &Rc<Self>) {
        let Some(bus) = self.window.application().and_then(|a| a.dbus_connection()) else { return };
        let weak = Rc::downgrade(self);
        let shown = self.app.indicator.show(bus, move |ask, token| {
            let Some(ui) = weak.upgrade() else { return };
            match ask {
                Ask::Toggle if ui.window_in_front() => ui.window.close(),
                Ask::Toggle | Ask::Open => {
                    if let Some(token) = token {
                        ui.window.set_startup_id(&token);
                    }
                    ui.window.present();
                }
                Ask::Quit => {
                    if let Some(app) = ui.window.application() {
                        app.activate_action("quit", None);
                    }
                }
            }
        });
        if let Err(e) = shown {
            eprintln!("olaz: tray: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::Duration;

    /// A tray that starts after Olaz: it is told of the icon, reads the menu and clicks.
    #[test]
    fn a_tray_finds_the_icon_and_its_menu() {
        let fake = crate::secret::tests::fake(false);
        let context = glib::MainContext::new();
        let run = async {
            let (olaz, tray) = (fake.connect(), fake.connect());
            let asked = Rc::new(RefCell::new(Vec::new()));
            let (indicator, seen) = (Indicator::default(), Rc::clone(&asked));
            indicator.show(olaz.clone(), move |ask, token| seen.borrow_mut().push((ask, token))).unwrap();

            let xml = r#"<node><interface name="org.kde.StatusNotifierWatcher">
                <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method></interface></node>"#;
            let node = gio::DBusNodeInfo::for_xml(xml).unwrap();
            let (found, mut icon) = tokio::sync::mpsc::unbounded_channel();
            tray.register_object("/StatusNotifierWatcher", &node.lookup_interface(WATCHER).unwrap())
                .method_call(move |_, sender, _, _, _, args, call| {
                    let path = args.child_value(0).get::<String>().unwrap();
                    found.send((sender.unwrap().to_owned(), path)).unwrap();
                    call.return_value(None);
                })
                .build()
                .unwrap();
            let _own =
                gio::bus_own_name_on_connection(&tray, WATCHER, gio::BusNameOwnerFlags::NONE, |_, _| {}, |_, _| {});
            let (name, at) = icon.recv().await.unwrap();
            assert_eq!(at, ITEM_PATH);

            let call = |path: &'static str, interface: &'static str, method: &'static str, args: Variant| {
                let flags = gio::DBusCallFlags::NONE;
                tray.call_future(Some(&name), path, interface, method, Some(&args), None, flags, 3000)
            };
            let read = |path, interface: &'static str| {
                let all = call(path, "org.freedesktop.DBus.Properties", "GetAll", (interface,).to_variant());
                async { all.await.unwrap().child_value(0).get::<HashMap<String, Variant>>().unwrap() }
            };
            assert_eq!(read(ITEM_PATH, ITEM).await["IconName"].str(), Some("app.olaz.linux"));
            indicator.count(3);
            let icon = read(ITEM_PATH, ITEM).await;
            assert_eq!(icon["IconName"].str(), Some("app.olaz.linux-unread"));
            assert_eq!(icon["ToolTip"].child_value(3).str(), Some("3 cuộc trò chuyện chưa đọc"));
            assert_eq!((icon.len(), icon["Menu"].str()), (8, Some(MENU_PATH)));
            assert_eq!(read(MENU_PATH, MENU).await.len(), 4);

            let none = Vec::<String>::new();
            let layout = call(MENU_PATH, MENU, "GetLayout", (0, -1, &none).to_variant()).await.unwrap();
            let lines = layout.child_value(1).child_value(2);
            let label = |i| lines.child_value(i).as_variant().unwrap().child_value(1);
            let labels = [0, 1].map(|i| label(i).get::<HashMap<String, Variant>>().unwrap()["label"].get::<String>());
            assert_eq!(labels, [Some("Mở Olaz".to_owned()), Some("Thoát".to_owned())]);
            let lines = call(MENU_PATH, MENU, "GetGroupProperties", (vec![2], &none).to_variant()).await.unwrap();
            assert_eq!(lines.child_value(0).n_children(), 1);
            // No such line: an error, not a crash.
            assert!(call(MENU_PATH, MENU, "GetLayout", (9, -1, &none).to_variant()).await.is_err());

            let event = |id: i32, what: &str| (id, what, 0.to_variant(), 0_u32).to_variant();
            call(ITEM_PATH, ITEM, "ProvideXdgActivationToken", ("t",).to_variant()).await.unwrap();
            call(ITEM_PATH, ITEM, "Activate", (0, 0).to_variant()).await.unwrap();
            call(MENU_PATH, MENU, "Event", event(1, "hovered")).await.unwrap();
            call(MENU_PATH, MENU, "Event", event(1, "clicked")).await.unwrap();
            let group = Variant::tuple_from_iter([Variant::array_from_iter_with_type(
                &event(2, "clicked").type_().to_owned(),
                [event(2, "clicked")],
            )]);
            call(MENU_PATH, MENU, "EventGroup", group).await.unwrap();
            let expected = [(Ask::Toggle, Some("t".to_owned())), (Ask::Open, None), (Ask::Quit, None)];
            assert_eq!(*asked.borrow(), expected);
        };
        context
            .with_thread_default(|| {
                context.block_on(async { glib::future_with_timeout(Duration::from_secs(20), run).await.unwrap() });
            })
            .unwrap();
    }
}
