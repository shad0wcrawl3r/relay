//! The plugin index (design/plugins.md §6): a minisign-signed `index.json`
//! of reviewed plugins, each version fixed by the sha256 of its download.
//!
//! - [`verify`]: the signature over the exact bytes, then the JSON. A bad or
//!   missing signature is refused and the caller keeps the index it had
//!   (DI-1).
//! - [`accept`]: an index older than the newest one seen (a lower `seq`) is
//!   refused, so an old signed index can't be replayed to roll a plugin
//!   back (DI-7).
//! - [`check`]: what installing an entry needs: a Relay new enough (DI-3), a
//!   download for this platform over https, and a manifest an installed
//!   plugin may have.
//! - [`install`]: the downloaded bytes must match the index's sha256 (DI-2);
//!   nothing is kept otherwise. The plugin lands in its own folder, swapped
//!   in whole.
//! - [`verify_installed`]: before each launch, the binary must still match
//!   the hash recorded when it was installed.
//! - [`verify_manifest`]: its manifest must still be the one approved.
//!
//! No network here: the app fetches, this decides.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::manifest::{Manifest, parse_version};

/// The index's size limit; it lists manifests and links, nothing more.
pub const MAX_INDEX: usize = 4 << 20;
/// A plugin download's size limit.
pub const MAX_DOWNLOAD: u64 = 256 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Index {
    /// Goes up with every published index.
    pub seq: u64,
    #[serde(default)]
    pub generated: String,
    pub plugins: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub manifest: Manifest,
    /// Platform (`darwin/arm64`, …) → its download.
    pub downloads: BTreeMap<String, Download>,
    /// Built from source nobody else can read: labelled so.
    #[serde(default)]
    pub closed_source: bool,
    /// Where its source is, when it's open.
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub url: String,
    pub sha256: String,
}

/// What was installed, kept with the user's plugin state (in the vault),
/// so the binary and manifest can be checked before each launch.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    pub sha256: String,
    /// The manifest the user approved, from the signed index. None in
    /// records made before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<serde_json::Value>,
}

/// This machine's platform as the index names it.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    format!("{os}/{arch}")
}

/// Checks the signature over `bytes`, then reads them as an index.
pub fn verify(bytes: &[u8], signature: &str, public_key: &str) -> Result<Index, String> {
    if bytes.len() > MAX_INDEX {
        return Err("the plugin index is too large".into());
    }
    let key = minisign_verify::PublicKey::from_base64(public_key.trim()).map_err(|_| "the plugin index key in this build is invalid".to_string())?;
    let sig = minisign_verify::Signature::decode(signature).map_err(|_| "the plugin index's signature is missing or malformed".to_string())?;
    key.verify(bytes, &sig, false).map_err(|_| "the plugin index's signature doesn't match: it wasn't signed by Relay's key".to_string())?;
    serde_json::from_slice(bytes).map_err(|e| format!("the plugin index can't be read: {e}"))
}

/// Refuses an index older than the newest one seen.
pub fn accept(index: &Index, newest_seen: u64) -> Result<(), String> {
    if index.seq < newest_seen {
        return Err(format!("the plugin index is older than one already seen ({} < {newest_seen}); it may be replayed", index.seq));
    }
    Ok(())
}

fn hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Whether `entry` can be installed here, and its download for `platform`.
pub fn check<'a>(entry: &'a Entry, relay_version: &str, platform: &str) -> Result<&'a Download, String> {
    let m = &entry.manifest;
    if let (Some(min), Some(have)) = (parse_version(&m.min_relay), parse_version(relay_version))
        && min > have
    {
        return Err(format!("{} needs Relay {} or later. Update Relay first.", m.name, m.min_relay));
    }
    m.validate(false, relay_version)?;
    let exec = m.exec.as_deref().ok_or_else(|| format!("{} has nothing to run", m.id))?;
    if !Path::new(exec).components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("bad exec {exec:?}"));
    }
    let d = entry.downloads.get(platform).ok_or_else(|| format!("{} has no download for {platform}", m.name))?;
    if !d.url.starts_with("https://") {
        return Err(format!("{}'s download isn't over https", m.name));
    }
    if !hex_sha256(&d.sha256) {
        return Err(format!("{}'s download has no valid sha256", m.name));
    }
    Ok(d)
}

/// The sha256 of `bytes`, as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Installs `entry` from its downloaded `bytes` into `plugins/<id>`, after
/// checking them against the index's hash. Returns what to record.
pub fn install(entry: &Entry, bytes: &[u8], relay_version: &str, platform: &str, plugins: &Path) -> Result<Installed, String> {
    let d = check(entry, relay_version, platform)?;
    let got = sha256_hex(bytes);
    if got != d.sha256 {
        return Err(format!("{}'s download doesn't match the index (sha256 {got}); it wasn't installed", entry.manifest.name));
    }
    let m = &entry.manifest;
    let exec = m.exec.as_deref().unwrap_or_default();
    std::fs::create_dir_all(plugins).map_err(|e| e.to_string())?;
    let staging = plugins.join(format!(".{}.new", m.id));
    let _ = std::fs::remove_dir_all(&staging);
    let written = (|| -> std::io::Result<()> {
        let bin = staging.join(exec);
        std::fs::create_dir_all(bin.parent().unwrap_or(&staging))?;
        std::fs::write(&bin, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))?;
        }
        let manifest = serde_json::to_vec_pretty(m).map_err(std::io::Error::other)?;
        std::fs::write(staging.join("manifest.json"), manifest)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("couldn't write {}: {e}", m.name));
    }
    // Swap the folder in whole: the old version stays until the new one is
    // in place.
    let dest = plugins.join(&m.id);
    let old = plugins.join(format!(".{}.old", m.id));
    let _ = std::fs::remove_dir_all(&old);
    if dest.exists() {
        std::fs::rename(&dest, &old).map_err(|e| format!("couldn't replace {}: {e}", m.name))?;
    }
    if let Err(e) = std::fs::rename(&staging, &dest) {
        let _ = std::fs::rename(&old, &dest);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("couldn't install {}: {e}", m.name));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(Installed { version: m.version.clone(), sha256: got, manifest: serde_json::to_value(m).ok() })
}

/// Removes an installed plugin's folder.
pub fn uninstall(id: &str, plugins: &Path) -> Result<(), String> {
    if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
        return Err(format!("bad plugin id {id:?}"));
    }
    match std::fs::remove_dir_all(plugins.join(id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Checks an installed plugin's binary against what was recorded when it
/// was installed, before it runs.
pub fn verify_installed(exec: &Path, record: &Installed) -> Result<(), String> {
    let got = sha256_file(exec).map_err(|e| format!("can't read it: {e}"))?;
    if got != record.sha256 {
        return Err("its file changed since it was installed; reinstall it".into());
    }
    Ok(())
}

/// Checks the manifest loaded from disk against the approved one: it says
/// what the plugin may use and hear.
pub fn verify_manifest(m: &Manifest, record: &Installed) -> Result<(), String> {
    let Some(approved) = &record.manifest else { return Ok(()) };
    // Compared as manifests, so a field a later Relay adds doesn't matter.
    if serde_json::from_value::<Manifest>(approved.clone()).ok().as_ref() != Some(m) {
        return Err("its manifest changed since it was installed; remove it and install it again".into());
    }
    Ok(())
}

/// The index's entries newest version first per id, for listing.
pub fn latest(index: &Index) -> Vec<&Entry> {
    let mut by_id: BTreeMap<&str, &Entry> = BTreeMap::new();
    for e in &index.plugins {
        let newer = by_id.get(e.manifest.id.as_str()).is_none_or(|have| parse_version(&e.manifest.version) > parse_version(&have.manifest.version));
        if newer {
            by_id.insert(&e.manifest.id, e);
        }
    }
    by_id.into_values().collect()
}

/// Where an installed plugin's binary is.
pub fn exec_path(plugins: &Path, m: &Manifest) -> Option<PathBuf> {
    Some(plugins.join(&m.id).join(m.exec.as_deref()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Keys {
        pk: String,
        kp: minisign::KeyPair,
    }

    // A throwaway key, made per test: never a real one.
    fn keys() -> Keys {
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Keys { pk: kp.pk.to_base64(), kp }
    }

    fn sign(k: &Keys, bytes: &[u8]) -> String {
        minisign::sign(Some(&k.kp.pk), &k.kp.sk, std::io::Cursor::new(bytes), Some("relay index"), None).unwrap().into_string()
    }

    const BIN: &[u8] = b"#!/bin/sh\necho plugin\n";

    fn entry(min_relay: &str) -> Entry {
        let manifest = Manifest::parse(&format!(
            r#"{{"id":"acme.notes","name":"Notes","publisher":"Acme","version":"1.2.0","min_relay":"{min_relay}","exec":"bin/acme-notes","permissions":["vault"]}}"#
        ))
        .unwrap();
        let mut downloads = BTreeMap::new();
        downloads.insert("darwin/arm64".to_string(), Download { url: "https://example.com/acme-notes".into(), sha256: sha256_hex(BIN) });
        Entry { manifest, downloads, closed_source: false, source: String::new() }
    }

    fn index(seq: u64) -> Vec<u8> {
        serde_json::to_vec(&Index { seq, generated: String::new(), plugins: vec![entry("0.1.0")] }).unwrap()
    }

    #[test]
    fn a_signed_index_verifies() {
        let k = keys();
        let bytes = index(3);
        let i = verify(&bytes, &sign(&k, &bytes), &k.pk).unwrap();
        assert_eq!(i.seq, 3);
        assert_eq!(i.plugins[0].manifest.id, "acme.notes");
    }

    // DI-1
    #[test]
    fn a_bad_or_missing_signature_is_refused() {
        let k = keys();
        let bytes = index(3);
        let sig = sign(&k, &bytes);
        let mut changed = bytes.clone();
        changed[10] ^= 1;
        assert!(verify(&changed, &sig, &k.pk).unwrap_err().contains("doesn't match"));
        assert!(verify(&bytes, "", &k.pk).unwrap_err().contains("missing"));
        let other = keys();
        assert!(verify(&bytes, &sign(&other, &bytes), &k.pk).is_err(), "signed by another key");
        assert!(verify(&bytes, &sig, "not a key").unwrap_err().contains("key in this build"));
    }

    // DI-7
    #[test]
    fn an_older_index_is_refused() {
        let k = keys();
        let old = index(4);
        let i = verify(&old, &sign(&k, &old), &k.pk).unwrap();
        assert!(accept(&i, 5).unwrap_err().contains("older"));
        assert!(accept(&i, 4).is_ok(), "the same index again");
        assert!(accept(&i, 0).is_ok());
    }

    // DI-3
    #[test]
    fn a_plugin_for_a_newer_relay_is_refused() {
        let e = entry("9.0.0");
        assert_eq!(check(&e, "0.4.0", "darwin/arm64").unwrap_err(), "Notes needs Relay 9.0.0 or later. Update Relay first.");
        assert!(check(&entry("0.4.0"), "0.4.0", "darwin/arm64").is_ok());
    }

    #[test]
    fn checks_before_installing() {
        let e = entry("0.1.0");
        assert!(check(&e, "0.4.0", "linux/amd64").unwrap_err().contains("no download for linux/amd64"));
        let mut http = e.clone();
        http.downloads.get_mut("darwin/arm64").unwrap().url = "http://example.com/x".into();
        assert!(check(&http, "0.4.0", "darwin/arm64").unwrap_err().contains("https"));
        let mut no_hash = e.clone();
        no_hash.downloads.get_mut("darwin/arm64").unwrap().sha256 = "abc".into();
        assert!(check(&no_hash, "0.4.0", "darwin/arm64").unwrap_err().contains("sha256"));
        let mut grants = e.clone();
        grants.manifest.grants = vec!["posts_dir".into()];
        assert!(check(&grants, "0.4.0", "darwin/arm64").unwrap_err().contains("grants"));
        let mut no_exec = e;
        no_exec.manifest.exec = None;
        assert!(check(&no_exec, "0.4.0", "darwin/arm64").is_err());
    }

    // DI-2
    #[test]
    fn a_download_that_does_not_match_is_not_installed() {
        let dir = std::env::temp_dir().join(format!("relay-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let e = entry("0.1.0");
        let err = install(&e, b"something else", "0.4.0", "darwin/arm64", &dir).unwrap_err();
        assert!(err.contains("doesn't match the index"), "{err}");
        assert!(!dir.join("acme.notes").exists() && !dir.join(".acme.notes.new").exists(), "nothing kept");

        let rec = install(&e, BIN, "0.4.0", "darwin/arm64", &dir).unwrap();
        assert_eq!((rec.version.as_str(), rec.sha256.as_str()), ("1.2.0", sha256_hex(BIN).as_str()));
        let bin = exec_path(&dir, &e.manifest).unwrap();
        assert_eq!(std::fs::read(&bin).unwrap(), BIN);
        let m = Manifest::parse(&std::fs::read_to_string(dir.join("acme.notes/manifest.json")).unwrap()).unwrap();
        assert_eq!(m, e.manifest);
        // The approved manifest is recorded; an edited one is refused.
        assert!(verify_manifest(&m, &rec).is_ok());
        let mut edited = m.clone();
        edited.permissions.push(crate::manifest::Permission::LockedData);
        assert!(verify_manifest(&edited, &rec).unwrap_err().contains("manifest changed"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777, 0o755);
        }
        assert!(verify_installed(&bin, &rec).is_ok());

        // Changed on disk after installing: it doesn't run.
        std::fs::write(&bin, b"tampered").unwrap();
        assert!(verify_installed(&bin, &rec).unwrap_err().contains("changed"));

        // Reinstalling replaces the folder; uninstalling removes it.
        install(&e, BIN, "0.4.0", "darwin/arm64", &dir).unwrap();
        assert!(verify_installed(&bin, &rec).is_ok());
        uninstall("acme.notes", &dir).unwrap();
        assert!(!dir.join("acme.notes").exists());
        assert!(uninstall("../x", &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_newest_version_of_each_is_listed() {
        let mut older = entry("0.1.0");
        older.manifest.version = "1.0.0".into();
        let i = Index { seq: 1, generated: String::new(), plugins: vec![older, entry("0.1.0")] };
        let l = latest(&i);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].manifest.version, "1.2.0");
    }

    #[test]
    fn platform_names() {
        let p = platform();
        assert!(["darwin/arm64", "darwin/amd64", "linux/amd64", "linux/arm64", "windows/amd64"].contains(&p.as_str()), "{p}");
    }
}
