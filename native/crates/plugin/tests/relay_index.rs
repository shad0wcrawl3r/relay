//! relay-index, the relay-extensions CI's tool: checks, building the next
//! index, published versions staying fixed (DI-4) and the handshake (DI-5).

use std::path::{Path, PathBuf};
use std::process::Command;

fn tool() -> Command {
    Command::new(env!("CARGO_BIN_EXE_relay-index"))
}

fn echo() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_relay-plugin-echo"))
}

fn entries(dir: &Path, url: &str) -> PathBuf {
    let plugins = dir.join("plugins");
    std::fs::create_dir_all(plugins.join("acme.echo")).unwrap();
    let sha = relay_plugin::index::sha256_hex(&std::fs::read(echo()).unwrap());
    let entry = serde_json::json!({
        "manifest": {"id": "acme.echo", "name": "Echo", "publisher": "Acme", "version": "1.0.0", "min_relay": "0.1.0",
                     "exec": "echo", "services": ["Echo"], "permissions": ["logs"], "emits": ["echo:said"]},
        "downloads": {"darwin/arm64": {"url": url, "sha256": sha}},
        "source": "https://example.com/src"
    });
    std::fs::write(plugins.join("acme.echo/1.0.0.json"), entry.to_string()).unwrap();
    plugins
}

#[test]
fn checks_builds_and_keeps_published_versions_fixed() {
    let dir = std::env::temp_dir().join(format!("relay-index-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plugins = entries(&dir, "https://example.com/echo");
    assert!(tool().arg("check").arg(&plugins).status().unwrap().success());

    let out = tool().arg("build").arg(&plugins).output().unwrap();
    assert!(out.status.success());
    let index: relay_plugin::index::Index = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(index.seq, 1);
    let first = dir.join("index.json");
    std::fs::write(&first, &out.stdout).unwrap();
    let next = tool().arg("build").arg(&plugins).arg("--previous").arg(&first).output().unwrap();
    assert_eq!(serde_json::from_slice::<relay_plugin::index::Index>(&next.stdout).unwrap().seq, 2);

    // DI-4: a published version can't change.
    entries(&dir, "https://example.com/swapped");
    let changed = tool().arg("check").arg(&plugins).arg("--previous").arg(&first).output().unwrap();
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("published versions can't change"));

    // Not over https: refused, as the app would.
    entries(&dir, "http://example.com/echo");
    assert!(!tool().arg("check").arg(&plugins).status().unwrap().success());

    // DI-5: the binary answers the handshake; something else doesn't.
    let entry = plugins.join("acme.echo/1.0.0.json");
    assert!(tool().arg("handshake").arg(echo()).arg(&entry).status().unwrap().success());
    assert!(!tool().arg("handshake").arg("/usr/bin/true").arg(&entry).status().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}
