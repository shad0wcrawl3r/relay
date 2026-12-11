//! Startup timing for the spike. With RELAY_SPIKE_T0 set to the launch time
//! (Unix epoch, nanoseconds; e.g. `RELAY_SPIKE_T0=$(gdate +%s%N)`), prints
//! each milestone once to stderr, measured from the launch, so exec and
//! dynamic loading are counted too.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

fn t0() -> Option<u128> {
    static T0: OnceLock<Option<u128>> = OnceLock::new();
    *T0.get_or_init(|| std::env::var("RELAY_SPIKE_T0").ok()?.parse().ok())
}

pub fn mark(label: &'static str) {
    let Some(t0) = t0() else { return };
    static SEEN: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap();
    if !seen.get_or_insert_with(HashSet::new).insert(label) {
        return;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    eprintln!("timing {label}: {:.1} ms", (now.saturating_sub(t0)) as f64 / 1e6);
}
