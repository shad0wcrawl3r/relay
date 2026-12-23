//! Relay's version comes from build/config.yml, as it does for the Wails
//! app and relay-core, so there's one place to change it when releasing.
//! Plugins' min_relay is compared with it.

fn main() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../build/config.yml");
    println!("cargo:rerun-if-changed={path}");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    // The `  version: "X.Y.Z"` under `info:` (the file's first one is the
    // config format's own `version: '3'`, at the top level).
    let version = text
        .lines()
        .filter(|l| l.starts_with(char::is_whitespace))
        .filter_map(|l| l.trim().strip_prefix("version:"))
        .map(|v| v.split('#').next().unwrap_or("").trim().trim_matches(['"', '\'']).to_string())
        .find(|v| !v.is_empty())
        .expect("build/config.yml has no info version");
    println!("cargo:rustc-env=RELAY_APP_VERSION={version}");
}
