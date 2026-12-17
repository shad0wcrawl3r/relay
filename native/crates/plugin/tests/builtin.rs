//! The first-party plugins' manifests load and fit together.

use relay_plugin::registry::{Registry, Route};

const PLANE: &str = include_str!("../../../plugins/relay.plane/manifest.json");
const DEVTO: &str = include_str!("../../../plugins/relay.devto/manifest.json");
const BUFFER: &str = include_str!("../../../plugins/relay.buffer/manifest.json");
const TERMINAL: &str = include_str!("../../../plugins/relay.terminal/manifest.json");

const RELAY: &str = "0.0.0";

fn load(manifests: &[&str]) -> Registry {
    let mut r = Registry::new();
    for m in manifests {
        r.add_json(m, true, RELAY).unwrap();
    }
    r.resolve();
    r
}

fn all() -> Registry {
    load(&[PLANE, DEVTO, BUFFER, TERMINAL])
}

#[test]
fn all_load_enabled() {
    let r = all();
    assert_eq!(r.plugins().len(), 4);
    for p in r.plugins() {
        assert_eq!(p.disabled, None, "{} is disabled", p.manifest.id);
    }
}

#[test]
fn routes() {
    let r = all();
    assert_eq!(r.route("PlaneService.Snapshot"), Route::Plugin("relay.plane".into()));
    assert_eq!(r.route("PostService.List"), Route::Plugin("relay.devto".into()));
    assert_eq!(r.route("ShipLogService.Draft"), Route::Plugin("relay.plane".into()));
    assert_eq!(r.route("BufferService.Overview"), Route::Plugin("relay.buffer".into()));
    assert_eq!(r.route("SettingsService.Get"), Route::Core);
    assert_eq!(r.route("TerminalService.List"), Route::Unknown);
}

#[test]
fn sidebar_order() {
    let ids: Vec<String> = all().sidebar().into_iter().map(|e| e.id).collect();
    assert_eq!(ids, ["attention", "timeline", "posts", "buffer", "terminal"]);
}

#[test]
fn view_commands_in_order() {
    let titles: Vec<String> = all().commands().into_iter().filter(|c| c.view.is_some()).map(|c| c.title).collect();
    assert_eq!(titles, ["Attention", "Posts", "Buffer", "Timeline", "Terminal"]);
}

#[test]
fn buffer_needs_devto() {
    let r = load(&[PLANE, BUFFER, TERMINAL]);
    let reason = "needs articles, which no plugin provides".to_string();
    assert_eq!(r.get("relay.buffer").unwrap().disabled, Some(reason.clone()));
    assert_eq!(r.route("BufferService.Overview"), Route::Disabled { id: "relay.buffer".into(), reason });
    // Plane only uses articles if it's there (Ship, Ready to write about).
    assert_eq!(r.get("relay.plane").unwrap().disabled, None);
}

#[test]
fn refused_as_third_party() {
    for m in [PLANE, DEVTO, BUFFER, TERMINAL] {
        assert!(Registry::new().add_json(m, false, RELAY).is_err());
    }
}

#[test]
fn flow_graph() {
    let g = all().graph();
    assert_eq!(g.consumers("capability:articles"), ["plugin:relay.plane", "plugin:relay.buffer"]);
    assert_eq!(g.consumers("capability:buffer-planning"), ["plugin:relay.plane"]);
    assert_eq!(g.consumers("event:buffer:changed"), ["plugin:relay.plane"]);
    // The sign-in link goes to the UI only, not to other plugins.
    assert!(g.consumers("event:buffer:signin").is_empty());
    assert_eq!(g.producers("capability:articles"), ["plugin:relay.devto"]);
    assert_eq!(g.consumers("capability:plane-items"), ["plugin:relay.devto"]);
    assert!(g.edges.iter().any(|e| e.from == "capability:plane-items" && e.optional));
    assert_eq!(g.producers("event:plane:snapshot"), ["plugin:relay.plane"]);
    assert!(g.nodes.iter().all(|n| !n.missing && n.disabled.is_none()), "{:?}", g.nodes);
}
