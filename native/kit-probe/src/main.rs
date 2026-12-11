//! Can gpui-kit carry Relay's Dev.to editor? A markdown editor with a live
//! preview, plus Plane's description HTML through the kit's HTML view.

use gpui_kit::component::{
    h_flex,
    input::{Editor, EditorState, InputEvent},
    text::TextView,
    v_flex,
};
use gpui_kit::*;

const DRAFT: &str = "---\ntitle: Moving Relay to GPUI\npublished: false\ntags: rust, gpui\n---\n\n# Moving Relay to GPUI\n\nRelay was a **Wails** app. The webview made the terminal *slow*.\n\n- startup in `~150 ms`\n- no more [webview quirks](https://example.com)\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n> <INSERT IMAGE HERE: before/after>\n";

const PLANE: &str = r#"<h2>Terminal feels slow</h2><p>Use the <strong>WebGL renderer</strong> and <code>connect()</code> early. See <a href="https://xtermjs.org">xterm.js</a>.</p><ul data-type="taskList"><li data-type="taskItem" data-checked="true"><label><input type="checkbox" checked></label><div><p>Load the WebGL addon</p></div></li><li data-type="taskItem" data-checked="false"><label><input type="checkbox"></label><div><p>Drop slow clients by <em>bytes</em></p></div></li></ul><p>Unsafe: <a href="javascript:alert(1)">not a link</a><script>alert(1)</script></p>"#;

struct Demo {
    editor: Entity<EditorState>,
    preview: SharedString,
    _sub: Subscription,
}

impl Demo {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx).language("markdown").soft_wrap(true).default_value(DRAFT)
        });
        let _sub = cx.subscribe(&editor, |this, editor, e: &InputEvent, cx| {
            if let InputEvent::Change = e {
                this.preview = editor.read(cx).value();
                cx.notify();
            }
        });
        Self { editor, preview: DRAFT.into(), _sub }
    }
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Dev.to front matter isn't part of the rendered article.
        let body = self.preview.splitn(3, "---\n").nth(2).unwrap_or(&self.preview).to_string();
        h_flex()
            .size_full()
            .child(div().w_1_2().h_full().p_2().child(Editor::new(&self.editor).h_full()))
            .child(
                v_flex()
                    .w_1_2()
                    .h_full()
                    .p_4()
                    .gap_4()
                    .child(TextView::markdown("preview", body))
                    .child(div().h(px(1.)).bg(rgb(0x3f3f46)))
                    .child(TextView::html("plane", PLANE)),
            )
    }
}

fn main() {
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(|cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);
        gpui_kit::open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            cx,
            |window, cx| cx.new(|cx| Demo::new(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
