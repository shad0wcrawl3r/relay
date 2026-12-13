//! Design tokens from design/README.md §4 (shadcn zinc, dark). Views use these
//! names, never raw hex, so the palette changes in one place.

pub const BG: u32 = 0x09090b;
pub const SIDEBAR: u32 = 0x0c0c0e;
pub const SURFACE: u32 = 0x18181b;
pub const POPOVER: u32 = 0x111113;
pub const HAIRLINE: u32 = 0x1f1f23;
pub const BORDER: u32 = 0x27272a;
pub const BORDER_STRONG: u32 = 0x3f3f46;

pub const TEXT_DIM: u32 = 0x71717a;
pub const TEXT_MUTED: u32 = 0xa1a1aa;
pub const TEXT: u32 = 0xe4e4e7;
pub const TEXT_STRONG: u32 = 0xfafafa;

/// Sidebar rows (Sidebar.tsx).
pub const NAV_HOVER: u32 = 0x141417;
pub const NAV_ACTIVE: u32 = 0x1a1a1e;
pub const BUTTON_HOVER: u32 = 0x1c1c20;

pub const DANGER: u32 = 0xf87171;
pub const OK: u32 = 0x46a758;
pub const WARN: u32 = 0xf59e0b;
pub const RED: u32 = 0xef4444;

pub const ATTENTION_BG: u32 = 0x4a1d35;
pub const ATTENTION_FG: u32 = 0xfbcfe8;
pub const UNLOCKED: u32 = 0x5eead4;

/// The terminal's window, after Rex: sidebar and tab bar sit on the window
/// colour with no dividers; panes are slightly lighter cards with a faint
/// edge, a brighter one when focused; the selected row is a pill.
pub mod win {
    pub const BG: u32 = 0x121214;
    pub const PANE: u32 = 0x161619;
    pub const EDGE: u32 = 0x29292d;
    pub const EDGE_FOCUS: u32 = 0x3b3b41;
    pub const PILL: u32 = 0x2e2e33;
    pub const HOVER: u32 = 0x1d1d21;
    /// The small square behind a row's glyph.
    pub const CHIP: u32 = 0x26262b;
    /// A session's current tab, among its tags.
    pub const TAG: u32 = 0x47474e;
    pub const TITLE: u32 = 0xd8d8dc;
    pub const MUTED: u32 = 0x9b9ba3;
    pub const DIM: u32 = 0x64646b;
    pub const GLYPH: u32 = 0x6e6e76;
    pub const GAP: f32 = 8.;
    pub const R_PANE: f32 = 12.;
    pub const R_PILL: f32 = 8.;
}

/// Radii: buttons/inputs 6, cards 8, columns/groups/dialogs 10.
pub const R_BUTTON: f32 = 6.;
pub const R_CARD: f32 = 8.;
pub const R_DIALOG: f32 = 10.;

pub const UI_FONT: &str = ".SystemUIFont";

/// The font icons are drawn with: the UI font, falling back to the bundled
/// symbols font. Naming the symbols font as the family draws nothing; as a
/// fallback, the way the terminal uses it, it works.
pub fn icon_font() -> gpui::Font {
    let mut f = gpui::font(UI_FONT);
    f.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec![crate::terminal::SYMBOLS_FAMILY.into()]));
    f
}

/// Icons are Nerd Font glyphs from the bundled symbols font
/// (terminal::SYMBOLS_FAMILY) until Relay ships its own icon set.
pub mod icon {
    pub const BELL: &str = "\u{f0f3}";
    pub const CALENDAR: &str = "\u{f073}";
    pub const PEN: &str = "\u{f040}";
    pub const LAYERS: &str = "\u{f0328}";
    pub const TERMINAL: &str = "\u{f489}";
    pub const SETTINGS: &str = "\u{f1de}";
    pub const SYNC: &str = "\u{f021}";
    pub const LOCK: &str = "\u{f023}";
    pub const UNLOCK: &str = "\u{f09c}";
    pub const COLLAPSE: &str = "\u{f100}";
    pub const EXPAND: &str = "\u{f101}";
    pub const CLOSE: &str = "\u{f00d}";
    pub const PLUS: &str = "\u{f067}";
    pub const SPLIT_RIGHT: &str = "\u{eb56}";
    pub const SPLIT_DOWN: &str = "\u{eb57}";
    pub const PUZZLE: &str = "\u{f12e}";

    #[cfg(test)]
    pub const ALL: [&str; 16] = [
        BELL, CALENDAR, PEN, LAYERS, TERMINAL, SETTINGS, SYNC, LOCK, UNLOCK, COLLAPSE, EXPAND, CLOSE, PLUS, SPLIT_RIGHT, SPLIT_DOWN,
        PUZZLE,
    ];

    /// The glyph for an icon name a plugin manifest uses; a puzzle piece
    /// for names Relay doesn't know.
    pub fn by_name(name: &str) -> &'static str {
        match name {
            "bell" => BELL,
            "calendar" => CALENDAR,
            "pen" => PEN,
            "layers" => LAYERS,
            "terminal" => TERMINAL,
            "settings" => SETTINGS,
            "sync" => SYNC,
            "lock" => LOCK,
            _ => PUZZLE,
        }
    }
}

#[cfg(test)]
mod tests {
    // A glyph the font lacks draws as a box with a question mark.
    #[test]
    fn every_icon_is_in_the_symbols_font() {
        let face = ttf_parser::Face::parse(crate::terminal::SYMBOLS_FONT, 0).unwrap();
        for i in super::icon::ALL {
            let c = i.chars().next().unwrap();
            assert!(face.glyph_index(c).is_some(), "U+{:04X} isn't in the symbols font", c as u32);
        }
    }
}
