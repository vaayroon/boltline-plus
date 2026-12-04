//! B1 recheck probes: the waiting side refuses a reveal that does not match
//! the commitment, including one bound to another handshake.
use std::net::{TcpListener, TcpStream};
use std::thread;

use flow::Error;
use flow::link::{Role, generate_keypair, handshake, hex, pair_commitment, pairing_exchange};
use flow::message::Message;

fn waiting_side_against(
    attack: impl FnOnce(&mut flow::link::Link<TcpStream>) + Send + 'static,
) -> Result<String, Error> {
    let (a, m) = (generate_keypair().unwrap(), generate_keypair().unwrap());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let mitm = thread::spawn(move || {
        let mut link =
            handshake(TcpStream::connect(addr).unwrap(), Role::Initiator, &m, None).unwrap();
        attack(&mut link);
    });
    let mut link = handshake(l.accept().unwrap().0, Role::Responder, &a, None).unwrap();
    let r = pairing_exchange(&mut link, Role::Responder);
    drop(link);
    mitm.join().unwrap();
    r
}

/// M commits, sees the waiting side's value, then reveals a different value
/// (as it would to steer the code): refused.
#[test]
fn reveal_chosen_after_seeing_the_nonce_is_refused() {
    let r = waiting_side_against(|link| {
        let h = link.handshake_hash.clone();
        link.send(&Message::PairCommit {
            digest: hex(&pair_commitment(&h, &[1; 32])),
        })
        .unwrap();
        let _ = link.recv().unwrap();
        let _ = link.send(&Message::PairReveal {
            nonce: hex(&[2; 32]),
        });
    });
    assert!(matches!(r, Err(Error::Protocol(_))), "{r:?}");
}

/// M replays a commitment made for another handshake hash: refused.
#[test]
fn commitment_for_another_handshake_is_refused() {
    let r = waiting_side_against(|link| {
        let other = [7u8; 32];
        link.send(&Message::PairCommit {
            digest: hex(&pair_commitment(&other, &[1; 32])),
        })
        .unwrap();
        let _ = link.recv().unwrap();
        let _ = link.send(&Message::PairReveal {
            nonce: hex(&[1; 32]),
        });
    });
    assert!(matches!(r, Err(Error::Protocol(_))), "{r:?}");
}

/// A short reveal is refused (length check on nonces).
#[test]
fn short_reveal_is_refused() {
    let r = waiting_side_against(|link| {
        let h = link.handshake_hash.clone();
        link.send(&Message::PairCommit {
            digest: hex(&pair_commitment(&h, &[])),
        })
        .unwrap();
        let _ = link.recv().unwrap();
        let _ = link.send(&Message::PairReveal {
            nonce: String::new(),
        });
    });
    assert!(matches!(r, Err(Error::Protocol(_))), "{r:?}");
}
