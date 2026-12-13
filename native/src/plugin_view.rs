//! Settings → Plugins: the loaded plugins, why one is off, and the flow of
//! what each produces and consumes (design/plugins-native.md §5a).
//!
//! The flow reads left to right: producers (Relay and the plugins), what
//! flows (capabilities, events, services, core APIs), and consumers (the
//! plugins, and Relay's UI, which calls the services).

use gpui::{Bounds, Hsla, PathBuilder, Pixels, div, point, prelude::*, px, rgb};
use relay_plugin::graph::{Graph, NodeKind};

use crate::theme as t;
use crate::{Relay, plugins};

const NODE_W: f32 = 168.;
const NODE_H: f32 = 26.;
const ROW: f32 = 34.;
const GUTTER: f32 = 96.;
/// Column headings sit above the first row.
const HEAD: f32 = 26.;

/// The node id of Relay's UI, which consumes every service.
const UI: &str = "ui";

/// One box in the drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    /// Unique in its column: a graph node id, or `ui`.
    pub id: String,
    pub label: String,
    pub kind: NodeKind,
    pub col: usize,
    pub row: usize,
    /// A plugin that is off, or a flow nothing produces.
    pub warn: bool,
}

/// One edge: column `col` row `from` to column `col + 1` row `to`.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub col: usize,
    pub from: usize,
    pub to: usize,
    pub optional: bool,
    pub kind: NodeKind,
}

#[derive(Debug, Default, PartialEq)]
pub struct Layout {
    pub nodes: Vec<Placed>,
    pub links: Vec<Link>,
    pub rows: usize,
}

/// Lays the graph out in three columns. Core APIs are left out: the
/// plugin list names each plugin's, and drawn they bury the flows.
pub fn layout(g: &Graph) -> Layout {
    let g = &without_apis(g);
    let is_producer = |id: &str| g.edges.iter().any(|e| e.from == id) && !is_flow(g, id);
    let is_consumer = |id: &str| g.edges.iter().any(|e| e.to == id) && !is_flow(g, id);

    let actors = g.nodes.iter().filter(|n| matches!(n.kind, NodeKind::Core | NodeKind::Plugin));
    let left: Vec<&str> = actors.clone().filter(|n| is_producer(&n.id)).map(|n| n.id.as_str()).collect();
    let mut right: Vec<&str> = actors.filter(|n| n.kind == NodeKind::Plugin && is_consumer(&n.id)).map(|n| n.id.as_str()).collect();

    // Flows by kind, then by their first producer, so edges cross less.
    let first_producer = |id: &str| {
        g.edges.iter().filter(|e| e.to == id).filter_map(|e| left.iter().position(|l| *l == e.from)).min().unwrap_or(usize::MAX)
    };
    let mut middle: Vec<&str> = g.nodes.iter().filter(|n| is_flow(g, &n.id)).map(|n| n.id.as_str()).collect();
    middle.sort_by_key(|id| (g.node(id).map(|n| n.kind), first_producer(id), *id));
    if middle.iter().any(|id| g.node(id).is_some_and(|n| n.kind == NodeKind::Service)) {
        right.push(UI);
    }

    let mut out = Layout { rows: left.len().max(middle.len()).max(right.len()), ..Default::default() };
    for (col, ids) in [&left, &middle, &right].into_iter().enumerate() {
        for (row, id) in ids.iter().enumerate() {
            let placed = match g.node(id) {
                Some(n) => Placed {
                    id: n.id.clone(),
                    label: n.label.clone(),
                    kind: n.kind,
                    col,
                    row,
                    warn: n.disabled.is_some() || n.missing,
                },
                None => Placed { id: UI.into(), label: "Relay UI".into(), kind: NodeKind::Core, col, row, warn: false },
            };
            out.nodes.push(placed);
        }
    }
    let pos = |ids: &[&str], id: &str| ids.iter().position(|x| *x == id);
    for e in &g.edges {
        let kind = g.node(&e.to).or(g.node(&e.from)).map(|n| n.kind).unwrap_or(NodeKind::Plugin);
        if let (Some(from), Some(to)) = (pos(&left, &e.from), pos(&middle, &e.to)) {
            out.links.push(Link { col: 0, from, to, optional: e.optional, kind });
        } else if let (Some(from), Some(to)) = (pos(&middle, &e.from), pos(&right, &e.to)) {
            out.links.push(Link { col: 1, from, to, optional: e.optional, kind: g.node(&e.from).map(|n| n.kind).unwrap_or(kind) });
        }
    }
    for (from, id) in middle.iter().enumerate() {
        if g.node(id).is_some_and(|n| n.kind == NodeKind::Service)
            && let Some(to) = pos(&right, UI)
        {
            out.links.push(Link { col: 1, from, to, optional: false, kind: NodeKind::Service });
        }
    }
    out
}

fn without_apis(g: &Graph) -> Graph {
    let api = |id: &str| g.node(id).is_some_and(|n| n.kind == NodeKind::Api);
    Graph {
        nodes: g.nodes.iter().filter(|n| n.kind != NodeKind::Api).cloned().collect(),
        edges: g.edges.iter().filter(|e| !api(&e.from) && !api(&e.to)).cloned().collect(),
    }
}

fn is_flow(g: &Graph, id: &str) -> bool {
    g.node(id).is_some_and(|n| !matches!(n.kind, NodeKind::Core | NodeKind::Plugin))
}

fn kind_color(kind: NodeKind) -> u32 {
    match kind {
        NodeKind::Capability => 0x46a758,
        NodeKind::Event => 0xf59e0b,
        NodeKind::Service => 0x60a5fa,
        NodeKind::Api => 0xa78bfa,
        NodeKind::Core | NodeKind::Plugin => t::TEXT_MUTED,
    }
}

fn kind_name(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Capability => "capability",
        NodeKind::Event => "event",
        NodeKind::Service => "service",
        NodeKind::Api => "core API",
        NodeKind::Core | NodeKind::Plugin => "",
    }
}

fn x(col: usize) -> f32 {
    col as f32 * (NODE_W + GUTTER)
}

fn y(row: usize) -> f32 {
    HEAD + row as f32 * ROW
}

fn hsla(c: u32, alpha: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = alpha;
    h
}

fn paint_links(bounds: Bounds<Pixels>, links: &[Link], window: &mut gpui::Window) {
    for l in links {
        let from = point(bounds.origin.x + px(x(l.col) + NODE_W), bounds.origin.y + px(y(l.from) + NODE_H / 2.));
        let to = point(bounds.origin.x + px(x(l.col + 1)), bounds.origin.y + px(y(l.to) + NODE_H / 2.));
        let bend = px(GUTTER / 2.);
        let mut b = PathBuilder::stroke(px(1.25));
        if l.optional {
            b = b.dash_array(&[px(4.), px(3.)]);
        }
        b.move_to(from);
        b.cubic_bezier_to(to, point(from.x + bend, from.y), point(to.x - bend, to.y));
        if let Ok(path) = b.build() {
            window.paint_path(path, hsla(kind_color(l.kind), 0.55));
        }
    }
}

impl Relay {
    pub(crate) fn plugins_section(&self) -> gpui::Div {
        let reg = plugins::registry();
        let mut body = div().flex().flex_col().child(Self::section_title("Plugins"));
        for p in reg.plugins() {
            let m = &p.manifest;
            let what = if m.legacy_core {
                "Built in, served by relay-core for now.".to_string()
            } else if m.exec.is_none() {
                "Built in.".to_string()
            } else {
                format!("{} {}", m.publisher, m.version)
            };
            let status = match &p.disabled {
                Some(reason) => div().text_color(rgb(t::DANGER)).child(format!("Off: {reason}")),
                None => div().text_color(rgb(t::OK)).child("On"),
            };
            let mut perms: Vec<&str> = m.permissions.iter().map(|p| p.as_str()).collect();
            perms.sort();
            let detail = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(status)
                .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(if perms.is_empty() {
                    "No permissions.".to_string()
                } else {
                    format!("Can use: {}", perms.join(", "))
                }));
            body = body.child(Self::row(&m.name, what, detail));
        }
        body.child(div().pt(px(14.)).pb(px(6.)).text_color(rgb(t::TEXT)).child("How they connect"))
            .child(flow_view(&reg.graph()))
    }
}

/// The drawing, sized to fit its rows.
fn flow_view(g: &Graph) -> impl IntoElement {
    let lay = layout(g);
    let width = x(2) + NODE_W;
    let height = y(lay.rows) + 8.;
    let links = lay.links.clone();
    let heads = ["Produces", "Flows", "Consumes"].into_iter().enumerate().map(|(col, h)| {
        div().absolute().left(px(x(col))).top(px(0.)).text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(h.to_uppercase())
    });
    let boxes = lay.nodes.into_iter().map(|n| {
        let color = kind_color(n.kind);
        let flow = !matches!(n.kind, NodeKind::Core | NodeKind::Plugin);
        div()
            .absolute()
            .left(px(x(n.col)))
            .top(px(y(n.row)))
            .w(px(NODE_W))
            .h(px(NODE_H))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(t::R_BUTTON))
            .border_1()
            .bg(rgb(t::SURFACE))
            .when(n.warn, |d| d.border_color(rgb(t::RED)))
            .when(!n.warn, |d| d.border_color(if flow { hsla(color, 0.6) } else { rgb(t::BORDER_STRONG).into() }))
            .text_size(px(12.))
            .when(flow, |d| d.child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(color))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(rgb(if n.warn { t::DANGER } else { t::TEXT }))
                    .child(n.label),
            )
            .when(flow, |d| d.child(div().flex_none().text_size(px(10.)).text_color(rgb(t::TEXT_DIM)).child(kind_name(n.kind))))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .relative()
                .w(px(width))
                .h(px(height))
                .child(gpui::canvas(|_, _, _| (), move |bounds, _, window, _| paint_links(bounds, &links, window)).absolute().size_full())
                .children(heads)
                .children(boxes),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(t::TEXT_DIM))
                .child("Dashed: optional. Red: a plugin that's off, or something nothing provides. Core APIs are listed with each plugin above."),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_plugin::registry::Registry;

    fn builtin() -> Layout {
        layout(&plugins::registry().graph())
    }

    fn col(l: &Layout, c: usize) -> Vec<&str> {
        l.nodes.iter().filter(|n| n.col == c).map(|n| n.id.as_str()).collect()
    }

    fn row(l: &Layout, c: usize, id: &str) -> usize {
        l.nodes.iter().find(|n| n.col == c && n.id == id).unwrap().row
    }

    #[test]
    fn three_columns() {
        let l = builtin();
        assert_eq!(col(&l, 0), ["plugin:relay.plane", "plugin:relay.devto", "plugin:relay.buffer"]);
        assert!(l.nodes.iter().all(|n| n.kind != NodeKind::Api));
        assert_eq!(*col(&l, 2).last().unwrap(), UI);
        assert!(col(&l, 2).contains(&"plugin:relay.buffer"));
        assert!(col(&l, 1).contains(&"capability:articles"));
        assert!(l.nodes.iter().all(|n| !n.warn));
        assert_eq!(l.rows, col(&l, 1).len());
    }

    #[test]
    fn devto_feeds_buffer_through_articles() {
        let l = builtin();
        let devto = row(&l, 0, "plugin:relay.devto");
        let articles = row(&l, 1, "capability:articles");
        let buffer = row(&l, 2, "plugin:relay.buffer");
        assert!(l.links.contains(&Link { col: 0, from: devto, to: articles, optional: false, kind: NodeKind::Capability }));
        assert!(l.links.contains(&Link { col: 1, from: articles, to: buffer, optional: false, kind: NodeKind::Capability }));
        let items = row(&l, 1, "capability:plane-items");
        assert!(l.links.iter().any(|k| k.col == 1 && k.from == items && k.optional));
    }

    #[test]
    fn services_go_to_the_ui() {
        let l = builtin();
        let ui = row(&l, 2, UI);
        let svc = row(&l, 1, "service:PlaneService");
        assert!(l.links.contains(&Link { col: 1, from: svc, to: ui, optional: false, kind: NodeKind::Service }));
    }

    #[test]
    fn missing_and_off_are_marked() {
        let mut r = Registry::new();
        r.add_json(r#"{"id":"a.b","name":"B","publisher":"P","version":"0.1.0","min_relay":"0.0.0","requires":[{"capability":"articles"}]}"#, true, "0.1.0")
            .unwrap();
        r.resolve();
        let l = layout(&r.graph());
        let warned: Vec<&str> = l.nodes.iter().filter(|n| n.warn).map(|n| n.id.as_str()).collect();
        assert_eq!(warned, ["capability:articles", "plugin:a.b"]);
    }
}
