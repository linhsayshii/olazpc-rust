//! The three looks of the prototype. One widget tree; a look is a palette, a style sheet and a few layout switches.

use gtk::gdk::RGBA;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// The current macOS Olaz.
    Olaz,
    /// Telegram Desktop: icon rail, denser list, time inside the bubble.
    Telegram,
    /// A GNOME app: libadwaita's own colours and shapes.
    Gnome,
}

impl Look {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "olaz" => Some(Self::Olaz),
            "telegram" => Some(Self::Telegram),
            "gnome" => Some(Self::Gnome),
            _ => None,
        }
    }

    /// Icons with a small caption instead of a source list.
    pub fn has_rail(self) -> bool {
        self == Self::Telegram
    }

    /// Pinned chats as tiles above the list (they are plain rows elsewhere).
    pub fn has_pin_tiles(self) -> bool {
        self == Self::Olaz
    }

    pub fn time_in_bubble(self) -> bool {
        self == Self::Telegram
    }

    pub fn list_avatar(self) -> i32 {
        if self == Self::Telegram { 46 } else { 44 }
    }

    /// (corner radius, radius between bubbles of a run, tail)
    pub fn bubble(self) -> (f32, f32, bool) {
        match self {
            Self::Olaz => (18.0, 6.0, true),
            Self::Telegram => (15.0, 6.0, true),
            Self::Gnome => (14.0, 5.0, false),
        }
    }

    pub fn wallpaper(self, dark: bool) -> Option<&'static str> {
        match (self, dark) {
            (Self::Gnome, _) => None,
            (_, true) => Some("wallpaper-night"),
            (Self::Olaz, false) => Some("wallpaper-mist"),
            (Self::Telegram, false) => Some("wallpaper-silk"),
        }
    }

    pub fn fill(self, mine: bool, dark: bool) -> RGBA {
        let hex = match (self, mine, dark) {
            (Self::Olaz, true, _) => "#0068FF",
            (Self::Olaz, false, false) => "#E9E9EB",
            (Self::Olaz, false, true) => "#3B3B3B",
            (Self::Telegram, true, false) => "#D9EDFF",
            (Self::Telegram, true, true) => "#2B5278",
            (Self::Telegram, false, false) => "#FFFFFF",
            (Self::Telegram, false, true) => "#22303F",
            (Self::Gnome, true, false) => "#3584E4",
            (Self::Gnome, true, true) => "#3584E4",
            (Self::Gnome, false, false) => "#EBEBED",
            (Self::Gnome, false, true) => "#3A3A3E",
        };
        RGBA::parse(hex).unwrap_or(RGBA::BLUE)
    }

    /// Link colour on a bubble, as Pango markup.
    pub fn link(self, mine: bool, dark: bool) -> &'static str {
        match (self, mine, dark) {
            (Self::Telegram, _, false) => "#168ACD",
            (Self::Telegram, _, true) => "#7CC0F5",
            (_, true, _) => "#FFFFFF",
            (_, false, false) => "#0068FF",
            (_, false, true) => "#6CA8FF",
        }
    }

    pub fn css(self, dark: bool) -> String {
        let colors: &[(&str, &str, &str)] = match self {
            Self::Olaz => &[
                ("o_accent", "#0068FF", "#0A74FF"),
                ("o_side", "#EDEFF2", "#26282C"),
                ("o_list", "#FAFBFC", "#1F2124"),
                ("o_chat", "#FFFFFF", "#1A1B1E"),
                ("o_bar", "alpha(#FFFFFF,0.86)", "alpha(#22262B,0.86)"),
                ("o_field", "#FFFFFF", "#2E3136"),
                ("o_line", "alpha(#081B3A,0.10)", "alpha(#FFFFFF,0.09)"),
                ("o_text", "#081B3A", "#F2F3F5"),
                ("o_dim", "alpha(#081B3A,0.58)", "alpha(#FFFFFF,0.58)"),
                ("o_mine", "#FFFFFF", "#FFFFFF"),
            ],
            Self::Telegram => &[
                ("o_accent", "#3390EC", "#2B7CD3"),
                ("o_side", "#293A4C", "#0E1621"),
                ("o_list", "#FFFFFF", "#17212B"),
                ("o_chat", "#DFE6EC", "#0E1621"),
                ("o_bar", "#FFFFFF", "#17212B"),
                ("o_field", "#F1F3F5", "#242F3D"),
                ("o_line", "#E4E7EA", "#0B121A"),
                ("o_text", "#0F1419", "#F1F5F8"),
                ("o_dim", "#7A8792", "#7F91A4"),
                ("o_mine", "#0F1419", "#F1F5F8"),
            ],
            Self::Gnome => &[
                ("o_accent", "@accent_bg_color", "@accent_bg_color"),
                ("o_side", "@sidebar_bg_color", "@sidebar_bg_color"),
                ("o_list", "@secondary_sidebar_bg_color", "@secondary_sidebar_bg_color"),
                ("o_chat", "@view_bg_color", "@window_bg_color"),
                ("o_bar", "@view_bg_color", "@window_bg_color"),
                ("o_field", "alpha(currentColor,0.08)", "alpha(currentColor,0.10)"),
                ("o_line", "alpha(currentColor,0.10)", "alpha(currentColor,0.10)"),
                ("o_text", "@window_fg_color", "@window_fg_color"),
                ("o_dim", "alpha(currentColor,0.60)", "alpha(currentColor,0.60)"),
                ("o_mine", "#FFFFFF", "#FFFFFF"),
            ],
        };
        let mut css = String::new();
        for (name, light, night) in colors {
            css.push_str(&format!("@define-color {name} {};\n", if dark { night } else { light }));
        }
        css.push_str(include_str!("base.css"));
        css.push_str(match self {
            Self::Olaz => include_str!("olaz.css"),
            Self::Telegram => include_str!("telegram.css"),
            Self::Gnome => include_str!("gnome.css"),
        });
        css
    }
}
