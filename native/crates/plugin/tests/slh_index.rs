//! The index as minisign 2 signs it: SLH-DSA, a post-quantum signature.
//! The fixture was signed with a throwaway key made only for it.

use relay_plugin::index;

const INDEX: &[u8] = include_bytes!("fixtures/slh-index/index.json");
const SIG: &str = include_str!("fixtures/slh-index/index.json.minisig");
const KEY: &str = include_str!("fixtures/slh-index/throwaway.pub");

#[test]
fn a_post_quantum_signature_verifies() {
    let i = index::verify(INDEX, SIG, KEY).unwrap();
    assert_eq!(i.seq, 3);
}

#[test]
fn a_changed_index_fails_it() {
    let mut changed = INDEX.to_vec();
    let at = changed.iter().position(|&b| b == b'3').unwrap();
    changed[at] = b'9';
    assert!(index::verify(&changed, SIG, KEY).unwrap_err().contains("doesn't match"));
}

/// The published index, checked with the app's verifier and key. Needs the
/// network: `RELAY_LIVE_INDEX=<dir with index.json and index.json.minisig>
/// RELAY_LIVE_KEY=<public key> cargo test --test slh_index -- --ignored`.
#[test]
#[ignore]
fn the_published_index_verifies() {
    let dir = std::path::PathBuf::from(std::env::var("RELAY_LIVE_INDEX").expect("RELAY_LIVE_INDEX"));
    let key = std::env::var("RELAY_LIVE_KEY").expect("RELAY_LIVE_KEY");
    let bytes = std::fs::read(dir.join("index.json")).unwrap();
    let sig = std::fs::read_to_string(dir.join("index.json.minisig")).unwrap();
    let i = index::verify(&bytes, &sig, &key).unwrap();
    assert!(i.seq >= 1, "seq {}", i.seq);
    eprintln!("published index: seq {}, {} plugins", i.seq, i.plugins.len());
}
