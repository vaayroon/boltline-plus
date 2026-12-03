//! Regression probes from the T3 verification: a man in the middle must not
//! be able to make both pairing codes equal.
use std::net::{TcpListener, TcpStream};
use std::thread;

use flow::Error;
use flow::link::{Role, generate_keypair, handshake, pair_code, pairing_exchange};

/// M sits between B (who connects) and A (who waits) and runs a full link
/// with each. With the commit-reveal exchange, M fixes its value toward each
/// side before it learns that side's value, so the two codes only match by
/// chance (1 in a million; this test fails with that probability).
#[test]
fn man_in_the_middle_gets_different_codes_on_both_sides() {
    let (a, b, m) = (
        generate_keypair().unwrap(),
        generate_keypair().unwrap(),
        generate_keypair().unwrap(),
    );
    let la = TcpListener::bind("127.0.0.1:0").unwrap();
    let lm = TcpListener::bind("127.0.0.1:0").unwrap();
    let (aa, am) = (la.local_addr().unwrap(), lm.local_addr().unwrap());

    let at_a = thread::spawn(move || {
        let mut l = handshake(la.accept().unwrap().0, Role::Responder, &a, None).unwrap();
        pairing_exchange(&mut l, Role::Responder).unwrap()
    });
    let at_b = thread::spawn(move || {
        let mut l = handshake(TcpStream::connect(am).unwrap(), Role::Initiator, &b, None).unwrap();
        pairing_exchange(&mut l, Role::Initiator).unwrap()
    });
    let m2 = m.clone();
    let m_to_b = thread::spawn(move || {
        let mut l = handshake(lm.accept().unwrap().0, Role::Responder, &m2, None).unwrap();
        pairing_exchange(&mut l, Role::Responder).unwrap()
    });
    let mut l = handshake(TcpStream::connect(aa).unwrap(), Role::Initiator, &m, None).unwrap();
    let m_code_a = pairing_exchange(&mut l, Role::Initiator).unwrap();

    let (code_a, code_b) = (at_a.join().unwrap(), at_b.join().unwrap());
    assert_eq!(code_a, m_code_a);
    assert_eq!(code_b, m_to_b.join().unwrap());
    assert_ne!(
        code_a, code_b,
        "a man in the middle steered both codes to match"
    );
}

/// The code is no longer a function of the handshake alone: grinding the
/// handshake cannot fix it, because both random values enter it.
#[test]
fn code_is_not_fixed_by_the_handshake_hash() {
    let h = [9u8; 32];
    let codes: std::collections::HashSet<_> = (0u8..20)
        .map(|i| pair_code(&h, &[i; 32], &[0; 32]))
        .collect();
    assert!(codes.len() > 1);
}

#[test]
fn unhex_rejects_signs() {
    assert_eq!(flow::link::unhex("+a"), None);
}

#[test]
fn config_rejects_unknown_keys() {
    let dir = std::env::temp_dir().join(format!("boltline-probe-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("flow.toml"), "prot = 60000\n").unwrap();
    let r = flow::config::Config::load(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        matches!(r, Err(Error::Config(_))),
        "typo silently ignored: {r:?}"
    );
}

#[cfg(unix)]
#[test]
fn identity_file_with_loose_permissions_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("boltline-probe-id-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    flow::config::load_or_create_identity(&dir).unwrap();
    let p = dir.join("flow-key");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    let r = flow::config::load_or_create_identity(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(r, Err(Error::Config(_))));
}
