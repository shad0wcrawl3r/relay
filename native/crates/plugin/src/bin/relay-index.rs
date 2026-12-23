//! relay-index: the plugin index's checks, for the relay-extensions repo's
//! CI (design/plugins.md §6, §8.6). Signing isn't here: CI signs the index
//! it builds with minisign and the index key from its secrets.
//!
//!   relay-index check <entries> [--previous index.json]
//!       Every entry is valid, and no published version changed (DI-4).
//!   relay-index urls <entries>
//!       "<sha256>  <url>" per download, for CI to fetch and compare.
//!   relay-index build <entries> [--previous index.json] [--generated <time>]
//!       The next index.json on stdout: entries sorted, seq one higher.
//!   relay-index handshake <binary> <manifest.json>
//!       Starts the plugin against a stand-in Relay and checks it answers
//!       the handshake (DI-5), then stops it.
//!
//! Entries live as `<entries>/<plugin id>/<version>.json`, each one index
//! entry: {manifest, downloads, closed_source, source}.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use relay_plugin::index::{Entry, Index};
use relay_plugin::manifest::Manifest;
use relay_plugin::process::{Core, Plugin, RunDir};
use serde_json::Value;

const PLATFORMS: [&str; 5] = ["darwin/arm64", "darwin/amd64", "linux/amd64", "linux/arm64", "windows/amd64"];

/// Entries are checked as any Relay would see them; min_relay is the
/// app's business at install time.
const ANY_RELAY: &str = "65535.0.0";

fn usage() -> ExitCode {
    eprintln!("usage: relay-index check|urls|build <entries> [--previous index.json] [--generated <time>]\n       relay-index handshake <binary> <manifest.json>");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let result = match args.first().map(String::as_str) {
        Some("check") if args.len() >= 2 => load(&args[1]).and_then(|entries| {
            let previous = flag("--previous").map(|p| read_index(&p)).transpose()?;
            check(&entries, previous.as_ref())?;
            eprintln!("{} entries ok", entries.len());
            Ok(())
        }),
        Some("urls") if args.len() >= 2 => load(&args[1]).map(|entries| {
            for (_, e) in entries {
                for d in e.downloads.values() {
                    println!("{}  {}", d.sha256, d.url);
                }
            }
        }),
        Some("build") if args.len() >= 2 => load(&args[1]).and_then(|entries| {
            let previous = flag("--previous").map(|p| read_index(&p)).transpose()?;
            check(&entries, previous.as_ref())?;
            let index = Index {
                seq: previous.map_or(1, |p| p.seq + 1),
                generated: flag("--generated").unwrap_or_default(),
                plugins: entries.into_values().collect(),
            };
            println!("{}", serde_json::to_string_pretty(&index).map_err(|e| e.to_string())?);
            Ok(())
        }),
        Some("handshake") if args.len() >= 3 => handshake(Path::new(&args[1]), &args[2]),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("relay-index: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read_index(path: &str) -> Result<Index, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

/// Reads every `<id>/<version>.json`, keyed by (id, version).
fn load(dir: &str) -> Result<BTreeMap<(String, String), Entry>, String> {
    let mut out = BTreeMap::new();
    let mut errors = vec![];
    let ids = std::fs::read_dir(dir).map_err(|e| format!("{dir}: {e}"))?;
    let mut files: Vec<PathBuf> = vec![];
    for id in ids.flatten().filter(|d| d.path().is_dir()) {
        for f in std::fs::read_dir(id.path()).map_err(|e| e.to_string())?.flatten() {
            if f.path().extension().is_some_and(|x| x == "json") {
                files.push(f.path());
            }
        }
    }
    files.sort();
    for f in files {
        let name = f.display().to_string();
        let parsed = std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Entry>(&t).map_err(|e| e.to_string()));
        match parsed {
            Err(e) => errors.push(format!("{name}: {e}")),
            Ok(e) => {
                let id = f.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let version = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                if e.manifest.id != id || e.manifest.version != version {
                    errors.push(format!("{name}: must be at {}/{}.json", e.manifest.id, e.manifest.version));
                    continue;
                }
                out.insert((id, version), e);
            }
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(errors.join("\n")) }
}

fn check_entry(e: &Entry) -> Result<(), String> {
    let m = &e.manifest;
    m.validate(false, ANY_RELAY)?;
    if m.id.starts_with("relay.") && m.publisher != "Relay" {
        return Err("relay.* ids are Relay's own".into());
    }
    if e.downloads.is_empty() {
        return Err("no downloads".into());
    }
    for p in e.downloads.keys() {
        if !PLATFORMS.contains(&p.as_str()) {
            return Err(format!("unknown platform {p:?} (one of {})", PLATFORMS.join(", ")));
        }
        // The same checks the app makes before installing.
        relay_plugin::index::check(e, ANY_RELAY, p)?;
    }
    if !e.closed_source && e.source.is_empty() {
        return Err("open source entries give their source; closed ones say closed_source".into());
    }
    Ok(())
}

/// Every entry valid; every version the previous index published is
/// still here, unchanged.
fn check(entries: &BTreeMap<(String, String), Entry>, previous: Option<&Index>) -> Result<(), String> {
    let mut errors: Vec<String> = entries.iter().filter_map(|((id, v), e)| check_entry(e).err().map(|err| format!("{id} {v}: {err}"))).collect();
    if let Some(prev) = previous {
        for old in &prev.plugins {
            let key = (old.manifest.id.clone(), old.manifest.version.clone());
            match entries.get(&key) {
                None => errors.push(format!("{} {}: published, so it can't be removed", key.0, key.1)),
                Some(now) if now != old => errors.push(format!("{} {}: published versions can't change; add a new version", key.0, key.1)),
                Some(_) => {}
            }
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

/// A Relay that refuses everything but logs, for the handshake.
struct Stub;

impl Core for Stub {
    fn vault_get(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn vault_put(&self, _: &str, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn vault_delete(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn secret_get(&self, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn secret_set(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn ai_complete(&self, _: &str, _: &str, _: &str, _: &[String]) -> Result<String, String> {
        Err("no AI in the handshake check".into())
    }
    fn log(&self, _: &str, level: &str, message: &str) {
        eprintln!("plugin log [{level}] {message}");
    }
    fn notify(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn handshake(exec: &Path, manifest_path: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(manifest_path).map_err(|e| format!("{manifest_path}: {e}"))?;
    // An index entry or a bare manifest.
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let manifest: Manifest = serde_json::from_value(value.get("manifest").cloned().unwrap_or(value)).map_err(|e| e.to_string())?;
    manifest.validate(false, ANY_RELAY)?;
    let base = std::env::temp_dir().join(format!("relay-index-{}", std::process::id()));
    let run = RunDir::create(&base)?;
    let (plugin, _events) = Plugin::start(exec, &manifest, ANY_RELAY, &run, Arc::new(Stub))?;
    drop(plugin);
    let _ = std::fs::remove_dir_all(&base);
    eprintln!("{} {}: handshake ok", manifest.id, manifest.version);
    Ok(())
}
