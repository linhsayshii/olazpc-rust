//! The arrows beside the microphone and camera buttons of a call: which device of this machine to use. A choice holds at
//! once and for the calls after it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gtk::prelude::*;
use gtk::{gio, glib, pango};
use olaz_call_devices::{CallDevices, Device, DeviceKind};

use super::call::CallWindow;
use super::parts::column;
use super::{Ui, rows};
use crate::prefs::Prefs;

const SOUND: &[DeviceKind] = &[DeviceKind::Microphone, DeviceKind::Speaker];
const CAMERA: &[DeviceKind] = &[DeviceKind::Camera];

fn title(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Microphone => "Micro",
        DeviceKind::Speaker => "Loa",
        DeviceKind::Camera => "Camera",
    }
}

fn key(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Microphone => "olaz.callMicrophone",
        DeviceKind::Speaker => "olaz.callSpeaker",
        DeviceKind::Camera => "olaz.callCamera",
    }
}

fn chosen(prefs: &Prefs, kind: DeviceKind) -> Option<String> {
    prefs.text(key(kind)).filter(|id| !id.is_empty())
}

/// What was chosen in an earlier run.
pub(super) fn restore(prefs: &Prefs, devices: &CallDevices) {
    for kind in SOUND.iter().chain(CAMERA) {
        devices.choose(*kind, chosen(prefs, *kind));
    }
}

/// The arrows for the microphone (with the loudspeaker) and for the camera.
pub(super) fn arrows() -> [gtk::MenuButton; 2] {
    ["Chọn micro và loa", "Chọn camera"].map(|tip| {
        let arrow = gtk::MenuButton::builder()
            .icon_name("pan-up-symbolic")
            .tooltip_text(tip)
            .direction(gtk::ArrowType::Up)
            .valign(gtk::Align::Center)
            .css_classes(["device-arrow"])
            .build();
        arrow.update_property(&[gtk::accessible::Property::Label(tip)]);
        arrow
    })
}

impl Ui {
    pub(super) fn connect_devices(self: &Rc<Self>, call: &Rc<CallWindow>) {
        self.read_all_devices();
        for (arrow, kinds) in call.arrows.iter().zip([SOUND, CAMERA]) {
            let (ui, call) = (Rc::downgrade(self), Rc::downgrade(call));
            // Built each time: devices come and go.
            arrow.set_create_popup_func(move |arrow| {
                let (Some(ui), Some(call)) = (ui.upgrade(), call.upgrade()) else { return };
                let content = column(4);
                let popover = gtk::Popover::builder().child(&content).css_classes(["olaz-call-devices"]).build();
                arrow.set_popover(Some(&popover));
                log_first_picture(&popover);
                for kind in kinds {
                    content.append(&rows::label(title(*kind), &["heading"]));
                    let list = column(0);
                    content.append(&list);
                    ui.list_devices(&call, *kind, &list, &popover);
                }
            });
        }
    }

    /// When Olaz starts, so that a call has its lists from the first moment, and with each call, as devices come and go.
    pub(super) fn read_all_devices(self: &Rc<Self>) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            for kind in SOUND.iter().chain(CAMERA) {
                ui.read_devices(*kind).await;
            }
        });
    }

    /// Asks the system for the devices of `kind`, which can take a second. True when they are not the known ones.
    async fn read_devices(self: &Rc<Self>, kind: DeviceKind) -> bool {
        let devices = self.engine.as_ref().map(|e| e.devices.clone());
        let started = Instant::now();
        let list = move || devices.map_or_else(|| demo_devices(kind), |devices| devices.list(kind));
        let Ok(found) = gio::spawn_blocking(list).await else { return false };
        tracing::info!("devices: {kind:?} count={} ms={}", found.len(), started.elapsed().as_millis());
        let found = Some(found);
        self.devices_known.borrow_mut()[kind as usize].replace(found.clone().unwrap_or_default()) != found
    }

    /// Shows what is known at once, and what the system says when it differs.
    fn list_devices(self: &Rc<Self>, call: &Rc<CallWindow>, kind: DeviceKind, list: &gtk::Box, popover: &gtk::Popover) {
        self.show_devices(call, kind, list, popover);
        let (ui, call, list, popover) = (Rc::clone(self), Rc::clone(call), list.clone(), popover.downgrade());
        glib::spawn_future_local(async move {
            if ui.read_devices(kind).await
                && let Some(popover) = popover.upgrade()
            {
                ui.show_devices(&call, kind, &list, &popover);
            }
        });
    }

    fn show_devices(self: &Rc<Self>, call: &Rc<CallWindow>, kind: DeviceKind, list: &gtk::Box, popover: &gtk::Popover) {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        let found = self.devices_known.borrow()[kind as usize].clone().unwrap_or_default();
        // One that is unplugged does not count: the call uses the default then.
        let now = chosen(&self.prefs, kind).filter(|id| found.iter().any(|d| d.id == *id));
        let none = Device { id: String::new(), name: "Theo hệ thống".to_owned() };
        let mut first: Option<gtk::CheckButton> = None;
        for device in std::iter::once(none).chain(found) {
            let name = rows::label(&device.name, &[]);
            name.set_ellipsize(pango::EllipsizeMode::Middle);
            name.set_max_width_chars(38);
            name.set_tooltip_text(Some(&device.name));
            let choice = gtk::CheckButton::builder().child(&name).build();
            choice.set_group(first.as_ref());
            choice.set_active(device.id == now.as_deref().unwrap_or_default());
            choice.update_property(&[gtk::accessible::Property::Label(&device.name)]);
            let (ui, call, popover) = (Rc::downgrade(self), Rc::downgrade(call), popover.downgrade());
            choice.connect_toggled(move |choice| {
                if let (true, Some(ui), Some(call)) = (choice.is_active(), ui.upgrade(), call.upgrade()) {
                    ui.choose_device(&call, kind, &device.id);
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                }
            });
            list.append(&choice);
            first.get_or_insert(choice);
        }
    }

    fn choose_device(self: &Rc<Self>, call: &Rc<CallWindow>, kind: DeviceKind, id: &str) {
        self.prefs.set(key(kind), id);
        let id = Some(id.to_owned()).filter(|id| !id.is_empty());
        let devices = self.engine.as_ref().map(|e| e.devices.clone());
        let (ui, call) = (Rc::clone(self), Rc::clone(call));
        glib::spawn_future_local(async move {
            if let Some(devices) = devices {
                // Up to three seconds: a new camera has to give its first picture.
                let _ = gio::spawn_blocking(move || devices.choose(kind, id)).await;
            }
            if kind == DeviceKind::Camera {
                ui.retry_camera(&call);
            }
        });
    }
}

/// How long the first picture of the list took: a new surface can wait for the graphics driver.
fn log_first_picture(popover: &gtk::Popover) {
    let clicked = Instant::now();
    popover.connect_map(move |popover| {
        let Some(clock) = popover.frame_clock() else { return };
        let handler = Rc::new(Cell::new(None));
        let own = Rc::clone(&handler);
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = own.take() {
                clock.disconnect(id);
                tracing::info!("devices: list drawn ms={}", clicked.elapsed().as_millis());
            }
        });
        handler.set(Some(id));
    });
}

fn demo_devices(kind: DeviceKind) -> Vec<Device> {
    let names: &[&str] = match kind {
        DeviceKind::Microphone => &["Micro của máy", "Tai nghe Bluetooth"],
        DeviceKind::Speaker => {
            &["Loa của máy", "Tai nghe Bluetooth", "HDMI / DisplayPort 2 của màn hình ngoài 27 inch"]
        }
        DeviceKind::Camera => &["FaceTime HD Camera", "Camera iPhone"],
    };
    names.iter().map(|name| Device { id: (*name).to_owned(), name: (*name).to_owned() }).collect()
}
