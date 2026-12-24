//! Settings → Plugins: each plugin with its on/off switch, and the flow
//! editor (design/plugins-native.md §5a), in the style of n8n:
//!
//! - each plugin is a node you can drag by its title;
//! - inputs on the left are what it requires and listens to, outputs on the
//!   right what it provides and emits;
//! - wires show what feeds what. Drag from an output to a matching input to
//!   pick which plugin feeds it; click a fed input to unhook it.
//!
//! Positions and links are saved with the rest of the plugin state.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    ClickEvent, Context, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    SharedString, Window, div, fill, point, prelude::*, px, rgb, size,
};
use relay_plugin::graph::NodeKind;
use relay_plugin::registry::Registry;

use crate::theme as t;
use crate::{Relay, plugins};

const NODE_W: f32 = 184.;
const HEADER: f32 = 34.;
const PORT_ROW: f32 = 24.;
const FOOTER: f32 = 24.;
const COL_GAP: f32 = 60.;
const ROW_GAP: f32 = 28.;
const PAD: f32 = 20.;
/// How close to a port the pointer must be to grab or drop on it.
const PORT_HIT: f32 = 12.;
const GRID: f32 = 20.;
const MIN_H: f32 = 420.;

/// One input or output on a node.
#[derive(Debug, Clone, PartialEq)]
pub struct PortRow {
    pub name: String,
    pub kind: NodeKind,
    pub optional: bool,
}

/// A plugin as the editor draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeBox {
    pub id: String,
    pub title: String,
    /// Why it's off, if it is.
    pub off: Option<String>,
    pub x: f32,
    pub y: f32,
    pub inputs: Vec<PortRow>,
    pub outputs: Vec<PortRow>,
    pub services: Vec<String>,
}

impl NodeBox {
    /// Inputs are listed first, then outputs, each on its own row, so
    /// every label gets the node's width.
    pub fn height(&self) -> f32 {
        let rows = (self.inputs.len() + self.outputs.len()).max(1) as f32;
        HEADER + 4. + rows * PORT_ROW + if self.services.is_empty() { 6. } else { FOOTER }
    }

    /// Where a port's dot sits, in editor coordinates.
    pub fn port(&self, output: bool, i: usize) -> (f32, f32) {
        let row = if output { self.inputs.len() + i } else { i };
        (self.x + if output { NODE_W } else { 0. }, self.y + HEADER + 4. + row as f32 * PORT_ROW + PORT_ROW / 2.)
    }
}

/// A port, named by its plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    pub plugin: String,
    pub name: String,
    pub kind: NodeKind,
    pub output: bool,
}

/// A wire between two ports, in editor coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Wire {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub kind: NodeKind,
    pub optional: bool,
}

/// The nodes: saved positions, else laid out in columns by how deep each
/// plugin sits in the flow.
/// Each node's column: the longest path to it over the edges left once
/// those closing a cycle are dropped (Plane and Dev.to, or Plane and Buffer,
/// use each other). Back edges are found walking depth first in node order,
/// so earlier nodes stay to the left.
pub fn depths(n: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    // 0 unseen, 1 on the walk's path, 2 done.
    fn walk(v: usize, edges: &[(usize, usize)], state: &mut [u8], keep: &mut Vec<(usize, usize)>) {
        state[v] = 1;
        for &(a, b) in edges.iter().filter(|e| e.0 == v) {
            match state[b] {
                0 => {
                    keep.push((a, b));
                    walk(b, edges, state, keep);
                }
                2 => keep.push((a, b)),
                _ => {} // closes a cycle
            }
        }
        state[v] = 2;
    }
    let mut state = vec![0u8; n];
    let mut keep = Vec::new();
    for v in 0..n {
        if state[v] == 0 {
            walk(v, edges, &mut state, &mut keep);
        }
    }
    let mut depth = vec![0usize; n];
    for _ in 0..n {
        for &(a, b) in &keep {
            depth[b] = depth[b].max(depth[a] + 1);
        }
    }
    depth
}

pub fn nodes(reg: &Registry, saved: &BTreeMap<String, [f32; 2]>) -> Vec<NodeBox> {
    let ids: Vec<&str> = reg.plugins().iter().map(|p| p.manifest.id.as_str()).collect();
    let edges: Vec<(usize, usize)> = reg
        .flows()
        .iter()
        .filter_map(|f| Some((ids.iter().position(|i| *i == f.from)?, ids.iter().position(|i| *i == f.to)?)))
        .collect();
    let depth = depths(ids.len(), &edges);
    let mut column_y: BTreeMap<usize, f32> = BTreeMap::new();
    reg.plugins()
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let m = &p.manifest;
            let row = |name: &String, kind, optional| PortRow { name: name.clone(), kind, optional };
            let mut node = NodeBox {
                id: m.id.clone(),
                title: m.name.clone(),
                off: p.disabled.clone(),
                x: 0.,
                y: 0.,
                inputs: m
                    .requires
                    .iter()
                    .map(|r| row(&r.capability, NodeKind::Capability, r.optional))
                    .chain(m.listens.iter().map(|e| row(e, NodeKind::Event, false)))
                    .collect(),
                outputs: m
                    .provides
                    .iter()
                    .map(|c| row(c, NodeKind::Capability, false))
                    .chain(m.emits.iter().map(|e| row(e, NodeKind::Event, false)))
                    .collect(),
                services: m.services.clone(),
            };
            if let Some([x, y]) = saved.get(&m.id) {
                (node.x, node.y) = (*x, *y);
            } else {
                let y = column_y.entry(depth[i]).or_insert(PAD);
                (node.x, node.y) = (PAD + depth[i] as f32 * (NODE_W + COL_GAP), *y);
                *y += node.height() + ROW_GAP;
            }
            node
        })
        .collect()
}

/// The wires in use, from each producer's output to each consumer's input.
pub fn wires(reg: &Registry, nodes: &[NodeBox]) -> Vec<Wire> {
    let find = |id: &str| nodes.iter().find(|n| n.id == id);
    let index = |rows: &[PortRow], name: &str, kind| rows.iter().position(|r| r.name == name && r.kind == kind);
    reg.flows()
        .into_iter()
        .filter_map(|f| {
            let (a, b) = (find(&f.from)?, find(&f.to)?);
            let out = index(&a.outputs, &f.name, f.kind)?;
            let inp = index(&b.inputs, &f.name, f.kind)?;
            Some(Wire { from: a.port(true, out), to: b.port(false, inp), kind: f.kind, optional: f.optional })
        })
        .collect()
}

/// The port under a point, if any.
pub fn port_at(nodes: &[NodeBox], x: f32, y: f32) -> Option<Port> {
    for n in nodes {
        for (output, rows) in [(false, &n.inputs), (true, &n.outputs)] {
            for (i, r) in rows.iter().enumerate() {
                let (px_, py_) = n.port(output, i);
                if (x - px_).abs() <= PORT_HIT && (y - py_).abs() <= PORT_HIT {
                    return Some(Port { plugin: n.id.clone(), name: r.name.clone(), kind: r.kind, output });
                }
            }
        }
    }
    None
}

/// The node whose title bar is under a point, if any (the topmost).
pub fn header_at(nodes: &[NodeBox], x: f32, y: f32) -> Option<&NodeBox> {
    nodes.iter().rev().find(|n| x >= n.x && x <= n.x + NODE_W && y >= n.y && y <= n.y + HEADER)
}

/// The editor's height: everything fits, at least MIN_H.
fn canvas_height(nodes: &[NodeBox]) -> f32 {
    nodes.iter().map(|n| n.y + n.height() + PAD).fold(MIN_H, f32::max)
}

/// A line from one point to another, in editor coordinates.
type Segment = ((f32, f32), (f32, f32));

/// What a drag is doing.
#[derive(Debug, Clone)]
enum Drag {
    /// Moving a node; `grab` is the pointer's offset from its corner.
    Node { id: String, grab: (f32, f32) },
    /// Drawing a link from an output; `at` is the pointer.
    Link { from: Port, at: (f32, f32) },
    /// Panning the canvas: where the pointer went down, and the pan then.
    Pan { start: (f32, f32), pan: (f32, f32) },
}

/// The editor's live state.
#[derive(Default)]
pub struct Editor {
    drag: Option<Drag>,
    /// The canvas's top-left in window coordinates, as last painted.
    origin: Rc<Cell<Point<Pixels>>>,
    /// How far the canvas is panned; for this launch only.
    pan: (f32, f32),
}

impl Editor {
    /// A window point on the canvas, before panning.
    fn screen(&self, p: Point<Pixels>) -> (f32, f32) {
        let o = self.origin.get();
        (f32::from(p.x - o.x), f32::from(p.y - o.y))
    }

    /// A window point in editor coordinates (panning undone).
    fn local(&self, p: Point<Pixels>) -> (f32, f32) {
        let (x, y) = self.screen(p);
        (x - self.pan.0, y - self.pan.1)
    }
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

fn hsla(c: u32, alpha: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = alpha;
    h
}

fn paint_wire(origin: Point<Pixels>, from: (f32, f32), to: (f32, f32), color: Hsla, dashed: bool, window: &mut Window) {
    let at = |(x, y): (f32, f32)| point(origin.x + px(x), origin.y + px(y));
    let bend = ((to.0 - from.0).abs() / 2.).max(40.);
    let mut b = PathBuilder::stroke(px(1.75));
    if dashed {
        b = b.dash_array(&[px(5.), px(4.)]);
    }
    b.move_to(at(from));
    b.cubic_bezier_to(at(to), at((from.0 + bend, from.1)), at((to.0 - bend, to.1)));
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

impl Relay {
    /// Turns a plugin on or off, and saves it.
    fn toggle_plugin(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.plugin_state_unreadable && plugins::catalog().get(id).is_some_and(|p| !p.builtin) {
            self.toast("Relay couldn't read the saved plugin settings, so installed plugins stay off.", true, false, cx);
            return;
        }
        let Some(state) = self.plugin_state.as_mut() else { return };
        state.toggle(id);
        plugins::apply(state);
        // Turning it off and on again retries one that failed or stopped.
        self.plugin_host.errors.remove(id);
        self.toasts.answered(&crate::toast::Action::RestartPlugin(id.to_string()));
        self.save_plugin_state(cx);
        self.sync_plugins(cx);
        cx.notify();
    }

    /// Saves the plugin state through relay-core. Nothing is saved before
    /// the saved state has loaded, so a launch can't overwrite it.
    pub(crate) fn save_plugin_state(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(core)) = (&self.plugin_state, &self.plane.core) else { return };
        let call = core.call("PrefsService.SetPlugins", vec![serde_json::to_value(state).unwrap_or_default()]);
        let save = cx.spawn(async move |this, cx| {
            if let Err(e) = call.await {
                this.update(cx, |this, cx| this.toast(format!("Couldn't save the plugin settings: {e:#}"), true, true, cx)).ok();
            }
        });
        save.detach();
    }

    fn flow_mouse_down(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let reg = plugins::registry();
        let positions = self.plugin_state.as_ref().map(|s| s.positions.clone()).unwrap_or_default();
        let nodes = nodes(&reg, &positions);
        let (x, y) = self.flow.local(ev.position);
        match port_at(&nodes, x, y) {
            Some(port) if port.output && port.kind == NodeKind::Capability => {
                self.flow.drag = Some(Drag::Link { from: port, at: (x, y) });
            }
            // Clicking a fed capability input unhooks it.
            Some(port) if !port.output && port.kind == NodeKind::Capability => {
                drop(reg);
                if let Some(state) = self.plugin_state.as_mut() {
                    state.choices.set_link(&port.plugin, &port.name, None);
                    plugins::apply(state);
                    self.save_plugin_state(cx);
                }
            }
            Some(_) => {}
            None => {
                self.flow.drag = Some(match header_at(&nodes, x, y) {
                    Some(n) => Drag::Node { id: n.id.clone(), grab: (x - n.x, y - n.y) },
                    None => Drag::Pan { start: self.flow.screen(ev.position), pan: self.flow.pan },
                });
            }
        }
        cx.notify();
    }

    fn flow_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (x, y) = self.flow.local(ev.position);
        let (sx, sy) = self.flow.screen(ev.position);
        match &mut self.flow.drag {
            Some(Drag::Node { id, grab }) => {
                let pos = [(x - grab.0).max(0.), (y - grab.1).max(0.)];
                let id = id.clone();
                if let Some(state) = self.plugin_state.as_mut() {
                    state.positions.insert(id, pos);
                }
                cx.notify();
            }
            Some(Drag::Link { at, .. }) => {
                *at = (x, y);
                cx.notify();
            }
            Some(Drag::Pan { start, pan }) => {
                let moved = (pan.0 + sx - start.0, pan.1 + sy - start.1);
                self.flow.pan = moved;
                cx.notify();
            }
            None => {}
        }
    }

    fn flow_mouse_up(&mut self, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.flow.drag.take() else { return };
        match drag {
            Drag::Pan { .. } => {}
            Drag::Node { .. } => {
                // Every node gets a saved position once one moves, so the
                // others stay where they were drawn.
                let reg = plugins::registry();
                if let Some(state) = self.plugin_state.as_mut() {
                    for n in nodes(&reg, &state.positions) {
                        state.positions.entry(n.id).or_insert([n.x, n.y]);
                    }
                }
                drop(reg);
                self.save_plugin_state(cx);
            }
            Drag::Link { from, .. } => {
                let (x, y) = self.flow.local(ev.position);
                let reg = plugins::registry();
                let positions = self.plugin_state.as_ref().map(|s| s.positions.clone()).unwrap_or_default();
                let target = port_at(&nodes(&reg, &positions), x, y);
                let ok = target.as_ref().is_some_and(|t| {
                    !t.output && t.kind == NodeKind::Capability && t.name == from.name && reg.can_link(&from.plugin, &t.plugin, &t.name)
                });
                drop(reg);
                if let (true, Some(t), Some(state)) = (ok, target, self.plugin_state.as_mut()) {
                    state.choices.set_link(&t.plugin, &t.name, Some(&from.plugin));
                    plugins::apply(state);
                    self.save_plugin_state(cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn plugins_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let reg = plugins::registry();
        let mut list = div().flex().flex_col();
        for p in reg.plugins() {
            let m = &p.manifest;
            let what = if m.legacy_core {
                "Built in, served by relay-core for now.".to_string()
            } else if m.exec.is_none() {
                "Built in.".to_string()
            } else {
                format!("{} {}", m.publisher, m.version)
            };
            let user_off = self.plugin_state.as_ref().is_some_and(|s| !s.wants(&m.id));
            let installed = !p.builtin && m.exec.is_some();
            let status = match (&p.disabled, self.plugin_host.errors.get(&m.id)) {
                (Some(_), _) if user_off => div().text_color(rgb(t::TEXT_DIM)).child("Off"),
                (Some(reason), _) => div().text_color(rgb(t::DANGER)).child(format!("Off: {reason}")),
                (None, Some(e)) => {
                    let id = m.id.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().text_color(rgb(t::DANGER)).child(format!("Not running: {e}")))
                        .child(
                            div()
                                .id(SharedString::from(format!("plugin-restart-{}", m.id)))
                                .px(px(8.))
                                .rounded(px(t::R_BUTTON))
                                .cursor_pointer()
                                .text_color(rgb(t::TEXT_STRONG))
                                .bg(rgb(t::NAV_ACTIVE))
                                .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                                .child("Restart")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.restart_plugin(&id, cx))),
                        )
                }
                (None, None) if installed && !self.plugin_host.is_running(&m.id) => div().text_color(rgb(t::TEXT_DIM)).child("Starting…"),
                (None, None) if installed => div().text_color(rgb(t::OK)).child("Running"),
                (None, None) => div().text_color(rgb(t::OK)).child("On"),
            };
            let mut perms: Vec<&str> = m.permissions.iter().map(|p| p.as_str()).collect();
            perms.sort();
            let mut can = if perms.is_empty() { "No permissions.".to_string() } else { format!("Can use: {}", perms.join(", ")) };
            if installed {
                for line in crate::plugin_store::reach_text(m) {
                    can.push_str("\n• ");
                    can.push_str(&line);
                }
            }
            let id = m.id.clone();
            let switch = toggle(SharedString::from(format!("plugin-toggle-{}", m.id)), !user_off, self.plugin_state.is_some())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_plugin(&id, cx)));
            let detail = div()
                .flex()
                .items_start()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(status)
                        .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(can)),
                )
                .child(switch);
            list = list.child(Self::row(&m.name, what, detail));
            // A plugin with its own tab is set up there, not here.
            if let Some(p) = m.contributes.settings_page.as_ref().filter(|_| plugins::enabled(&m.id)) {
                let tab: &'static str = crate::plugin_page::tabs().into_iter().find(|(_, id)| *id == m.id).map_or("Plugins", |(t, _)| t);
                let id = m.id.clone();
                list = list.child(
                    div().pl(px(16.)).child(
                        crate::posts_view::button(SharedString::from(format!("plugin-open-page-{}", m.id)), &format!("Open {} settings", p.title), false).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.settings_tab = tab;
                                this.load_plugin_page(&id, cx);
                                cx.notify();
                            },
                        )),
                    ),
                );
            } else if let Some(form) = self.plugin_form(m, cx) {
                list = list.child(form);
            }
        }
        drop(reg);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(list)
            .child(self.store_section(cx))
            .child(div().pt(px(18.)).text_color(rgb(t::TEXT_STRONG)).child("Flow"))
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                "Drag a node by its title. Drag from a capability output (right) to a matching input (left) to pick what feeds it; click a fed input to unhook it.",
            ))
            .child(self.flow_editor(cx))
            .into_any_element()
    }

    fn flow_editor(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let reg = plugins::registry();
        let positions = self.plugin_state.as_ref().map(|s| s.positions.clone()).unwrap_or_default();
        let nodes = nodes(&reg, &positions);
        let wires = wires(&reg, &nodes);
        // While drawing a link: its line, and the inputs it may land on.
        let (pending, targets): (Option<Segment>, Vec<(String, String)>) = match &self.flow.drag {
            Some(Drag::Link { from, at }) => {
                let start = nodes.iter().find(|n| n.id == from.plugin).and_then(|n| {
                    let i = n.outputs.iter().position(|r| r.name == from.name && r.kind == from.kind)?;
                    Some(n.port(true, i))
                });
                let targets = nodes
                    .iter()
                    .flat_map(|n| n.inputs.iter().map(move |r| (n.id.clone(), r.name.clone())))
                    .filter(|(id, name)| *name == from.name && reg.can_link(&from.plugin, id, name))
                    .collect();
                (start.map(|s| (s, *at)), targets)
            }
            _ => (None, vec![]),
        };
        let fed = |id: &str, name: &str| reg.supplier(id, name).is_some();
        let height = canvas_height(&nodes);
        let origin = self.flow.origin.clone();
        let pan = self.flow.pan;
        let boxes: Vec<_> = nodes
            .iter()
            .map(|n| node_card(n, pan, &targets, &|name| fed(&n.id, name)))
            .collect();
        drop(reg);
        let paint = move |bounds: gpui::Bounds<Pixels>, _: (), window: &mut Window, _: &mut gpui::App| {
            origin.set(bounds.origin);
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let dot = hsla(t::BORDER_STRONG, 0.55);
            let shifted = point(bounds.origin.x + px(pan.0), bounds.origin.y + px(pan.1));
            let mut y = pan.1.rem_euclid(GRID);
            while y < h {
                let mut x = pan.0.rem_euclid(GRID);
                while x < w {
                    let at = point(bounds.origin.x + px(x - 0.75), bounds.origin.y + px(y - 0.75));
                    window.paint_quad(fill(gpui::Bounds::new(at, size(px(1.5), px(1.5))), dot));
                    x += GRID;
                }
                y += GRID;
            }
            for wire in &wires {
                paint_wire(shifted, wire.from, wire.to, hsla(kind_color(wire.kind), 0.85), wire.optional, window);
            }
            if let Some((from, to)) = pending {
                paint_wire(shifted, from, to, hsla(t::TEXT_STRONG, 0.8), true, window);
            }
        };
        div()
            .id("flow-editor")
            .relative()
            .w_full()
            .h(px(height))
            .rounded(px(t::R_CARD))
            .border_1()
            .border_color(rgb(t::BORDER))
            .bg(rgb(t::win::BG))
            .overflow_hidden()
            .when(self.flow.drag.is_some(), |d| d.cursor_grabbing())
            .when(self.flow.drag.is_none(), |d| d.cursor_grab())
            .child(gpui::canvas(|_, _, _| (), paint).absolute().size_full())
            .children(boxes)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.flow_mouse_down(ev, cx)))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.flow_mouse_move(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _, cx| this.flow_mouse_up(ev, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _, cx| this.flow_mouse_up(ev, cx)))
    }
}

/// A node: its title bar, ports, and services.
fn node_card(n: &NodeBox, pan: (f32, f32), targets: &[(String, String)], fed: &dyn Fn(&str) -> bool) -> gpui::Div {
    let port = |r: &PortRow, output: bool| {
        let target = !output && targets.iter().any(|(id, name)| *id == n.id && *name == r.name);
        let color = kind_color(r.kind);
        let hollow = !output && r.kind == NodeKind::Capability && !fed(&r.name);
        let dot = div()
            .absolute()
            .top(px(PORT_ROW / 2. - 5.))
            .when(output, |d| d.right(px(-6.)))
            .when(!output, |d| d.left(px(-6.)))
            .size(px(10.))
            .rounded_full()
            .border_2()
            .border_color(rgb(color))
            .when(!hollow, |d| d.bg(rgb(color)))
            .when(hollow, |d| d.bg(rgb(t::SURFACE)))
            .when(target, |d| d.size(px(14.)).top(px(PORT_ROW / 2. - 7.)).when(!output, |d| d.left(px(-8.))));
        let label = if r.optional { format!("{} (optional)", r.name) } else { r.name.clone() };
        div()
            .relative()
            .h(px(PORT_ROW))
            .flex()
            .items_center()
            .px(px(12.))
            .when(output, |d| d.justify_end())
            .text_size(px(12.))
            .text_color(rgb(if target { t::TEXT_STRONG } else { t::TEXT_MUTED }))
            .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .child(dot)
    };
    let empty = n.inputs.is_empty() && n.outputs.is_empty();
    let off = n.off.is_some();
    div()
        .absolute()
        .left(px(n.x + pan.0))
        .top(px(n.y + pan.1))
        .w(px(NODE_W))
        .h(px(n.height()))
        .flex()
        .flex_col()
        .rounded(px(t::R_CARD))
        .border_1()
        .border_color(rgb(if off { t::BORDER } else { t::BORDER_STRONG }))
        .bg(rgb(t::SURFACE))
        .when(off, |d| d.opacity(0.6))
        .child(
            div()
                .h(px(HEADER))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .cursor_grab()
                .border_b_1()
                .border_color(rgb(t::BORDER))
                .child(div().size(px(7.)).rounded_full().bg(rgb(if off { t::TEXT_DIM } else { t::OK })))
                .child(div().flex_1().text_color(rgb(t::TEXT_STRONG)).child(n.title.clone()))
                .when_some(n.off.clone(), |d, why| {
                    d.child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(
                        if why == "turned off" { "off".to_string() } else { why },
                    ))
                }),
        )
        .child(
            div()
                .pt(px(4.))
                .flex()
                .flex_col()
                .children(n.inputs.iter().map(|r| port(r, false)))
                .children(n.outputs.iter().map(|r| port(r, true)))
                .when(empty, |d| {
                    d.child(
                        div().h(px(PORT_ROW)).flex().items_center().px(px(12.)).text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("No inputs or outputs"),
                    )
                }),
        )
        .when(!n.services.is_empty(), |d| {
            d.child(
                div()
                    .h(px(FOOTER))
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .text_size(px(11.))
                    .text_color(rgb(t::TEXT_DIM))
                    .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(format!("serves {}", n.services.join(", ")))),
            )
        })
}

/// An on/off switch.
pub(crate) fn toggle(id: SharedString, on: bool, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(34.))
        .h(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .px(px(2.))
        .rounded_full()
        .bg(rgb(if on { t::OK } else { t::BORDER_STRONG }))
        .when(on, |d| d.justify_end())
        .when(enabled, |d| d.cursor_pointer())
        .when(!enabled, |d| d.opacity(0.5))
        .child(div().size(px(16.)).rounded_full().bg(rgb(t::TEXT_STRONG)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_plugin::registry::Choices;

    fn builtin() -> Registry {
        let mut r = plugins::registry().clone();
        r.set_choices(Choices::default());
        r.resolve();
        r
    }

    fn node<'a>(nodes: &'a [NodeBox], id: &str) -> &'a NodeBox {
        nodes.iter().find(|n| n.id == id).unwrap()
    }

    #[test]
    fn default_layout_follows_the_flow() {
        let r = builtin();
        let n = nodes(&r, &BTreeMap::new());
        let (plane, devto, buffer) = (node(&n, "relay.plane"), node(&n, "relay.devto"), node(&n, "relay.buffer"));
        assert!(plane.x < devto.x && devto.x < buffer.x, "{plane:?} {devto:?} {buffer:?}");
        assert_eq!(node(&n, "relay.terminal").x, PAD);
        // Nodes in one column don't overlap.
        assert!(node(&n, "relay.terminal").y >= plane.y + plane.height());
        assert_eq!(devto.inputs[0], PortRow { name: "plane-items".into(), kind: NodeKind::Capability, optional: true });
        assert_eq!(devto.outputs[0].name, "articles");
        assert_eq!(plane.services, ["PlaneService", "ShipLogService"]);
    }

    #[test]
    fn cycles_keep_their_first_node_left() {
        // 0 ⇄ 1, 1 → 2 → 0, 3 alone.
        let edges = [(0, 1), (1, 0), (1, 2), (2, 0)];
        assert_eq!(depths(4, &edges), [0, 1, 2, 0]);
        assert_eq!(depths(3, &[(1, 2), (0, 2), (0, 1)]), [0, 1, 2], "longest path");
        assert_eq!(depths(2, &[(0, 0)]), [0, 0], "a self-loop");
    }

    #[test]
    fn saved_positions_win() {
        let r = builtin();
        let saved = BTreeMap::from([("relay.buffer".to_string(), [500., 40.])]);
        let b = node(&nodes(&r, &saved), "relay.buffer").clone();
        assert_eq!((b.x, b.y), (500., 40.));
    }

    #[test]
    fn wires_join_ports() {
        let r = builtin();
        let n = nodes(&r, &BTreeMap::new());
        let w = wires(&r, &n);
        let devto = node(&n, "relay.devto");
        let buffer = node(&n, "relay.buffer");
        assert!(w.contains(&Wire { from: devto.port(true, 0), to: buffer.port(false, 0), kind: NodeKind::Capability, optional: false }));
        assert!(w.iter().any(|w| w.optional && w.to == devto.port(false, 0)));
    }

    #[test]
    fn ports_and_headers_are_hit() {
        let r = builtin();
        let n = nodes(&r, &BTreeMap::new());
        let devto = node(&n, "relay.devto");
        let (x, y) = devto.port(true, 0);
        let p = port_at(&n, x + 3., y - 3.).unwrap();
        assert_eq!((p.plugin.as_str(), p.name.as_str(), p.output), ("relay.devto", "articles", true));
        assert!(port_at(&n, x + 40., y).is_none());
        assert_eq!(header_at(&n, devto.x + 20., devto.y + 10.).unwrap().id, "relay.devto");
        assert!(header_at(&n, devto.x + 20., devto.y + HEADER + 5.).is_none());
    }

    #[test]
    fn unhooking_and_turning_off_remove_wires() {
        let mut r = builtin();
        let mut c = Choices::default();
        c.set_link("relay.devto", "plane-items", None);
        r.set_choices(c);
        r.resolve();
        let n = nodes(&r, &BTreeMap::new());
        assert!(!wires(&r, &n).iter().any(|w| w.to == node(&n, "relay.devto").port(false, 0)));

        let mut c = Choices::default();
        c.off.insert("relay.devto".into());
        r.set_choices(c);
        r.resolve();
        let n = nodes(&r, &BTreeMap::new());
        assert_eq!(node(&n, "relay.buffer").off.as_deref(), Some("needs articles, which no plugin provides"));
        assert!(wires(&r, &n).iter().all(|w| w.kind != NodeKind::Capability));
    }
}
