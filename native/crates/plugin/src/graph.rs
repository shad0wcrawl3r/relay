//! What each plugin produces and consumes, as a graph to draw.
//!
//! Nodes are the core, the plugins, and the things that flow between them:
//! capabilities, events, the plugins' services and the core APIs they use.
//! Every edge points from a producer to a consumer.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::registry::Registry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// Relay itself: serves the core APIs.
    Core,
    Plugin,
    /// A capability such as `articles`.
    Capability,
    /// An event such as `plane:snapshot`.
    Event,
    /// A service a plugin serves, such as `PlaneService`.
    Service,
    /// A core API a plugin may call, by its permission (`vault`, `ai`, …).
    Api,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    /// Unique in the graph: `core`, `plugin:<id>`, `capability:<name>`,
    /// `event:<name>`, `service:<name>` or `api:<permission>`.
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    /// Why a plugin is off, if it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
    /// A capability or event that something consumes and nothing produces.
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Edge {
    /// The producer's node id.
    pub from: String,
    /// The consumer's node id.
    pub to: String,
    /// A requirement the consumer can do without.
    pub optional: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

impl Graph {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Node ids that `id` sends to.
    pub fn consumers(&self, id: &str) -> Vec<&str> {
        self.edges.iter().filter(|e| e.from == id).map(|e| e.to.as_str()).collect()
    }

    /// Node ids that send to `id`.
    pub fn producers(&self, id: &str) -> Vec<&str> {
        self.edges.iter().filter(|e| e.to == id).map(|e| e.from.as_str()).collect()
    }
}

#[derive(Default)]
struct Builder {
    nodes: BTreeMap<String, Node>,
    edges: Vec<Edge>,
    produced: Vec<String>,
}

impl Builder {
    fn node(&mut self, kind: NodeKind, prefix: &str, name: &str) -> String {
        let id = if prefix.is_empty() { name.to_string() } else { format!("{prefix}:{name}") };
        self.nodes.entry(id.clone()).or_insert_with(|| Node {
            id: id.clone(),
            kind,
            label: name.to_string(),
            disabled: None,
            missing: false,
        });
        id
    }

    fn edge(&mut self, from: &str, to: &str, optional: bool) {
        let e = Edge { from: from.into(), to: to.into(), optional };
        if !self.edges.contains(&e) {
            self.edges.push(e);
        }
    }

    fn produce(&mut self, from: &str, to: &str) {
        self.edge(from, to, false);
        self.produced.push(to.to_string());
    }
}

/// A live link between two plugins, for the flow editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Flow {
    /// The producing plugin's id.
    pub from: String,
    /// The consuming plugin's id.
    pub to: String,
    /// Capability or Event.
    pub kind: NodeKind,
    /// The capability or event name.
    pub name: String,
    pub optional: bool,
}

impl Registry {
    /// The links in use: each enabled consumer's capabilities from the
    /// plugin that feeds them, and each event from every enabled emitter
    /// to every enabled listener.
    pub fn flows(&self) -> Vec<Flow> {
        let mut out = vec![];
        let on = || self.plugins().iter().filter(|p| p.disabled.is_none());
        for c in on() {
            for r in &c.manifest.requires {
                if let Some(p) = self.supplier(&c.manifest.id, &r.capability) {
                    out.push(Flow {
                        from: p.manifest.id.clone(),
                        to: c.manifest.id.clone(),
                        kind: NodeKind::Capability,
                        name: r.capability.clone(),
                        optional: r.optional,
                    });
                }
            }
        }
        for e in on() {
            for ev in &e.manifest.emits {
                for l in on().filter(|l| l.manifest.id != e.manifest.id && l.manifest.listens.contains(ev)) {
                    out.push(Flow {
                        from: e.manifest.id.clone(),
                        to: l.manifest.id.clone(),
                        kind: NodeKind::Event,
                        name: ev.clone(),
                        optional: false,
                    });
                }
            }
        }
        out
    }

    /// What each plugin produces and consumes.
    ///
    /// Disabled plugins stay in the graph, marked, with their edges, so the
    /// view can show what they would connect to. A disabled plugin doesn't
    /// count as a producer when marking capabilities and events missing.
    pub fn graph(&self) -> Graph {
        let mut b = Builder::default();
        let core = b.node(NodeKind::Core, "", "core");
        if let Some(n) = b.nodes.get_mut(&core) {
            n.label = "Relay".into();
        }
        for p in self.plugins() {
            let m = &p.manifest;
            let me = b.node(NodeKind::Plugin, "plugin", &m.id);
            if let Some(n) = b.nodes.get_mut(&me) {
                n.label = m.name.clone();
                n.disabled = p.disabled.clone();
            }
            let enabled = p.disabled.is_none();
            let out = |b: &mut Builder, to: String| {
                if enabled {
                    b.produce(&me, &to);
                } else {
                    b.edge(&me, &to, false);
                }
            };
            for s in &m.services {
                let n = b.node(NodeKind::Service, "service", s);
                out(&mut b, n);
            }
            for c in &m.provides {
                let n = b.node(NodeKind::Capability, "capability", c);
                out(&mut b, n);
            }
            for e in &m.emits {
                let n = b.node(NodeKind::Event, "event", e);
                out(&mut b, n);
            }
            for r in &m.requires {
                let n = b.node(NodeKind::Capability, "capability", &r.capability);
                b.edge(&n, &me, r.optional);
            }
            for e in &m.listens {
                let n = b.node(NodeKind::Event, "event", e);
                b.edge(&n, &me, false);
            }
            for perm in &m.permissions {
                let n = b.node(NodeKind::Api, "api", perm.as_str());
                b.produce(&core, &n);
                b.edge(&n, &me, false);
            }
        }
        let Builder { mut nodes, edges, produced } = b;
        for n in nodes.values_mut() {
            if matches!(n.kind, NodeKind::Capability | NodeKind::Event) {
                n.missing = !produced.contains(&n.id);
            }
        }
        let mut nodes: Vec<Node> = nodes.into_values().collect();
        // Plugins in load order; everything else by id.
        let load_order = |n: &Node| self.plugins().iter().position(|p| format!("plugin:{}", p.manifest.id) == n.id).unwrap_or(0);
        nodes.sort_by(|a, b| (a.kind, load_order(a), &a.id).cmp(&(b.kind, load_order(b), &b.id)));
        Graph { nodes, edges }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(manifests: &[&str]) -> Registry {
        let mut r = Registry::new();
        for (i, extra) in manifests.iter().enumerate() {
            let json = format!(
                r#"{{"id":"a.p{i}","name":"P{i}","publisher":"P","version":"0.1.0","min_relay":"0.0.0",{extra}}}"#
            );
            r.add_json(&json, true, "0.1.0").unwrap();
        }
        r.resolve();
        r
    }

    #[test]
    fn producers_point_at_consumers() {
        let r = registry(&[
            r#""legacy_core":true,"services":["PostService"],"provides":["articles"],"emits":["posts:changed"],"permissions":["vault"]"#,
            r#""requires":[{"capability":"articles"}],"listens":["posts:changed"],"permissions":["vault","ai"]"#,
        ]);
        let g = r.graph();
        assert_eq!(g.consumers("plugin:a.p0"), ["service:PostService", "capability:articles", "event:posts:changed"]);
        assert_eq!(g.consumers("capability:articles"), ["plugin:a.p1"]);
        assert_eq!(g.consumers("event:posts:changed"), ["plugin:a.p1"]);
        assert_eq!(g.consumers("core"), ["api:vault", "api:ai"]);
        assert_eq!(g.consumers("api:vault"), ["plugin:a.p0", "plugin:a.p1"]);
        assert_eq!(g.producers("plugin:a.p1"), ["capability:articles", "event:posts:changed", "api:vault", "api:ai"]);
        assert!(!g.node("capability:articles").unwrap().missing);
        assert_eq!(g.node("plugin:a.p0").unwrap().label, "P0");
        assert_eq!(g.node("core").unwrap().kind, NodeKind::Core);
    }

    #[test]
    fn missing_providers_are_marked() {
        let r = registry(&[
            r#""requires":[{"capability":"articles"}]"#,
            r#""requires":[{"capability":"bees","optional":true}],"listens":["nobody:sends"]"#,
        ]);
        let g = r.graph();
        assert!(g.node("capability:articles").unwrap().missing);
        assert!(g.node("capability:bees").unwrap().missing);
        assert!(g.node("event:nobody:sends").unwrap().missing);
        assert!(g.node("plugin:a.p0").unwrap().disabled.is_some());
        assert!(g.node("plugin:a.p1").unwrap().disabled.is_none());
        let bees = g.edges.iter().find(|e| e.from == "capability:bees").unwrap();
        assert!(bees.optional);
    }

    #[test]
    fn a_disabled_provider_does_not_count() {
        let r = registry(&[
            r#""provides":["bees"],"requires":[{"capability":"articles"}]"#,
            r#""requires":[{"capability":"bees"}]"#,
        ]);
        let g = r.graph();
        assert!(g.node("capability:bees").unwrap().missing);
        assert_eq!(g.consumers("plugin:a.p0"), ["capability:bees"]);
    }

    #[test]
    fn serializes_for_a_view() {
        let g = registry(&[r#""provides":["articles"]"#]).graph();
        let v = serde_json::to_value(&g).unwrap();
        assert_eq!(v["nodes"][0]["kind"], "core");
        assert_eq!(v["edges"][0]["from"], "plugin:a.p0");
    }

    #[test]
    fn plugins_keep_load_order() {
        let mut r = Registry::new();
        for id in ["z.last", "a.first"] {
            r.add_json(&format!(r#"{{"id":"{id}","name":"N","publisher":"P","version":"0.1.0","min_relay":"0.0.0"}}"#), true, "0.1.0").unwrap();
        }
        let ids: Vec<String> = r.graph().nodes.into_iter().filter(|n| n.kind == NodeKind::Plugin).map(|n| n.id).collect();
        assert_eq!(ids, ["plugin:z.last", "plugin:a.first"]);
    }

    #[test]
    fn flows_follow_links_and_events() {
        let mut r = registry(&[
            r#""provides":["articles"],"emits":["a:said"]"#,
            r#""provides":["articles"]"#,
            r#""requires":[{"capability":"articles","optional":true}],"listens":["a:said"]"#,
        ]);
        let f = r.flows();
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].from.as_str(), f[0].to.as_str(), f[0].name.as_str(), f[0].optional), ("a.p0", "a.p2", "articles", true));
        assert_eq!((f[1].from.as_str(), f[1].kind), ("a.p0", NodeKind::Event));

        let mut c = crate::registry::Choices::default();
        c.set_link("a.p2", "articles", Some("a.p1"));
        r.set_choices(c);
        r.resolve();
        assert_eq!(r.flows()[0].from, "a.p1");

        let mut c = crate::registry::Choices::default();
        c.off.insert("a.p0".into());
        r.set_choices(c);
        r.resolve();
        let f = r.flows();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].from, "a.p1");
    }
}
