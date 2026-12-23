// Connects to Discord's real gateway over TLS and reads its Hello: the
// TLS stack works in this build. Needs the network, so it's ignored.

#[test]
#[ignore]
fn the_gateway_says_hello() {
    let (mut ws, _) = tungstenite::connect(relay_discord::gateway::GATEWAY).expect("connect");
    let m = ws.read().expect("read");
    let v: serde_json::Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
    assert_eq!(v["op"], 10, "{v}");
    let _ = ws.close(None);
}
