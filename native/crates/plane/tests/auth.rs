//! Signing in and keeping the token fresh, against a fake Plane.

mod common;

use std::sync::Arc;

use common::*;
use relay_plane::client::Client;
use relay_plane::service::PlaneService;
use serde_json::{Value, json};

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The browser: follows the consent page to Plane's redirect, with the
/// query `answer` makes from the state Relay sent. Several queries, split
/// by spaces, are loaded in turn.
fn browser(relay: &FakeRelay, port: u16, answer: impl Fn(&str) -> String + Send + 'static) {
    *relay.on_open.lock().unwrap() = Some(Box::new(move |consent: &str| {
        let q: std::collections::HashMap<String, String> =
            url::Url::parse(consent).unwrap().query_pairs().into_owned().collect();
        let query = answer(&q["state"]);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            for query in query.split(' ') {
                let _ = ureq::get(&format!("http://127.0.0.1:{port}/oauth/callback?{query}")).call();
            }
        });
    }));
}

fn setup(port: u16) -> (Fake, Arc<FakeRelay>, Arc<Client>) {
    let f = fake();
    let relay = FakeRelay::new(&f.base);
    relay.config.lock().unwrap().get_mut("plane").unwrap()["redirectPort"] = json!(port);
    f.route("GET /auth/o/app-installation/", json!([{"id": "inst1", "workspace_detail": {"slug": "acme"}}]));
    *relay.secret_words.lock().unwrap() = vec!["csecret".into(), "bot-1".into()];
    (f, relay.clone(), Arc::new(Client::new(relay)))
}

#[test]
fn sign_in_mints_a_bot_token_for_the_installation() {
    let port = free_port();
    let (f, relay, client) = setup(port);
    f.state.lock().unwrap().minted = vec!["bot-1".into()];
    browser(&relay, port, |state| format!("app_installation_id=inst1&code=unused&state={state}"));
    let host = relay.clone();
    client.connect(&|u| relay_plane::host::Host::open_url(&*host, u)).unwrap();

    let consent = relay.opened.lock().unwrap()[0].clone();
    assert!(consent.starts_with(&format!("{}/auth/o/authorize-app/?client_id=cid&redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Foauth%2Fcallback&response_type=code", f.base)), "{consent}");
    let tok = relay.token();
    assert_eq!(tok["access_token"], "bot-1");
    assert_eq!(tok["workspace"], "acme");
    assert_eq!(tok["installation_id"], "inst1");
    assert!(tok["expiry"].as_str().unwrap().starts_with("20"));
    let seen = f.seen();
    let mint = seen.iter().find(|s| s.url == "/auth/o/token/").unwrap();
    // HTTP Basic client_id:secret, the grant in the form.
    assert_eq!(mint.auth, "Basic Y2lkOmNzZWNyZXQ=");
    let form: std::collections::HashMap<String, String> = url::form_urlencoded::parse(mint.body.as_bytes()).into_owned().collect();
    assert_eq!(form["grant_type"], "client_credentials");
    assert_eq!(form["app_installation_id"], "inst1");
    assert!(!form.contains_key("code"));
    let check = seen.iter().find(|s| s.path() == "/auth/o/app-installation/").unwrap();
    assert_eq!(check.url, "/auth/o/app-installation/?id=inst1");
    assert_eq!(check.auth, "Bearer bot-1");
    assert!(client.connected());
    assert_eq!(client.workspace(), "acme");
}

#[test]
fn sign_in_ignores_a_wrong_state_and_reports_plane_s_errors() {
    let port = free_port();
    let (f, relay, client) = setup(port);
    // A forged or bare callback doesn't end the wait, and its installation
    // is never used: what ends it is the answer carrying this state.
    let host = relay.clone();
    browser(&relay, port, |state| format!("app_installation_id=evil&state=forged x=1 error=forged error=access_denied&error_description=Nope&state={state}"));
    let err = client.connect(&|u| relay_plane::host::Host::open_url(&*host, u)).unwrap_err();
    assert_eq!(err, "Plane refused the request (access_denied: Nope)");
    assert!(f.seen().iter().all(|s| s.url != "/auth/o/token/"));
    assert!(relay.secrets.lock().unwrap().get("plane-oauth").is_none());

    relay.secrets.lock().unwrap().remove("plane-client-secret");
    let err = client.connect(&|u| relay_plane::host::Host::open_url(&*host, u)).unwrap_err();
    assert_eq!(err, "set the Plane client ID and secret in Settings first");
}

#[test]
fn a_401_mints_a_new_token_once() {
    let (f, relay, client) = setup(0);
    relay.put_token("old", "2999-01-01T00:00:00Z");
    f.state.lock().unwrap().minted = vec!["bot-1".into()];
    f.once("GET /api/v1/users/me/", 401, json!({}));
    f.route("GET /api/v1/users/me/", json!({"id": "u1"}));
    let me: Value = client.api.get("/api/v1/users/me/").unwrap();
    assert_eq!(me["id"], "u1");
    let seen = f.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].auth, "Bearer old");
    assert_eq!(seen[1].url, "/auth/o/token/");
    assert_eq!(seen[2].auth, "Bearer bot-1");
    assert_eq!(relay.token()["access_token"], "bot-1");
    assert_eq!(relay.token()["workspace"], "acme", "the workspace is kept");

    // A second 401 in a row is an error, not a loop.
    f.once("GET /api/v1/users/me/", 401, json!({}));
    f.once("GET /api/v1/users/me/", 401, json!({"detail": "no"}));
    let err = client.api.get::<Value>("/api/v1/users/me/").unwrap_err();
    assert!(err.starts_with("plane: 401"), "{err}");
}

/// Another copy of Relay (the Wails app, relay-core) shares the keychain
/// entry: a token it minted is used, not replaced, so neither copy knocks
/// the other out.
#[test]
fn refresh_rereads_the_keychain_first() {
    let (f, relay, client) = setup(0);
    f.route("GET /api/v1/users/me/", json!({"id": "u1"}));
    relay.put_token("mine", "2999-01-01T00:00:00Z");
    client.api.get::<Value>("/api/v1/users/me/").unwrap();
    // The other copy mints: the keychain now holds its token.
    relay.put_token("theirs", "2999-01-01T00:00:00Z");
    f.once("GET /api/v1/users/me/", 401, json!({}));
    f.clear();
    client.api.get::<Value>("/api/v1/users/me/").unwrap();
    let seen = f.seen();
    assert_eq!(seen.iter().map(|s| s.auth.as_str()).collect::<Vec<_>>(), ["Bearer mine", "Bearer theirs"]);
    assert!(seen.iter().all(|s| s.url != "/auth/o/token/"), "nothing minted");

    // An expired token with nothing newer in the keychain is minted again
    // before use.
    relay.put_token("stale", "2000-01-01T00:00:00Z");
    client.auth.forget();
    f.clear();
    client.api.get::<Value>("/api/v1/users/me/").unwrap();
    let seen = f.seen();
    assert_eq!(seen[0].url, "/auth/o/token/");
    assert_eq!(seen[1].auth, "Bearer minted");
}

#[test]
fn a_refused_mint_signs_out() {
    let (f, relay, client) = setup(0);
    relay.put_token("stale", "2000-01-01T00:00:00Z");
    f.route_status("POST /auth/o/token/", 400, json!({"error": "invalid_client", "error_description": "Bad secret"}));
    let svc = PlaneService::new(client.clone(), relay.clone());
    let snap = svc.handle("SyncNow", &[]).unwrap();
    assert_eq!(snap["connected"], false);
    assert_eq!(snap["error"], "plane: not connected: refresh failed: token request failed: Bad secret (invalid_client)");
}
