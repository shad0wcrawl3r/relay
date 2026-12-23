//! The Discord Gateway, as a state machine (`Session`) fed with frames and
//! ticks, so it's testable without a socket; `run` drives it over a real
//! WebSocket. No intents: Relay only needs interactions, which every
//! connected app gets.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const GATEWAY: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

/// What the session wants done.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Send(Value),
    /// Ready: connected as this bot user.
    Ready { user: String },
    Interaction(Value),
    /// Start over: resume if `resume`, else a fresh identify.
    Reconnect { resume: bool },
    /// The token was refused (4004) or the app can't connect (4010-4014):
    /// trying again won't help.
    Fatal(String),
}

#[derive(Debug, Default)]
pub struct Session {
    pub token: String,
    pub interval: Option<Duration>,
    pub next_beat: Option<Instant>,
    pub acked: bool,
    pub seq: Option<u64>,
    pub session_id: Option<String>,
    pub resume_url: Option<String>,
}

impl Session {
    pub fn new(token: String) -> Session {
        Session { token, acked: true, ..Default::default() }
    }

    fn identify(&self) -> Value {
        json!({"op": 2, "d": {"token": self.token, "intents": 0,
            "properties": {"os": std::env::consts::OS, "browser": "relay", "device": "relay"}}})
    }

    /// The URL to connect to: the resume URL when resuming.
    pub fn url(&self, resume: bool) -> String {
        match (&self.resume_url, resume) {
            (Some(u), true) => format!("{}/?v=10&encoding=json", u.trim_end_matches('/')),
            _ => GATEWAY.into(),
        }
    }

    /// A frame from Discord.
    pub fn on_frame(&mut self, f: &Value, now: Instant, resuming: bool) -> Vec<Action> {
        if let Some(s) = f["s"].as_u64() {
            self.seq = Some(s);
        }
        match f["op"].as_u64() {
            // Hello: start beating, then identify or resume.
            Some(10) => {
                let ms = f["d"]["heartbeat_interval"].as_u64().unwrap_or(41_250);
                self.interval = Some(Duration::from_millis(ms));
                // The first beat comes after a jittered wait; half is fine.
                self.next_beat = Some(now + Duration::from_millis(ms / 2));
                self.acked = true;
                let hello = if resuming && self.session_id.is_some() {
                    json!({"op": 6, "d": {"token": self.token, "session_id": self.session_id, "seq": self.seq}})
                } else {
                    self.identify()
                };
                vec![Action::Send(hello)]
            }
            Some(11) => {
                self.acked = true;
                vec![]
            }
            // Discord asks for a beat now.
            Some(1) => vec![Action::Send(json!({"op": 1, "d": self.seq}))],
            Some(7) => vec![Action::Reconnect { resume: true }],
            Some(9) => {
                let resumable = f["d"] == true;
                if !resumable {
                    self.session_id = None;
                    self.seq = None;
                }
                vec![Action::Reconnect { resume: resumable }]
            }
            Some(0) => match f["t"].as_str() {
                Some("READY") => {
                    self.session_id = f["d"]["session_id"].as_str().map(str::to_string);
                    self.resume_url = f["d"]["resume_gateway_url"].as_str().map(str::to_string);
                    vec![Action::Ready { user: f["d"]["user"]["username"].as_str().unwrap_or("").to_string() }]
                }
                Some("INTERACTION_CREATE") => vec![Action::Interaction(f["d"].clone())],
                _ => vec![],
            },
            _ => vec![],
        }
    }

    /// Time passing: a beat when one is due; a zombie connection (no ack
    /// since the last beat) starts over.
    pub fn on_tick(&mut self, now: Instant) -> Vec<Action> {
        let (Some(at), Some(every)) = (self.next_beat, self.interval) else { return vec![] };
        if now < at {
            return vec![];
        }
        if !self.acked {
            return vec![Action::Reconnect { resume: true }];
        }
        self.acked = false;
        self.next_beat = Some(now + every);
        vec![Action::Send(json!({"op": 1, "d": self.seq}))]
    }

    /// A close code from Discord.
    pub fn on_close(&mut self, code: u16) -> Action {
        match code {
            4004 => Action::Fatal("Discord refused the bot token".into()),
            4010..=4014 => Action::Fatal(format!("Discord refused the connection ({code})")),
            // Bad sequence or session timed out: identify afresh.
            4007 | 4009 => {
                self.session_id = None;
                self.seq = None;
                Action::Reconnect { resume: false }
            }
            _ => Action::Reconnect { resume: true },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_identifies_then_beats() {
        let mut s = Session::new("tok".into());
        let t0 = Instant::now();
        let a = s.on_frame(&json!({"op": 10, "d": {"heartbeat_interval": 1000}}), t0, false);
        let Action::Send(id) = &a[0] else { panic!() };
        assert_eq!((id["op"].as_u64(), id["d"]["intents"].as_u64(), id["d"]["token"].as_str()), (Some(2), Some(0), Some("tok")));
        assert!(s.on_tick(t0 + Duration::from_millis(100)).is_empty());
        let beat = s.on_tick(t0 + Duration::from_millis(600));
        assert_eq!(beat, vec![Action::Send(json!({"op": 1, "d": null}))]);
        // No ack by the next beat: a zombie, so reconnect.
        assert_eq!(s.on_tick(t0 + Duration::from_millis(1700)), vec![Action::Reconnect { resume: true }]);
    }

    #[test]
    fn ready_and_interactions() {
        let mut s = Session::new("tok".into());
        let now = Instant::now();
        let r = s.on_frame(&json!({"op": 0, "s": 1, "t": "READY", "d": {"session_id": "abc", "resume_gateway_url": "wss://r.discord.gg", "user": {"username": "relaybot"}}}), now, false);
        assert_eq!(r, vec![Action::Ready { user: "relaybot".into() }]);
        assert_eq!((s.seq, s.session_id.as_deref()), (Some(1), Some("abc")));
        assert_eq!(s.url(true), "wss://r.discord.gg/?v=10&encoding=json");
        let i = s.on_frame(&json!({"op": 0, "s": 2, "t": "INTERACTION_CREATE", "d": {"id": "9"}}), now, false);
        assert_eq!(i, vec![Action::Interaction(json!({"id": "9"}))]);
        // A later hello while resuming sends a resume with the sequence.
        let a = s.on_frame(&json!({"op": 10, "d": {"heartbeat_interval": 1000}}), now, true);
        let Action::Send(res) = &a[0] else { panic!() };
        assert_eq!((res["op"].as_u64(), res["d"]["seq"].as_u64(), res["d"]["session_id"].as_str()), (Some(6), Some(2), Some("abc")));
    }

    #[test]
    fn reconnects_and_closes() {
        let mut s = Session::new("t".into());
        s.session_id = Some("x".into());
        assert_eq!(s.on_frame(&json!({"op": 7}), Instant::now(), false), vec![Action::Reconnect { resume: true }]);
        assert_eq!(s.on_frame(&json!({"op": 9, "d": false}), Instant::now(), false), vec![Action::Reconnect { resume: false }]);
        assert!(s.session_id.is_none());
        assert!(matches!(s.on_close(4004), Action::Fatal(m) if m.contains("token")));
        assert_eq!(s.on_close(4009), Action::Reconnect { resume: false });
        assert_eq!(s.on_close(1006), Action::Reconnect { resume: true });
    }
}
