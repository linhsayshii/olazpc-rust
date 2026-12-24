//! Olaz for Linux: a GTK4 window over `olaz-core`. See `README.md` for what works and how to run it.

mod agent;
mod call;
mod data;
mod demo;
mod download;
mod engine;
mod host;
mod model;
mod picture;
mod prefs;
mod secret;
mod ui;
mod upload;
mod video;
mod watchdog;

use std::path::PathBuf;

use adw::prelude::*;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

const HELP: &str = "\
olaz [--demo] [--dark|--light]

  --demo          made-up conversations; no account, no network
  --demo-login    demo that starts at the login page
  --demo-call     demo with a video call coming in
  --mcp           joins an AI agent (Claude Code, Codex) to the running Olaz; the agent starts it itself
  --bench-scroll  demo with 5,000 messages: scrolls both lists and prints frame times
  --bench-memory  demo with chats full of pictures: goes through them and prints how much memory is in use
";

pub struct Options {
    pub demo: bool,
    pub bench: bool,
    pub bench_memory: bool,
    pub login_preview: bool,
    pub call_preview: bool,
    pub scheme: adw::ColorScheme,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let scheme = adw::ColorScheme::Default;
    let mut out =
        Options { demo: false, bench: false, bench_memory: false, login_preview: false, call_preview: false, scheme };
    for arg in args {
        match arg.as_str() {
            "--demo" => out.demo = true,
            "--demo-login" => (out.demo, out.login_preview) = (true, true),
            "--demo-call" => (out.demo, out.call_preview) = (true, true),
            "--bench-scroll" => (out.demo, out.bench) = (true, true),
            "--bench-memory" => (out.demo, out.bench_memory) = (true, true),
            "--dark" => out.scheme = adw::ColorScheme::ForceDark,
            "--light" => out.scheme = adw::ColorScheme::ForceLight,
            _ => return Err(HELP.to_owned()),
        }
    }
    Ok(out)
}

/// `$XDG_DATA_HOME/olaz`, usually `~/.local/share/olaz`.
fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("olaz")
}

/// GTK 4.24 tells the compositor that no part of the window wants blur, and Hyprland 0.56 then leaves it out even where
/// the user's rules make the window see-through. Without this protocol the compositor decides, as for other windows.
/// The comma-separated list may hold the user's own entries; an empty entry would make GTK print its help.
fn without_background_effect(disabled: Option<String>) -> String {
    let own = "ext_background_effect_manager_v1".to_owned();
    disabled.filter(|d| !d.is_empty()).map_or(own.clone(), |d| format!("{own},{d}"))
}

/// Blocks of this size and more go back to the system as soon as they are free. glibc starts with this size too, but
/// raises it to that of the largest block freed so far: after the first photo, all others would come from the heap,
/// which holds on to what is free.
const OWN_BLOCK: i32 = 128 << 10;

fn main() -> gtk::glib::ExitCode {
    // Before anything of GTK: an agent may start this without a display.
    if std::env::args().nth(1).as_deref() == Some("--mcp") {
        return match olaz_agent::pipe(&data_dir(), std::io::stdin(), std::io::stdout()) {
            Ok(()) => gtk::glib::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Olaz chưa mở, hoặc chưa bật Cài đặt ▸ Agent ({e})");
                gtk::glib::ExitCode::FAILURE
            }
        };
    }
    if let (Some("--bench-pictures"), Some(dir)) = (std::env::args().nth(1).as_deref(), std::env::args().nth(2)) {
        return demo::pictures::write(dir.as_ref())
            .map_or(gtk::glib::ExitCode::FAILURE, |()| gtk::glib::ExitCode::SUCCESS);
    }
    // Memory in pages of 4 KB, not of 2 MB: with the large ones, which glibc 2.43 asks for on ARM and some systems give to
    // every program, an area that is nearly empty takes 2 MB, and the program 40 MB more.
    // SAFETY: both only set how this program gets its memory from here on.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, OWN_BLOCK);
        libc::prctl(libc::PR_SET_THP_DISABLE, 1_u64, 0_u64, 0_u64, 0_u64);
    }
    const DISABLED: &str = "GDK_WAYLAND_DISABLE";
    let disabled = without_background_effect(std::env::var(DISABLED).ok());
    // SAFETY: the first thing in `main`, before GTK reads it and before there is another thread.
    unsafe { std::env::set_var(DISABLED, disabled) };
    // The call crates report here why a call failed; never what was said or to whom.
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    let options = match parse(std::env::args().skip(1)) {
        Ok(options) => std::rc::Rc::new(options),
        Err(text) => {
            eprintln!("{text}");
            return gtk::glib::ExitCode::FAILURE;
        }
    };
    // Two processes on one store and one session would fight, so the real app is a single instance.
    let flags = if options.demo { gtk::gio::ApplicationFlags::NON_UNIQUE } else { gtk::gio::ApplicationFlags::empty() };
    let app = adw::Application::builder().application_id("app.olaz.linux").flags(flags).build();
    app.connect_activate(move |app| {
        // Closed windows live on for the notifications; the main one is the only `ApplicationWindow`.
        if let Some(window) = app.windows().into_iter().find(|w| w.is::<adw::ApplicationWindow>()) {
            return window.present();
        }
        ui::open(app, &options);
    });
    watchdog::start();
    app.run_with_args::<&str>(&[])
}

#[cfg(test)]
mod tests {
    use super::without_background_effect;

    #[test]
    fn blur_is_left_to_the_compositor() {
        let own = "ext_background_effect_manager_v1";
        assert_eq!(without_background_effect(None), own);
        assert_eq!(without_background_effect(Some(String::new())), own);
        assert_eq!(without_background_effect(Some("xdg_wm_dialog_v1".into())), format!("{own},xdg_wm_dialog_v1"));
    }
}
