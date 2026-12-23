//! The look of the macOS Olaz: colours here, sizes and shapes in `style.css`.

use gtk::gdk::RGBA;

/// Corner radius of a bubble, and between two bubbles of one run.
pub const BUBBLE: (f32, f32) = (18.0, 6.0);

pub fn wallpaper(dark: bool) -> &'static str {
    if dark { "wallpaper-night" } else { "wallpaper-mist" }
}

pub fn fill(mine: bool, dark: bool) -> RGBA {
    let hex = match (mine, dark) {
        (true, _) => "#0068FF",
        (false, false) => "#E9E9EB",
        (false, true) => "#3B3B3B",
    };
    RGBA::parse(hex).unwrap_or(RGBA::BLUE)
}

/// Link colour on a bubble, as Pango markup.
pub fn link(mine: bool, dark: bool) -> &'static str {
    match (mine, dark) {
        (true, _) => "#FFFFFF",
        (false, false) => "#0068FF",
        (false, true) => "#6CA8FF",
    }
}

const COLORS: &[(&str, &str, &str)] = &[
    ("o_accent", "#0068FF", "#0A74FF"),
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

pub fn css(dark: bool) -> String {
    let mut css = String::new();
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
    ] {
        css.push_str(part);
    }
    css
}
