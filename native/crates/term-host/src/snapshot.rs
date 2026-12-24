//! Re-creates a session's state as bytes for a freshly reset terminal:
//! scrollback, screen, cursor, title and the input modes TUIs rely on.
//! Replaying raw output instead would garble anything that redraws, and the
//! output from before a reattach isn't kept anyway. Port of
//! internal/term/snapshot.go.

use std::fmt::Write as _;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor};

/// What fits in one Snapshot frame, after its kind byte and session ID.
const BUDGET: usize = term_proto::MAX_FRAME - 1 - term_proto::ID_LEN;

pub fn snapshot<T>(term: &Term<T>, title: Option<&str>) -> Vec<u8> {
    snapshot_within(term, title, BUDGET)
}

/// The snapshot, dropping the oldest scrollback lines that don't fit in
/// `budget` bytes: colourful output repeats its codes at every style change.
fn snapshot_within<T>(term: &Term<T>, title: Option<&str>, budget: usize) -> Vec<u8> {
    let mut out = String::from("\x1bc"); // RIS: start from a clean terminal
    let grid = term.grid();
    let mode = *term.mode();
    let screen = grid.screen_lines() as i32;
    let history = (grid.total_lines() - grid.screen_lines()) as i32;

    if mode.contains(TermMode::ALT_SCREEN) {
        out.push_str("\x1b[?1049h");
    }
    // Where the scrollback goes, once the rest has been measured.
    let top = out.len();
    out.push_str("\x1b[H\x1b[2J");
    for line in 0..screen {
        let _ = write!(out, "\x1b[{};1H", line + 1);
        row(&mut out, grid, Line(line));
        out.push_str("\x1b[0m");
    }

    let cur = grid.cursor.point;
    let _ = write!(out, "\x1b[{};{}H", cur.line.0 + 1, cur.column.0 + 1);
    // Input modes, in a stable order. 1049 is above; the cursor is last.
    for (flag, seq) in [
        (TermMode::APP_CURSOR, "\x1b[?1h"),
        (TermMode::APP_KEYPAD, "\x1b="),
        (TermMode::MOUSE_REPORT_CLICK, "\x1b[?1000h"),
        (TermMode::MOUSE_DRAG, "\x1b[?1002h"),
        (TermMode::MOUSE_MOTION, "\x1b[?1003h"),
        (TermMode::FOCUS_IN_OUT, "\x1b[?1004h"),
        (TermMode::SGR_MOUSE, "\x1b[?1006h"),
        (TermMode::ALTERNATE_SCROLL, "\x1b[?1007h"),
        (TermMode::BRACKETED_PASTE, "\x1b[?2004h"),
    ] {
        if mode.contains(flag) {
            out.push_str(seq);
        }
    }
    if !mode.contains(TermMode::SHOW_CURSOR) {
        out.push_str("\x1b[?25l");
    }
    if let Some(t) = title {
        // Control characters would end the OSC early.
        let t: String = t.chars().filter(|c| !c.is_control()).collect();
        let _ = write!(out, "\x1b]2;{t}\x07");
    }
    // Scrollback, newest line first until the budget is spent. Clearing the
    // screen after it moves what's still visible into the scrollback too, in
    // alacritty as in xterm.js.
    if !mode.contains(TermMode::ALT_SCREEN) {
        let mut left = budget.saturating_sub(out.len());
        let mut lines = vec![];
        for line in (-history..0).rev() {
            let mut s = String::new();
            row(&mut s, grid, Line(line));
            s.push_str("\x1b[0m\r\n");
            let Some(rest) = left.checked_sub(s.len()) else { break };
            left = rest;
            lines.push(s);
        }
        lines.reverse();
        out.insert_str(top, &lines.concat());
    }
    out.into_bytes()
}

/// One grid row as text and SGR, without trailing blank default cells.
fn row(out: &mut String, grid: &alacritty_terminal::Grid<Cell>, line: Line) {
    let cols = grid.columns();
    let r = &grid[line];
    let mut end = cols;
    while end > 0 && blank(&r[Column(end - 1)]) {
        end -= 1;
    }
    let mut cur = Style::default();
    for col in 0..end {
        let cell = &r[Column(col)];
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let style = Style { fg: cell.fg, bg: cell.bg, flags: cell.flags & STYLE_FLAGS };
        if style != cur {
            out.push_str(&style.sgr());
            cur = style;
        }
        out.push(cell.c);
        if let Some(zw) = cell.zerowidth() {
            out.extend(zw);
        }
    }
}

const STYLE_FLAGS: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

fn blank(c: &Cell) -> bool {
    c.c == ' '
        && c.bg == Color::Named(NamedColor::Background)
        && !c.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        && c.zerowidth().is_none()
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Color,
    bg: Color,
    flags: Flags,
}

impl Default for Style {
    fn default() -> Self {
        Style { fg: Color::Named(NamedColor::Foreground), bg: Color::Named(NamedColor::Background), flags: Flags::empty() }
    }
}

impl Style {
    /// A full SGR from a reset, so no attribute leaks from the last cell.
    fn sgr(&self) -> String {
        let mut p = vec!["0".to_string()];
        for (f, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKEOUT, "9"),
        ] {
            if self.flags.contains(f) {
                p.push(code.into());
            }
        }
        if self.flags.contains(Flags::DOUBLE_UNDERLINE) {
            p.push("21".into());
        } else if self.flags.intersects(Flags::ALL_UNDERLINES) {
            p.push("4".into());
        }
        color(&mut p, self.fg, false);
        color(&mut p, self.bg, true);
        format!("\x1b[{}m", p.join(";"))
    }
}

fn color(p: &mut Vec<String>, c: Color, bg: bool) {
    let base = if bg { 40 } else { 30 };
    match c {
        Color::Named(n) => {
            let i = n as usize;
            match i {
                0..=7 => p.push((base + i).to_string()),
                8..=15 => p.push((base + 60 + i - 8).to_string()),
                // Dim colours are their base colour; DIM is a flag of its own.
                _ => {
                    let dim = [
                        NamedColor::DimBlack,
                        NamedColor::DimRed,
                        NamedColor::DimGreen,
                        NamedColor::DimYellow,
                        NamedColor::DimBlue,
                        NamedColor::DimMagenta,
                        NamedColor::DimCyan,
                        NamedColor::DimWhite,
                    ];
                    if let Some(k) = dim.iter().position(|d| *d == n) {
                        p.push((base + k).to_string());
                    }
                    // Foreground, Background and the rest are the default.
                }
            }
        }
        Color::Indexed(i) => p.push(format!("{};5;{i}", base + 8)),
        Color::Spec(rgb) => p.push(format!("{};2;{};{};{}", base + 8, rgb.r, rgb.g, rgb.b)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    struct Size(usize, usize);
    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            self.1
        }
        fn screen_lines(&self) -> usize {
            self.1
        }
        fn columns(&self) -> usize {
            self.0
        }
    }

    fn term(bytes: &[u8]) -> Term<VoidListener> {
        let mut t = Term::new(Config { scrolling_history: 100, ..Default::default() }, &Size(20, 5), VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut t, bytes);
        t
    }

    /// Every line, scrollback included, with each cell's colours and flags.
    fn dump(t: &Term<VoidListener>) -> Vec<String> {
        let g = t.grid();
        let history = (g.total_lines() - g.screen_lines()) as i32;
        (-history..g.screen_lines() as i32)
            .map(|l| {
                (0..g.columns())
                    .map(|c| {
                        let cell = &g[Line(l)][Column(c)];
                        format!("{}{:?}{:?}{:?}", cell.c, cell.fg, cell.bg, cell.flags & STYLE_FLAGS)
                    })
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn replaying_a_snapshot_gives_the_same_terminal() {
        let mut out = vec![];
        for i in 0..12 {
            out.extend(format!("line {i}\r\n").bytes());
        }
        out.extend(b"\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3;48;5;200mrgb\x1b[0m \x1b[4;7minv\x1b[0m wide:\xe4\xbd\xa0 e\xcc\x81");
        out.extend(b"\x1b[?2004h\x1b[?1h\x1b]2;my title\x07\x1b[3;7H");
        let a = term(&out);
        let snap = snapshot(&a, Some("my title"));
        let b = term(&snap);
        assert_eq!(dump(&a), dump(&b));
        assert_eq!(a.grid().cursor.point, b.grid().cursor.point);
        assert_eq!(*a.mode() & !TermMode::LINE_WRAP, *b.mode() & !TermMode::LINE_WRAP);
        assert!(b.mode().contains(TermMode::BRACKETED_PASTE | TermMode::APP_CURSOR));
    }

    #[test]
    fn colourful_scrollback_still_fits_one_frame() {
        let mut t = Term::new(Config { scrolling_history: 3000, ..Default::default() }, &Size(200, 5), VoidListener);
        let mut out = vec![];
        for line in 0..3000u32 {
            for col in 0..199u32 {
                out.extend(format!("\x1b[38;2;{};{};{}mx", line % 256, col % 256, (line + col) % 256).bytes());
            }
            out.extend(format!("\r\nline {line};\r\n").bytes());
        }
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut t, &out);
        let snap = snapshot(&t, Some("t"));
        assert!(snap.len() <= BUDGET && snap.len() > BUDGET / 2, "{}", snap.len());
        let text = String::from_utf8_lossy(&snap);
        assert!(text.contains("line 2999;") && !text.contains("line 0;"), "the newest lines are kept");
        let frame = term_proto::Frame::Snapshot { id: "0123456789ab".into(), data: snap };
        frame.write_to(&mut std::io::sink()).unwrap();
    }

    #[test]
    fn alt_screen_is_restored() {
        let a = term(b"shell prompt\r\n\x1b[?1049h\x1b[2;3Hin vim\x1b[?25l");
        let b = term(&snapshot(&a, None));
        assert!(b.mode().contains(TermMode::ALT_SCREEN));
        assert!(!b.mode().contains(TermMode::SHOW_CURSOR));
        assert_eq!(dump(&a), dump(&b));
    }

    #[test]
    fn titles_cant_smuggle_escapes() {
        let s = String::from_utf8(snapshot(&term(b""), Some("a\x07\x1b]52;c;evil\x07b"))).unwrap();
        assert!(s.ends_with("\x1b]2;a]52;c;evilb\x07"), "{s:?}");
    }
}
