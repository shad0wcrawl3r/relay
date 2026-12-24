//! The Buffer client against a fake Buffer: Go's internal/buffer tests,
//! ported. Each test runs its own fake on a free port.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use relay_buffer::api::Timing;
use relay_buffer::client::{DEFAULT_CLIENT_ID, Error, TokenStore};
use serde_json::{Value, json};

mod common;
use common::*;

#[test]
fn refresh_rotates_and_saves_once() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state.lock().unwrap().token_replies.push((
        200,
        json!({"access_token": "new", "refresh_token": "r2", "expires_in": 3600}),
    ));
    let c = client(&f, &store);
    c.query("query { a }", Value::Null).unwrap();
    c.query("query { a }", Value::Null).unwrap();
    let s = f.state.lock().unwrap();
    assert_eq!(s.token_forms.len(), 1, "refreshed once");
    assert_eq!(s.token_forms[0]["grant_type"], "refresh_token");
    assert_eq!(s.token_forms[0]["refresh_token"], "r1");
    assert_eq!(s.token_forms[0]["client_id"], DEFAULT_CLIENT_ID);
    assert!(!s.token_forms[0].contains_key("client_secret"));
    assert_eq!(
        s.api.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(),
        ["new", "new"]
    );
    assert_eq!(store.token().unwrap().refresh_token, "r2");
}

#[test]
fn a_network_failure_keeps_the_token() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state.lock().unwrap().token_replies.push((502, json!({})));
    let c = client(&f, &store);
    assert!(matches!(c.query("q", Value::Null), Err(Error::Other(_))));
    assert_eq!(store.token().unwrap().refresh_token, "r1");
}

#[test]
fn a_refused_refresh_signs_out() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state
        .lock()
        .unwrap()
        .token_replies
        .push((400, json!({"error": "invalid_grant"})));
    let signed_out = Arc::new(AtomicUsize::new(0));
    let mut c = client(&f, &store);
    let so = signed_out.clone();
    c.on_sign_out = Box::new(move || {
        so.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
    assert!(store.token().is_none());
    assert_eq!(signed_out.load(Ordering::SeqCst), 1);
}

#[test]
fn a_passing_token_error_keeps_the_sign_in() {
    for (status, code) in [
        (500, "server_error"),
        (503, "temporarily_unavailable"),
        (503, "invalid_grant"),
        (400, "invalid_request"),
    ] {
        let f = fake();
        let store = Shared::default();
        store.put(&token("old", "r1", 10));
        f.state
            .lock()
            .unwrap()
            .token_replies
            .push((status, json!({ "error": code })));
        let c = client(&f, &store);
        let err = c.query("q", Value::Null).unwrap_err();
        assert!(matches!(err, Error::Other(_)), "{status} {code}: {err:?}");
        assert_eq!(store.token().unwrap().refresh_token, "r1");
    }
}

#[test]
fn every_end_of_grant_signs_out() {
    for (status, code) in [(401, "invalid_client"), (400, "unauthorized_client")] {
        let f = fake();
        let store = Shared::default();
        store.put(&token("old", "r1", 10));
        f.state
            .lock()
            .unwrap()
            .token_replies
            .push((status, json!({ "error": code })));
        let c = client(&f, &store);
        assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
        assert!(store.token().is_none());
    }
}

#[test]
fn a_rate_limited_refresh_keeps_the_sign_in_and_waits() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state
        .lock()
        .unwrap()
        .token_replies
        .push((429, json!({"error": "rate_limited"})));
    let c = client(&f, &store);
    for _ in 0..2 {
        assert!(matches!(
            c.query("q", Value::Null),
            Err(Error::RateLimited(_))
        ));
    }
    assert_eq!(f.state.lock().unwrap().token_forms.len(), 1);
    assert_eq!(store.token().unwrap().refresh_token, "r1");
}

#[test]
fn a_token_another_instance_rotated_is_used() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    let c = client(&f, &store);
    assert!(c.connected());
    // The other app refreshes first.
    store.put(&token("theirs", "r2", 3600));
    c.query("q", Value::Null).unwrap();
    let s = f.state.lock().unwrap();
    assert!(s.token_forms.is_empty(), "spent r1 must not be used");
    assert_eq!(s.api[0].0, "theirs");
}

#[test]
fn a_refused_refresh_keeps_a_token_rotated_meanwhile() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    let st = store.clone();
    {
        let mut s = f.state.lock().unwrap();
        // While Relay's refresh is out, the other app rotates r1, so Buffer
        // refuses Relay's.
        s.on_token = Some(Box::new(move || st.put(&token("theirs", "r2", 3600))));
        s.token_replies
            .push((400, json!({"error": "invalid_grant"})));
    }
    let c = client(&f, &store);
    c.query("q", Value::Null).unwrap();
    assert_eq!(f.state.lock().unwrap().api[0].0, "theirs");
    assert_eq!(store.token().unwrap().refresh_token, "r2", "not signed out");
}

#[test]
fn signed_out_elsewhere_is_followed() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    let c = client(&f, &store);
    assert!(c.connected());
    store.delete().unwrap();
    assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
    assert!(f.state.lock().unwrap().token_forms.is_empty());
}

#[test]
fn revoked_access_disconnects() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state
        .lock()
        .unwrap()
        .api_replies
        .push((401, None, json!({})));
    let c = client(&f, &store);
    assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
    assert!(store.token().is_none());
}

#[test]
fn unauthorized_retries_with_a_replaced_token() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    let c = client(&f, &store);
    assert!(c.connected());
    store.put(&token("b", "r2", 3600));
    f.state
        .lock()
        .unwrap()
        .api_replies
        .extend([(401, None, json!({})), ok_data(json!({"ok": 1}))]);
    assert_eq!(c.query("q", Value::Null).unwrap(), json!({"ok": 1}));
    let s = f.state.lock().unwrap();
    assert_eq!(
        s.api.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(store.token().is_some());
}

#[test]
fn the_rate_limit_stops_requests_until_the_wait_is_over() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state
        .lock()
        .unwrap()
        .api_replies
        .push((429, Some(("Retry-After", "120".into())), json!({})));
    let c = client(&f, &store);
    let err = c.query("q", Value::Null).unwrap_err();
    assert!(matches!(err, Error::RateLimited(_)));
    assert!(
        err.to_string()
            .starts_with("Buffer's rate limit was reached; try again in 1"),
        "{err}"
    );
    assert!(c.rate_limit().is_some());
    assert!(matches!(
        c.query("q", Value::Null),
        Err(Error::RateLimited(_))
    ));
    assert_eq!(
        f.state.lock().unwrap().api.len(),
        1,
        "no request while waiting"
    );
    c.reset_rate_limit();
    c.query("q", Value::Null).unwrap();
}

#[test]
fn graphql_errors_surface() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.push((
        200,
        None,
        json!({"errors": [{"message": "Not allowed"}], "data": null}),
    ));
    let c = client(&f, &store);
    assert_eq!(
        c.query("q", Value::Null).unwrap_err().to_string(),
        "Buffer: Not allowed"
    );
}

#[test]
fn a_personal_key_is_never_the_sign_in() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state
        .lock()
        .unwrap()
        .api_replies
        .push((401, None, json!({})));
    let c = client(&f, &store);
    assert_eq!(c.query_with_key("pk", "q", Value::Null), Err(Error::BadKey));
    assert!(store.token().is_some(), "a refused key must not sign out");
    assert_eq!(f.state.lock().unwrap().api[0].0, "pk");
}

#[test]
fn refresh_uses_the_tokens_own_app() {
    let f = fake();
    let store = Shared::default();
    let mut t = token("a", "r", 10);
    t.client_id = "custom-app".into();
    store.put(&t);
    f.state.lock().unwrap().token_replies.push((
        200,
        json!({"access_token": "n", "refresh_token": "r2", "expires_in": 60}),
    ));
    let mut c = client(&f, &store);
    c.credentials = Box::new(|| ("custom-app".into(), "shh".into()));
    c.query("q", Value::Null).unwrap();
    let s = f.state.lock().unwrap();
    assert_eq!(s.token_forms[0]["client_id"], "custom-app");
    assert_eq!(s.token_forms[0]["client_secret"], "shh");
    assert_eq!(store.token().unwrap().client_id, "custom-app");
}

/// Plays the browser: follows the consent URL's redirect to the loopback.
fn browser(
    redirect_state: impl Fn(&str) -> String + Send + Sync + 'static,
    code: &'static str,
) -> impl Fn(&str) -> Result<(), String> {
    let redirect_state = Arc::new(redirect_state);
    move |consent: &str| {
        let u = url::Url::parse(consent).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["redirect_uri"], relay_buffer::client::REDIRECT_URI);
        let state = q["state"].clone();
        let port = state.split('.').next().unwrap().to_string();
        let rs = redirect_state.clone();
        std::thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build()
                .into();
            // Something else on this machine tries first with a wrong state.
            let _ = agent
                .get(&format!(
                    "http://127.0.0.1:{port}/oauth/callback?state=wrong&code=evil"
                ))
                .call();
            let st = rs(&state);
            let _ = agent
                .get(&format!(
                    "http://127.0.0.1:{port}/oauth/callback?state={st}&code={code}"
                ))
                .call();
        });
        Ok(())
    }
}

#[test]
fn connect_uses_pkce_and_ignores_a_wrong_state() {
    let f = fake();
    let store = Shared::default();
    f.state.lock().unwrap().token_replies.push((
        200,
        json!({"access_token": "a", "refresh_token": "r", "expires_in": 3600}),
    ));
    let c = client(&f, &store);
    c.connect(&browser(
        |s| url::form_urlencoded::byte_serialize(s.as_bytes()).collect(),
        "good",
    ))
    .unwrap();
    let s = f.state.lock().unwrap();
    assert_eq!(
        s.token_forms.len(),
        1,
        "the wrong state's code was never redeemed"
    );
    let form = &s.token_forms[0];
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "good");
    assert_eq!(form["code_verifier"].len(), 43);
    assert!(!form.contains_key("client_secret"));
    assert_eq!(store.token().unwrap().access_token, "a");
    assert_eq!(store.token().unwrap().client_id, DEFAULT_CLIENT_ID);
}

#[test]
fn connect_reports_a_refusal_and_honours_cancelling() {
    let f = fake();
    let store = Shared::default();
    let c = Arc::new(client(&f, &store));
    let refuse = |consent: &str| {
        let u = url::Url::parse(consent).unwrap();
        let state = u
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .to_string();
        let port = state.split('.').next().unwrap().to_string();
        std::thread::spawn(move || {
            let enc: String = url::form_urlencoded::byte_serialize(state.as_bytes()).collect();
            let _ = ureq::get(&format!(
                "http://127.0.0.1:{port}/oauth/callback?state={enc}&error=access_denied"
            ))
            .call();
        });
        Ok(())
    };
    assert_eq!(
        c.connect(&refuse).unwrap_err(),
        "Buffer refused the request (access_denied)"
    );

    let c2 = c.clone();
    let t = std::thread::spawn(move || c2.connect(&|_: &str| Ok(())));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        c.connect(&|_: &str| Ok(())).unwrap_err(),
        "a Buffer sign-in is already waiting in your browser"
    );
    c.cancel_sign_in();
    assert_eq!(
        t.join().unwrap().unwrap_err(),
        relay_buffer::oauth::ERR_APP_CHANGED
    );
    assert!(store.token().is_none());
}

#[test]
fn posts_and_channels() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"createPost": {"post": {"id": "p1"}}})),
        ok_data(json!({"createPost": {"message": "Channel paused"}})),
        ok_data(json!({"account": {"name": "N", "email": "e", "organizations": [{"id": "o1"}, {"id": "o2"}]}})),
        ok_data(json!({"channels": [{"id": "c1", "postingSchedule": null}]})),
        ok_data(json!({"channels": [{"id": "c2"}]})),
    ]);
    let c = client(&f, &store);
    let text = "Say \"hi\"\nand } { $x";
    assert_eq!(c.create_post("c1", text, &Timing::Draft).unwrap(), "p1");
    assert_eq!(
        c.create_post("c1", "x", &Timing::Queue)
            .unwrap_err()
            .to_string(),
        "Buffer: Channel paused"
    );
    assert_eq!(
        c.create_post("", "x", &Timing::Queue)
            .unwrap_err()
            .to_string(),
        "choose a channel"
    );
    assert_eq!(
        c.create_post("c", "  ", &Timing::Queue)
            .unwrap_err()
            .to_string(),
        "the post is empty"
    );
    let past = Timestamp::now() - SignedDuration::from_secs(60);
    assert_eq!(
        c.create_post("c", "x", &Timing::Schedule(past))
            .unwrap_err()
            .to_string(),
        "pick a time in the future"
    );
    let channels = c.channels().unwrap();
    assert_eq!(
        channels
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["c1", "c2"]
    );
    assert_eq!(channels[0]["postingSchedule"], json!([]));

    let s = f.state.lock().unwrap();
    let q = s.api[0].1["query"].as_str().unwrap();
    // The text goes in quoted: it can't end the string or the input.
    assert!(q.contains(r#"text: "Say \"hi\"\nand } { $x", channelId: "c1", schedulingType: automatic, mode: addToQueue, saveToDraft: true"#), "{q}");
    assert_eq!(s.api[3].1["variables"]["org"], "o1");
    assert_eq!(s.api[4].1["variables"]["org"], "o2");
}
