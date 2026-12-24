//! Plane descriptions arrive as HTML (TipTap). GPUI has no HTML engine, so
//! this parses the subset Plane produces into blocks and draws them natively.
//! Anything unknown falls back to its text, never to raw markup.

use std::ops::Range;

use gpui::{
    App, ClickEvent, Context, FontStyle, FontWeight, HighlightStyle, InteractiveText,
    SharedString, StrikethroughStyle, StyledText, UnderlineStyle, Window, div, prelude::*, px, rgb,
};
use scraper::{ElementRef, Html, Node};

#[derive(Debug, Clone)]
pub enum Block {
    Para(Inline),
    Heading(u8, Inline),
    List { ordered: bool, items: Vec<Vec<Block>> },
    /// Plane's checklist: `ul[data-type=taskList] > li[data-type=taskItem]`.
    /// `index` is its place among every task item in the document, drawn or
    /// not, which is how SetTask finds it in the HTML.
    Task { index: usize, checked: bool, body: Vec<Block> },
    Code(String),
    Quote(Vec<Block>),
    Rule,
    Image(String),
}

#[derive(Debug, Clone, Default)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<(Range<usize>, Mark)>,
    pub links: Vec<(Range<usize>, String)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mark {
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
    underline: bool,
    link: bool,
    mention: bool,
}

pub fn parse(html: &str) -> Vec<Block> {
    let doc = Html::parse_fragment(html);
    // Numbered from the whole document, so that items the walk below skips or
    // flattens to text don't shift the ones after them.
    let tasks: Vec<ElementRef> = doc.root_element().descendants().filter_map(ElementRef::wrap).filter(is_task_item).collect();
    blocks(doc.root_element(), &tasks)
}

fn is_task_item(el: &ElementRef) -> bool {
    el.value().name() == "li" && el.value().attr("data-type") == Some("taskItem")
}

fn blocks<'a>(el: ElementRef<'a>, tasks: &[ElementRef<'a>]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut loose = Inline::default();
    let flush = |loose: &mut Inline, out: &mut Vec<Block>| {
        if !loose.text.trim().is_empty() {
            out.push(Block::Para(std::mem::take(loose)));
        } else {
            *loose = Inline::default();
        }
    };
    for child in el.children() {
        let Some(e) = ElementRef::wrap(child) else {
            if let Node::Text(t) = child.value() {
                push_text(&mut loose, t, Mark::default());
            }
            continue;
        };
        let name = e.value().name();
        let block = match name {
            "p" => Some(Block::Para(inline(e))),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(Block::Heading(name[1..].parse().unwrap_or(3), inline(e))),
            "ul" if e.value().attr("data-type") == Some("taskList") => {
                flush(&mut loose, &mut out);
                for li in e.children().filter_map(ElementRef::wrap).filter(|li| li.value().name() == "li") {
                    // Without a number SetTask can't find it, so it gets no box.
                    let Some(index) = tasks.iter().position(|t| *t == li) else {
                        out.extend(blocks(li, tasks));
                        continue;
                    };
                    let checked = li.value().attr("data-checked") == Some("true");
                    // The text is in the li's <div>; the <label> holds the checkbox.
                    let body_el = li.children().filter_map(ElementRef::wrap).find(|c| c.value().name() == "div").unwrap_or(li);
                    out.push(Block::Task { index, checked, body: blocks(body_el, tasks) });
                }
                None
            }
            "ul" | "ol" => Some(Block::List {
                ordered: name == "ol",
                items: e
                    .children()
                    .filter_map(ElementRef::wrap)
                    .filter(|li| li.value().name() == "li")
                    .map(|li| blocks(li, tasks))
                    .collect(),
            }),
            "pre" => Some(Block::Code(e.text().collect())),
            "blockquote" => Some(Block::Quote(blocks(e, tasks))),
            "hr" => Some(Block::Rule),
            "img" | "image-component" => Some(Block::Image(e.value().attr("alt").unwrap_or("image").to_string())),
            // A table has no grid here: its cells are drawn one after another,
            // so that what's in them keeps its shape and checklists can be ticked.
            "div" | "section" | "label" | "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" => {
                flush(&mut loose, &mut out);
                out.extend(blocks(e, tasks));
                None
            }
            "input" | "script" | "style" | "template" => None,
            _ => {
                inline_into(&mut loose, e, Mark::default());
                None
            }
        };
        if let Some(b) = block {
            flush(&mut loose, &mut out);
            out.push(b);
        }
    }
    flush(&mut loose, &mut out);
    out
}

fn inline(el: ElementRef) -> Inline {
    let mut out = Inline::default();
    for child in el.children() {
        match ElementRef::wrap(child) {
            Some(e) => inline_into(&mut out, e, Mark::default()),
            None => {
                if let Node::Text(t) = child.value() {
                    push_text(&mut out, t, Mark::default());
                }
            }
        }
    }
    out
}

fn inline_into(out: &mut Inline, el: ElementRef, mut mark: Mark) {
    let v = el.value();
    match v.name() {
        "script" | "style" | "template" | "input" => return,
        "strong" | "b" => mark.bold = true,
        "em" | "i" => mark.italic = true,
        "code" => mark.code = true,
        "s" | "del" | "strike" => mark.strike = true,
        "u" => mark.underline = true,
        "br" => {
            out.text.push('\n');
            return;
        }
        "mention-component" => {
            // Plane stores the mention's id, not its name; the app resolves it.
            let label = v.attr("entity_name").or(v.attr("label")).unwrap_or("mention");
            push_text(out, &format!("@{label}"), Mark { mention: true, ..mark });
            return;
        }
        "a" => {
            let href = v.attr("href").filter(|h| h.starts_with("https://") || h.starts_with("http://"));
            // Only links Relay will open look like links.
            mark.link = href.is_some();
            let start = out.text.len();
            for child in el.children() {
                match ElementRef::wrap(child) {
                    Some(e) => inline_into(out, e, mark),
                    None => {
                        if let Node::Text(t) = child.value() {
                            push_text(out, t, mark);
                        }
                    }
                }
            }
            if let Some(href) = href {
                out.links.push((start..out.text.len(), href.to_string()));
            }
            return;
        }
        _ => {}
    }
    for child in el.children() {
        match ElementRef::wrap(child) {
            Some(e) => inline_into(out, e, mark),
            None => {
                if let Node::Text(t) = child.value() {
                    push_text(out, t, mark);
                }
            }
        }
    }
}

fn push_text(out: &mut Inline, text: &str, mark: Mark) {
    // HTML whitespace collapses; keep one space between words.
    let mut s = String::with_capacity(text.len());
    let mut space = out.text.ends_with(' ') || out.text.is_empty();
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !space {
                s.push(' ');
                space = true;
            }
        } else {
            s.push(ch);
            space = false;
        }
    }
    if s.is_empty() {
        return;
    }
    let start = out.text.len();
    out.text.push_str(&s);
    if mark != Mark::default() {
        out.spans.push((start..out.text.len(), mark));
    }
}

// Colours from design/README.md §4 (zinc dark).
const TEXT: u32 = 0xe4e4e7;
const DIM: u32 = 0xa1a1aa;
const ACCENT: u32 = 0x60a5fa;
const CODE_BG: u32 = 0x27272a;
const BORDER: u32 = 0x3f3f46;

fn styled(inline: &Inline) -> StyledText {
    let runs = inline.spans.iter().map(|(r, m)| {
        let mut h = HighlightStyle::default();
        if m.bold {
            h.font_weight = Some(FontWeight::SEMIBOLD);
        }
        if m.italic {
            h.font_style = Some(FontStyle::Italic);
        }
        if m.code {
            h.background_color = Some(rgb(CODE_BG).into());
        }
        if m.strike {
            h.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
        }
        if m.underline || m.link {
            h.underline = Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false });
        }
        if m.link || m.mention {
            h.color = Some(rgb(ACCENT).into());
        }
        (r.clone(), h)
    });
    StyledText::new(SharedString::from(inline.text.clone())).with_highlights(runs.collect::<Vec<_>>())
}

/// Draws blocks. `on_toggle` gets a task's index and its new state.
pub fn render<V: 'static>(
    blocks: &[Block],
    id: &str,
    cx: &mut Context<V>,
    on_toggle: impl Fn(&mut V, usize, bool, &mut Window, &mut Context<V>) + Clone + 'static,
) -> gpui::Div {
    let mut col = div().flex().flex_col().gap(px(8.));
    for (i, b) in blocks.iter().enumerate() {
        let key = format!("{id}-{i}");
        col = col.child(render_block(b, &key, cx, on_toggle.clone()));
    }
    col
}

fn text_el(inline: &Inline, key: &str) -> gpui::AnyElement {
    if inline.links.is_empty() {
        return styled(inline).into_any_element();
    }
    let links = inline.links.clone();
    let ranges: Vec<Range<usize>> = links.iter().map(|(r, _)| r.clone()).collect();
    InteractiveText::new(SharedString::from(key.to_string()), styled(inline))
        .on_click(ranges, move |i, _: &mut Window, cx: &mut App| cx.open_url(&links[i].1))
        .into_any_element()
}

fn render_block<V: 'static>(
    b: &Block,
    key: &str,
    cx: &mut Context<V>,
    on_toggle: impl Fn(&mut V, usize, bool, &mut Window, &mut Context<V>) + Clone + 'static,
) -> gpui::AnyElement {
    match b {
        Block::Para(t) => div().child(text_el(t, key)).into_any_element(),
        Block::Heading(level, t) => {
            let size = match level {
                1 => 22.,
                2 => 18.,
                _ => 15.,
            };
            div().pt(px(6.)).text_size(px(size)).font_weight(FontWeight::SEMIBOLD).child(text_el(t, key)).into_any_element()
        }
        Block::List { ordered, items } => {
            let mut col = div().flex().flex_col().gap(px(4.));
            for (i, item) in items.iter().enumerate() {
                let bullet = if *ordered { format!("{}.", i + 1) } else { "•".into() };
                col = col.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().w(px(18.)).flex_none().text_color(rgb(DIM)).child(bullet))
                        .child(render(item, &format!("{key}-{i}"), cx, on_toggle.clone()).flex_1()),
                );
            }
            col.into_any_element()
        }
        Block::Task { index, checked, body } => {
            let (index, checked) = (*index, *checked);
            let toggle = on_toggle.clone();
            let box_ = div()
                .id(SharedString::from(format!("{key}-box")))
                .mt(px(3.))
                .size(px(14.))
                .flex_none()
                .rounded(px(3.))
                .border_1()
                .border_color(rgb(if checked { ACCENT } else { BORDER }))
                .bg(rgb(if checked { ACCENT } else { 0x18181b }))
                .text_size(px(10.))
                .text_color(rgb(0x0c0c0e))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(checked, |d| d.child("✓"))
                .on_click(cx.listener(move |v, _: &ClickEvent, w, cx| toggle(v, index, !checked, w, cx)));
            div()
                .flex()
                .gap(px(8.))
                .child(box_)
                .child(
                    render(body, key, cx, on_toggle)
                        .flex_1()
                        .when(checked, |d| d.text_color(rgb(DIM)).line_through()),
                )
                .into_any_element()
        }
        Block::Code(code) => div()
            .p(px(10.))
            .rounded(px(6.))
            .bg(rgb(CODE_BG))
            .font_family(crate::terminal::FONT_FAMILY)
            .text_size(px(12.))
            .child(code.trim_end().to_string())
            .into_any_element(),
        Block::Quote(inner) => div()
            .pl(px(12.))
            .border_l_2()
            .border_color(rgb(BORDER))
            .text_color(rgb(DIM))
            .child(render(inner, key, cx, on_toggle))
            .into_any_element(),
        Block::Rule => div().h(px(1.)).my(px(4.)).bg(rgb(BORDER)).into_any_element(),
        Block::Image(alt) => div()
            .p(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_dashed()
            .border_color(rgb(BORDER))
            .text_color(rgb(DIM))
            .child(format!("[image: {alt}]"))
            .into_any_element(),
    }
    .into_any_element()
}

pub fn set_task(blocks: &mut [Block], target: usize, value: bool) -> bool {
    for b in blocks {
        let hit = match b {
            Block::Task { index, checked, body } => {
                if *index == target {
                    *checked = value;
                    true
                } else {
                    set_task(body, target, value)
                }
            }
            Block::List { items, .. } => items.iter_mut().any(|i| set_task(i, target, value)),
            Block::Quote(inner) => set_task(inner, target, value),
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

pub const TEXT_COLOR: u32 = TEXT;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plane_checklist_and_marks() {
        let b = parse(crate::SAMPLE_ITEM_HTML);
        let mut tasks = Vec::new();
        fn walk(bs: &[Block], out: &mut Vec<(usize, bool)>) {
            for b in bs {
                match b {
                    Block::Task { index, checked, body } => {
                        out.push((*index, *checked));
                        walk(body, out);
                    }
                    Block::List { items, .. } => items.iter().for_each(|i| walk(i, out)),
                    Block::Quote(i) => walk(i, out),
                    _ => {}
                }
            }
        }
        walk(&b, &mut tasks);
        assert_eq!(tasks, vec![(0, true), (1, false), (2, false)]);
        let Block::Para(p) = &b[1] else { panic!("expected a paragraph, got {:?}", b[1]) };
        assert!(p.text.contains("WebGL renderer"));
        assert!(p.spans.iter().any(|(_, m)| m.code));
        assert!(!p.links.is_empty());
    }

    /// Every box drawn, as (index, text).
    fn boxes(bs: &[Block], out: &mut Vec<(usize, String)>) {
        for b in bs {
            match b {
                Block::Task { index, body, .. } => {
                    let Some(Block::Para(p)) = body.first() else { panic!("task without text: {body:?}") };
                    out.push((*index, p.text.trim().to_string()));
                    boxes(body, out);
                }
                Block::List { items, .. } => items.iter().for_each(|i| boxes(i, out)),
                Block::Quote(i) => boxes(i, out),
                _ => {}
            }
        }
    }

    #[test]
    fn task_indices_match_set_task() {
        let list = |text: &str| {
            format!(r#"<ul data-type="taskList"><li data-type="taskItem" data-checked="false"><div><p>{text}</p></div></li></ul>"#)
        };
        // In a table, and in an element whose contents are only shown as text.
        let html = format!(
            "<table><tbody><tr><th>{}</th><td>{}</td></tr></tbody></table><figure>{}</figure>{}",
            list("A"),
            list("B"),
            list("hidden"),
            list("C"),
        );
        let mut drawn = Vec::new();
        boxes(&parse(&html), &mut drawn);
        assert_eq!(drawn.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
        for (index, text) in drawn {
            let next = relay_plane::checklist::set_task(&html, index as i64, true).unwrap();
            let ticked = next.split("<li ").find(|li| li.contains(r#"data-checked="true""#)).unwrap();
            assert!(ticked.contains(&format!("<p>{text}</p>")), "box {text} (index {index}) ticked {ticked}");
        }
    }

    #[test]
    fn drops_scripts_and_unsafe_links() {
        let b = parse(r#"<p>hi <a href="javascript:alert(1)">x</a><script>alert(1)</script></p>"#);
        let Block::Para(p) = &b[0] else { panic!() };
        assert!(p.links.is_empty());
        assert!(!p.text.contains("alert"), "{:?}", p.text);
    }
}
