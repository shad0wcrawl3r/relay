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
