//! The look of the macOS Olaz: colours here, sizes and shapes in `style.css`.

use gtk::gdk::RGBA;

use crate::prefs::Prefs;

/// Corner radius of a bubble, and between two bubbles of one run.
pub const BUBBLE: (f32, f32) = (18.0, 6.0);

/// An accent of the Mac's `OlazAccent`: key in the settings, title, colour by day and by night, links on a dark bubble.
pub const ACCENTS: [(&str, &str, &str, &str, &str); 7] = [
    ("blue", "Xanh dương", "#0068FF", "#0A74FF", "#6CA8FF"),
    ("teal", "Xanh ngọc", "#009EB3", "#009EB3", "#4CC9DA"),
    ("indigo", "Chàm", "#5C57D6", "#5C57D6", "#A5A1F5"),
    ("pink", "Hồng", "#ED407A", "#ED407A", "#FF8AB0"),
    ("orange", "Cam", "#F5801A", "#F5801A", "#FFAE66"),
    ("green", "Xanh lá", "#29A854", "#29A854", "#6FD592"),
    ("graphite", "Than chì", "#6E737D", "#6E737D", "#B4B9C2"),
];

/// Size of the text of messages: key, title, scale.
pub const TEXT_SIZES: [(&str, &str, f64); 4] =
    [("small", "Nhỏ", 0.92), ("standard", "Vừa", 1.0), ("large", "Lớn", 1.12), ("extraLarge", "Rất lớn", 1.26)];

/// Key, title, picture.
pub const WALLPAPERS: [(&str, &str, &str); 5] = [
    ("none", "Không", ""),
    ("mist", "Sương", "wallpaper-mist"),
    ("silk", "Lụa", "wallpaper-silk"),
    ("lotus", "Sen", "wallpaper-lotus"),
    ("night", "Đêm", "wallpaper-night"),
];

/// What the user chose in Cài đặt ▸ Giao diện, as places in the tables above.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub accent: usize,
    pub text: usize,
    /// `None`: mist by day, night at night.
    pub wallpaper: Option<usize>,
    /// "Nền trong suốt": the desktop shows through the grounds, never through text, pictures and bubbles.
    pub see_through: bool,
}

/// The setting of [`Look::see_through`].
pub const SEE_THROUGH: &str = "olaz.seeThrough";

thread_local!(static LOOK: std::cell::Cell<Look> = const { std::cell::Cell::new(Look { accent: 0, text: 1, wallpaper: None, see_through: false }) });

pub fn look() -> Look {
    LOOK.get()
}

/// Reads the look from the settings; the caller draws the window again.
pub fn set_look(prefs: &Prefs) {
    let place = |key: &str, keys: &[&str]| {
        let chosen = prefs.text(key)?;
        keys.iter().position(|k| *k == chosen)
    };
    LOOK.set(Look {
        accent: place("olaz.accent", &ACCENTS.map(|a| a.0)).unwrap_or(0),
        text: place("olaz.textSize", &TEXT_SIZES.map(|t| t.0)).unwrap_or(1),
        wallpaper: place("olaz.wallpaper", &WALLPAPERS.map(|w| w.0)),
        see_through: prefs.bool(SEE_THROUGH, false),
    });
}

/// The place in [`WALLPAPERS`] of the picture behind the chat.
pub fn wallpaper_now(dark: bool) -> usize {
    look().wallpaper.unwrap_or(if dark { 4 } else { 1 })
}

pub fn wallpaper(dark: bool) -> &'static str {
    WALLPAPERS[wallpaper_now(dark)].2
}

fn accent(dark: bool) -> &'static str {
    let accent = ACCENTS[look().accent];
    if dark { accent.3 } else { accent.2 }
}

pub fn fill(mine: bool, dark: bool) -> RGBA {
    let hex = match (mine, dark) {
        (true, _) => accent(false),
        (false, false) => "#E9E9EB",
        (false, true) => "#3B3B3B",
    };
    RGBA::parse(hex).unwrap_or(RGBA::BLUE)
}

/// Link colour on a bubble, as Pango markup.
pub fn link(mine: bool, dark: bool) -> &'static str {
    match (mine, dark) {
        (true, _) => "#FFFFFF",
        (false, false) => accent(false),
        (false, true) => ACCENTS[look().accent].4,
    }
}

const COLORS: &[(&str, &str, &str)] = &[
    ("o_side", "#EDEFF2", "#26282C"),
    ("o_list", "#FAFBFC", "#1F2124"),
    ("o_chat", "#FFFFFF", "#1A1B1E"),
    ("o_bar", "alpha(#FFFFFF,0.86)", "alpha(#22262B,0.86)"),
    ("o_field", "#FFFFFF", "#2E3136"),
    ("o_line", "alpha(#081B3A,0.10)", "alpha(#FFFFFF,0.09)"),
    ("o_text", "#081B3A", "#F2F3F5"),
    ("o_dim", "alpha(#081B3A,0.58)", "alpha(#FFFFFF,0.58)"),
    ("o_theirs", "#E9E9EB", "#3B3B3B"),
    ("o_mine", "#FFFFFF", "#FFFFFF"),
];

/// Grounds of libadwaita's own surfaces, by day and by night; the text on them is `o_text`.
const SURFACES: &[(&str, &str, &str)] = &[
    ("window", "#FAFAFA", "#242424"),
    ("view", "#FFFFFF", "#1E1E1E"),
    ("headerbar", "#FFFFFF", "#303030"),
    ("sidebar", "#EBEBEB", "#303030"),
    ("card", "#FFFFFF", "rgba(255,255,255,0.08)"),
    ("dialog", "#FAFAFA", "#383838"),
    ("popover", "#FFFFFF", "#383838"),
];

/// libadwaita's surface colours, which its lists, menus and dialogs give to the text in them. Desktops that make a theme
/// from the wallpaper write them into the user's gtk.css, and GTK reads that file only at launch: after a change between
/// light and dark the text kept the old colour. So Olaz sets them itself, above that file.
/// `variables`: GTK 4.16 and later, where a theme may set the same colours as CSS variables.
pub fn surfaces(dark: bool, variables: bool) -> String {
    let mut named = String::new();
    let mut root = String::new();
    let text = COLORS.iter().find(|c| c.0 == "o_text").map_or("", |c| if dark { c.2 } else { c.1 });
    for (name, light, night) in SURFACES {
        let ground = if dark { night } else { light };
        named.push_str(&format!("@define-color {name}_bg_color {ground};\n@define-color {name}_fg_color {text};\n"));
        root.push_str(&format!(" --{name}-bg-color: {ground}; --{name}-fg-color: {text};"));
    }
    if variables { format!("{named}:root {{{root} }}\n") } else { named }
}

pub fn css(dark: bool) -> String {
    // libadwaita's switches, buttons and focus rings follow the accent too.
    let mut css = ["o_accent", "accent_bg_color", "accent_color"]
        .map(|name| format!("@define-color {name} {};\n", accent(dark)))
        .concat();
    for (name, light, night) in COLORS {
        css.push_str(&format!("@define-color {name} {};\n", if dark { night } else { light }));
    }
    for part in [
        include_str!("style.css"),
        include_str!("people/style.css"),
        include_str!("groups/style.css"),
        include_str!("cards/style.css"),
        include_str!("compose/style.css"),
        include_str!("lists/style.css"),
        include_str!("app/style.css"),
        if look().see_through { include_str!("see_through.css") } else { "" },
    ] {
        css.push_str(part);
    }
    for (key, _, light, ..) in ACCENTS {
        css.push_str(&format!(".olaz button.swatch.{key} {{ background: {light}; }}\n"));
    }
    let scale = TEXT_SIZES[look().text].2;
    css.push_str(&format!(".olaz .bubble, .olaz .sample {{ font-size: {:.2}pt; }}\n", 10.1 * scale));
    css
}

#[cfg(test)]
mod tests {
    use super::surfaces;

    #[test]
    fn text_in_lists_follows_light_and_dark() {
        let (light, dark) = (surfaces(false, true), surfaces(true, false));
        assert!(light.contains("@define-color view_fg_color #081B3A;") && light.contains("--view-fg-color: #081B3A;"));
        // GTK before 4.16 cannot read CSS variables.
        assert!(dark.contains("@define-color view_fg_color #F2F3F5;") && !dark.contains("--"));
    }
}
