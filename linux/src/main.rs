//! Olaz for Linux: a GTK4 window over `olaz-core`. See `README.md` for what works and how to run it.

mod demo;
mod download;
mod engine;
mod host;
mod model;
mod picture;
mod ui;
mod upload;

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
olaz [--demo] [--look olaz|telegram|gnome] [--dark|--light]

  --demo          made-up conversations; no account, no network
  --look NAME     olaz (default, like the macOS app), telegram, gnome
  --bench-scroll  demo with 5,000 messages: scrolls to the top and prints frame times
";

pub struct Options {
    pub demo: bool,
    pub bench: bool,
    pub login_preview: bool,
    pub look: ui::Look,
    pub scheme: adw::ColorScheme,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut out = Options {
        demo: false,
        bench: false,
        login_preview: false,
        look: ui::Look::Olaz,
        scheme: adw::ColorScheme::Default,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => out.demo = true,
            "--demo-login" => (out.demo, out.login_preview) = (true, true),
            "--bench-scroll" => (out.demo, out.bench) = (true, true),
            "--dark" => out.scheme = adw::ColorScheme::ForceDark,
            "--light" => out.scheme = adw::ColorScheme::ForceLight,
            "--look" => {
                let name = args.next().unwrap_or_default();
                out.look = ui::Look::parse(&name).ok_or_else(|| format!("unknown look '{name}'\n\n{HELP}"))?;
            }
            _ => return Err(HELP.to_owned()),
        }
    }
    Ok(out)
}

/// `$XDG_DATA_HOME/olaz`, usually `~/.local/share/olaz`.
fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("olaz")
}

fn main() -> gtk::glib::ExitCode {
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
        if let Some(window) = app.active_window() {
            return window.present();
        }
        ui::open(app, &options);
    });
    app.run_with_args::<&str>(&[])
}
