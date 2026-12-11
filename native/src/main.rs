//! Spike: Relay on GPUI. Two views behind a sidebar: a terminal and a Plane
//! work item whose description HTML is drawn natively. No Go, no network:
//! the item is a fixture.

mod html;
mod terminal;
mod timing;

use gpui::{
    App, Bounds, KeyBinding, KeyDownEvent, Menu, MenuItem, actions, Context, Entity, Focusable, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use std::time::{Duration, Instant};

use terminal::TerminalView;

actions!(relay, [Quit, CloseWindow]);

pub const SIDEBAR_WIDTH: f32 = 200.0;

/// What a Plane description looks like (TipTap HTML), checklist included.
pub const SAMPLE_ITEM_HTML: &str = r#"
<h2>Terminal feels slow</h2>
<p>Panes draw with the DOM renderer; switch to the <strong>WebGL renderer</strong> and attach with <code>connect()</code> before fonts load. See <a href="https://xtermjs.org/">xterm.js</a> and <mention-component entity_name="ashwin"></mention-component>.</p>
<ul data-type="taskList">
  <li data-checked="true" data-type="taskItem"><label><input type="checkbox" checked><span></span></label><div><p>Load the WebGL addon</p></div></li>
  <li data-checked="false" data-type="taskItem"><label><input type="checkbox"><span></span></label><div><p>Drop slow clients by <em>bytes</em>, not chunks</p></div></li>
  <li data-checked="false" data-type="taskItem"><label><input type="checkbox"><span></span></label><div><p>Repack the Nerd Font as <s>TTF</s> WOFF2</p></div></li>
</ul>
<h3>Notes</h3>
<ol>
  <li><p>Startup parses a 1.29 MB bundle.</p></li>
  <li><p>Keychain reads run one after another:</p>
    <ul><li><p>about 12 ms each on macOS</p></li><li><p>four before the window opens</p></li></ul>
  </li>
</ol>
<blockquote><p>Plane is the source of truth; Relay writes changes back.</p></blockquote>
<pre><code>go test ./internal/term
ok  	github.com/shad0wcrawl3r/relay/internal/term	3.108s</code></pre>
<hr>
<image-component src="https://example.invalid/x.png" alt="profile.png"></image-component>
<p>Unsafe bits are dropped: <a href="javascript:alert(1)">not a link</a><script>alert(1)</script></p>
"#;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Terminal,
    Item,
}

struct Relay {
    tab: Tab,
    terminal: Option<Entity<TerminalView>>,
    terminal_error: Option<String>,
    item: Vec<html::Block>,
    quit: QuitGuard,
}

/// ⌘Q quits only when held for a second or pressed twice, so a stray tap
/// doesn't kill running shells. macOS doesn't reliably send key-up for ⌘
/// combinations, so a hold is seen through key repeats instead.
#[derive(Default)]
struct QuitGuard {
    /// When the current press began (the first, non-repeat key down).
    pressed: Option<Instant>,
    /// Hint shown until then.
    hint_until: Option<Instant>,
}

const QUIT_HOLD: Duration = Duration::from_secs(1);
const QUIT_AGAIN: Duration = Duration::from_millis(1000);
const QUIT_HINT: Duration = Duration::from_millis(1500);

impl QuitGuard {
    /// Returns true when this key down should quit.
    fn key_down(&mut self, held: bool, now: Instant) -> bool {
        match (held, self.pressed) {
            // Key repeat: quit once held long enough.
            (true, Some(start)) => now.duration_since(start) >= QUIT_HOLD,
            (true, None) => false,
            // A fresh press soon after the last one.
            (false, Some(start)) if now.duration_since(start) < QUIT_AGAIN => true,
            (false, _) => {
                self.pressed = Some(now);
                self.hint_until = Some(now + QUIT_HINT);
                false
            }
        }
    }

    fn hint_visible(&self, now: Instant) -> bool {
        self.hint_until.is_some_and(|t| now < t)
    }
}

impl Relay {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (terminal, terminal_error) = match TerminalView::spawn(window, cx) {
            Ok(t) => (Some(t), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        // RELAY_SPIKE_TAB=item opens on the Plane item (for screenshots).
        let tab = match std::env::var("RELAY_SPIKE_TAB").as_deref() {
            Ok("item") => Tab::Item,
            _ => Tab::Terminal,
        };
        Self { tab, terminal, terminal_error, item: html::parse(SAMPLE_ITEM_HTML), quit: QuitGuard::default() }
    }

    fn nav(&self, tab: Tab, label: SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.tab == tab;
        div()
            .id(label.clone())
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(active, |d| d.bg(rgb(0x27272a)).text_color(rgb(0xfafafa)))
            .when(!active, |d| d.text_color(rgb(0xa1a1aa)).hover(|d| d.bg(rgb(0x18181b))))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.tab = tab;
                if let (Tab::Terminal, Some(t)) = (tab, &this.terminal) {
                    t.read(cx).focus_handle(cx).focus(window, cx);
                }
                cx.notify();
            }))
    }

    fn item_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let done = count(&self.item, true);
        let total = count(&self.item, false);
        div()
            .id("item")
            .size_full()
            .overflow_y_scroll()
            .p(px(28.))
            .text_color(rgb(html::TEXT_COLOR))
            .text_size(px(14.))
            .line_height(px(21.))
            .child(
                div()
                    .max_w(px(720.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(div().text_color(rgb(0x71717a)).text_size(px(12.)).child(format!("RELAY-212 · In Progress · checklist {done}/{total}")))
                    .child(html::render(&self.item, "desc", cx, |this: &mut Relay, index, value, _, cx| {
                        // In the app this calls PlaneService.SetTask(project, item, index, value).
                        html::set_task(&mut this.item, index, value);
                        cx.notify();
                    })),
            )
    }
}

fn count(blocks: &[html::Block], only_checked: bool) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            html::Block::Task { checked, body, .. } => usize::from(!only_checked || *checked) + count(body, only_checked),
            html::Block::List { items, .. } => items.iter().map(|i| count(i, only_checked)).sum(),
            html::Block::Quote(inner) => count(inner, only_checked),
            _ => 0,
        })
        .sum()
}

impl Relay {
    fn quit_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        if ks.key != "q" || !m.platform || m.control || m.alt || m.shift {
            return;
        }
        cx.stop_propagation();
        if self.quit.key_down(event.is_held, Instant::now()) {
            cx.quit();
            return;
        }
        if !event.is_held {
            cx.notify();
            // Hide the hint when it expires.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(QUIT_HINT).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }
}

impl Render for Relay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        timing::mark("first frame");
        let term_label: SharedString = self.terminal.as_ref().map(|t| t.read(cx).title()).unwrap_or("Terminal".into());
        let main = match self.tab {
            Tab::Terminal => match (&self.terminal, &self.terminal_error) {
                (Some(t), _) => div().size_full().child(t.clone()),
                (None, e) => div().p(px(20.)).text_color(rgb(0xf87171)).child(format!("Terminal failed to start: {}", e.clone().unwrap_or_default())),
            },
            Tab::Item => div().size_full().child(self.item_view(cx)),
        };
        div()
            .on_action(|_: &CloseWindow, window: &mut Window, _: &mut App| window.remove_window())
            .capture_key_down(cx.listener(Self::quit_key))
            .relative()
            .flex()
            .size_full()
            .bg(rgb(0x09090b))
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .child(
                div()
                    .w(px(SIDEBAR_WIDTH))
                    .flex_none()
                    .h_full()
                    .pt(px(12.))
                    .px(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .border_r_1()
                    .border_color(rgb(0x27272a))
                    .child(div().px(px(10.)).pb(px(8.)).text_color(rgb(0x71717a)).text_size(px(11.)).child("RELAY · GPUI SPIKE"))
                    .child(self.nav(Tab::Terminal, term_label, cx))
                    .child(self.nav(Tab::Item, "Plane item".into(), cx)),
            )
            .child(div().flex_1().h_full().overflow_hidden().child(main))
            .when(self.quit.hint_visible(Instant::now()), |d| {
                d.child(
                    div().absolute().bottom(px(24.)).left_0().right_0().flex().justify_center().child(
                        div()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(rgb(0x27272a))
                            .border_1()
                            .border_color(rgb(0x3f3f46))
                            .text_color(rgb(0xe4e4e7))
                            .child("Hold ⌘Q or press it again to quit"),
                    ),
                )
            })
    }
}

/// Fallback fonts are looked up by name through CoreText, which doesn't see
/// fonts GPUI loaded from memory. Register the font for this process too.
#[cfg(target_os = "macos")]
fn register_with_core_text(bytes: &'static [u8]) {
    use core_graphics::data_provider::CGDataProvider;
    use core_graphics::font::CGFont;
    use core_graphics::sys::CGFontRef;
    use foreign_types::ForeignType;

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterGraphicsFont(font: CGFontRef, error: *mut *const std::ffi::c_void) -> bool;
    }
    let provider = unsafe { CGDataProvider::from_slice(bytes) };
    if let Ok(font) = CGFont::from_data_provider(provider) {
        unsafe { CTFontManagerRegisterGraphicsFont(font.as_ptr(), std::ptr::null_mut()) };
    }
}

fn main() {
    timing::mark("main");
    application().run(|cx: &mut App| {
        // Prompt and file-type icons (Powerline, Nerd Font glyphs) come from
        // here; the terminal lists it as a fallback after the text font.
        cx.text_system()
            .add_fonts(vec![std::borrow::Cow::Borrowed(terminal::SYMBOLS_FONT)])
            .expect("load symbols font");
        // ⌘W is a key binding; ⌘Q is handled by Relay::quit_key (hold or
        // press twice), so it is deliberately not bound: a binding would also
        // become the menu item's key equivalent and quit on a single tap.
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([KeyBinding::new("cmd-w", CloseWindow, None)]);
        cx.set_menus(vec![Menu {
            name: "Relay".into(),
            items: vec![MenuItem::action("Quit Relay", Quit)],
            disabled: false,
        }]);
        #[cfg(target_os = "macos")]
        register_with_core_text(terminal::SYMBOLS_FONT);
        let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // A standard macOS title bar.
                titlebar: Some(TitlebarOptions {
                    title: Some("Relay (GPUI spike)".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Relay::new(window, cx)),
        )
        .detach_and_log_err(cx);
        // One window: closing it ends the app (and its shell).
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_needs_hold_or_second_press() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);

        // A single tap does nothing.
        let mut g = QuitGuard::default();
        assert!(!g.key_down(false, t0));
        // Held: repeats before a second don't quit, after one do.
        assert!(!g.key_down(true, ms(500)));
        assert!(g.key_down(true, ms(1000)));

        // Pressed twice within a second quits.
        let mut g = QuitGuard::default();
        assert!(!g.key_down(false, t0));
        assert!(g.key_down(false, ms(400)));

        // Two taps far apart don't.
        let mut g = QuitGuard::default();
        assert!(!g.key_down(false, t0));
        assert!(!g.key_down(false, ms(3000)));
        assert!(g.key_down(false, ms(3200)));
    }
}
