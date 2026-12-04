//! Talking to the other computer over TCP: pairing, serving and ping.

use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::Error;
use crate::link::{Keypair, Link, Role, handshake, pairing_exchange, with_deadline};
use crate::message::{Message, PROTOCOL_VERSION, Route};

/// How long to wait for the other computer before giving up.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// What the other side of a pairing reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    /// Peer's public key.
    pub key: Vec<u8>,
    /// Code to compare on both screens.
    pub code: String,
    /// Address to reach the peer's daemon: its IP and listen port.
    pub address: SocketAddr,
}

/// Resolves `host`, `host:port`, an IPv4 or IPv6 address, or
/// `[ipv6]:port`; without a port, `port` is used. Port 0 is refused.
pub fn resolve(address: &str, port: u16) -> Result<SocketAddr, Error> {
    let bare = address.trim_start_matches('[').trim_end_matches(']');
    let found = if let Ok(addr) = address.parse::<SocketAddr>() {
        Some(addr)
    } else if let Ok(ip) = bare.parse::<IpAddr>() {
        Some(SocketAddr::new(ip, port))
    } else if address.contains(':') {
        address.to_socket_addrs()?.next()
    } else {
        (address, port).to_socket_addrs()?.next()
    };
    match found {
        Some(addr) if addr.port() == 0 => {
            Err(Error::Config(format!("{address}: port 0 is not valid")))
        }
        Some(addr) => Ok(addr),
        None => Err(Error::Config(format!("cannot resolve {address}"))),
    }
}

fn prepare(stream: &TcpStream) -> Result<(), Error> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_nodelay(true)?;
    Ok(())
}

/// What the other side said in its `Hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hello {
    pub listen_port: u16,
    pub receivers: Vec<String>,
    pub routes: Vec<Route>,
}

/// Both sides send `Hello` and read the other's.
pub(crate) fn exchange_hello(
    link: &mut Link<TcpStream>,
    listen_port: u16,
    receivers: Vec<String>,
    routes: Vec<Route>,
) -> Result<Hello, Error> {
    link.send(&Message::Hello {
        version: PROTOCOL_VERSION,
        listen_port,
        receivers,
        routes,
    })?;
    match link.recv()? {
        Message::Hello {
            version,
            listen_port,
            receivers,
            routes,
        } if version == PROTOCOL_VERSION => Ok(Hello {
            listen_port,
            receivers,
            routes,
        }),
        Message::Hello { version, .. } => Err(Error::Protocol(format!(
            "the other computer speaks version {version}, this one {PROTOCOL_VERSION}"
        ))),
        other => Err(Error::Protocol(format!("expected hello, got {other:?}"))),
    }
}

fn pairing(mut link: Link<TcpStream>, role: Role, listen_port: u16) -> Result<Pairing, Error> {
    let code = pairing_exchange(&mut link, role)?;
    let peer_port = exchange_hello(&mut link, listen_port, vec![], vec![])?.listen_port;
    let mut address = link.stream().peer_addr()?;
    address.set_port(peer_port);
    Ok(Pairing {
        key: link.remote_key.clone(),
        code,
        address,
    })
}

/// Waits for one pairing connection on `listener` (no key pinned yet).
pub fn pair_accept(
    listener: &TcpListener,
    keys: &Keypair,
    listen_port: u16,
) -> Result<Pairing, Error> {
    let (stream, _) = listener.accept()?;
    prepare(&stream)?;
    pairing(
        handshake(stream, Role::Responder, keys, None)?,
        Role::Responder,
        listen_port,
    )
}

/// Connects to `address` to pair (no key pinned yet).
pub fn pair_connect(
    address: SocketAddr,
    keys: &Keypair,
    listen_port: u16,
) -> Result<Pairing, Error> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    prepare(&stream)?;
    pairing(
        handshake(stream, Role::Initiator, keys, None)?,
        Role::Initiator,
        listen_port,
    )
}

/// Serves one connection from the pinned peer: answers its hello and
/// pings until it disconnects. Once the peer is authenticated, a closed,
/// reset or idle connection ends the session normally.
pub fn serve_one(
    stream: TcpStream,
    keys: &Keypair,
    pinned: &[u8],
    listen_port: u16,
) -> Result<(), Error> {
    prepare(&stream)?;
    let guard = stream.try_clone()?;
    let mut link = with_deadline(&guard, TIMEOUT, || {
        let mut link = handshake(stream, Role::Responder, keys, Some(pinned))?;
        exchange_hello(&mut link, listen_port, vec![], vec![])?;
        Ok(link)
    })?;
    loop {
        match link.recv() {
            Ok(Message::Ping) => link.send(&Message::Pong)?,
            Ok(other) => tracing::debug!(?other, "ignoring message"),
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
    }
}

/// Connects to the pinned peer at `address`, says hello and measures one
/// ping round trip.
pub fn ping(
    address: SocketAddr,
    keys: &Keypair,
    pinned: &[u8],
    listen_port: u16,
) -> Result<Duration, Error> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    prepare(&stream)?;
    let mut link = handshake(stream, Role::Initiator, keys, Some(pinned))?;
    exchange_hello(&mut link, listen_port, vec![], vec![])?;
    let start = Instant::now();
    link.send(&Message::Ping)?;
    match link.recv()? {
        Message::Pong => Ok(start.elapsed()),
        other => Err(Error::Protocol(format!("expected pong, got {other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::generate_keypair;
    use std::thread;

    #[test]
    fn pairing_gives_both_sides_the_same_code_and_reachable_addresses() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let b2 = b.clone();
        let server = thread::spawn(move || pair_accept(&listener, &b2, 1111));
        let at_a = pair_connect(addr, &a, 2222).unwrap();
        let at_b = server.join().unwrap().unwrap();

        assert_eq!(at_a.code, at_b.code);
        assert_eq!(at_a.key, b.public);
        assert_eq!(at_b.key, a.public);
        assert_eq!(at_a.address, "127.0.0.1:1111".parse().unwrap());
        assert_eq!(at_b.address, "127.0.0.1:2222".parse().unwrap());
    }

    #[test]
    fn ping_reaches_the_pinned_peer_and_strangers_are_refused() {
        let (a, b, stranger) = (
            generate_keypair().unwrap(),
            generate_keypair().unwrap(),
            generate_keypair().unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (b2, a_pub) = (b.clone(), a.public.clone());
        let server = thread::spawn(move || {
            let results: Vec<_> = (0..2)
                .map(|_| serve_one(listener.accept().unwrap().0, &b2, &a_pub, 1111))
                .collect();
            results
        });

        assert!(ping(addr, &a, &b.public, 2222).unwrap() < TIMEOUT);
        assert!(ping(addr, &stranger, &b.public, 2222).is_err());

        let results = server.join().unwrap();
        assert!(results[0].is_ok());
        assert!(matches!(results[1], Err(Error::UnknownPeer(_))));
    }

    #[test]
    fn hello_with_another_version_is_refused() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (b2, a_pub) = (b.clone(), a.public.clone());
        let server =
            thread::spawn(move || serve_one(listener.accept().unwrap().0, &b2, &a_pub, 1111));
        let mut link = handshake(
            TcpStream::connect(addr).unwrap(),
            Role::Initiator,
            &a,
            Some(&b.public),
        )
        .unwrap();
        link.send(&Message::Hello {
            version: PROTOCOL_VERSION + 1,
            listen_port: 2222,
            receivers: vec![],
            routes: vec![],
        })
        .unwrap();
        let result = server.join().unwrap();
        assert!(
            matches!(&result, Err(Error::Protocol(m)) if m.contains("version")),
            "{result:?}"
        );
    }

    /// A stranger trickling bytes cannot hold `serve_one` past the
    /// handshake deadline (verifier probe from T3).
    #[test]
    fn serve_one_is_bounded_in_time_against_a_slow_stranger() {
        let b = generate_keypair().unwrap();
        let pinned = generate_keypair().unwrap().public;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = thread::spawn(move || {
            let start = Instant::now();
            let r = serve_one(l.accept().unwrap().0, &b, &pinned, 1);
            (start.elapsed(), r)
        });
        let mut s = TcpStream::connect(addr).unwrap();
        use std::io::Write;
        s.write_all(&[0x00, 0x20]).unwrap();
        for _ in 0..4 {
            thread::sleep(Duration::from_secs(2));
            if s.write_all(&[0]).is_err() {
                break;
            }
        }
        let (took, r) = server.join().unwrap();
        assert!(r.is_err());
        // On Windows, shutting the socket down from the watchdog does not
        // wake a blocked read: it ends at the next byte or the read timeout,
        // so the bound there is twice the deadline (see docs/flow.md).
        let bound = if cfg!(windows) { 2 * TIMEOUT } else { TIMEOUT };
        assert!(took < bound + Duration::from_secs(1), "held for {took:?}");
    }

    #[test]
    fn resolves_with_and_without_port() {
        assert_eq!(
            resolve("127.0.0.1", 58710).unwrap(),
            "127.0.0.1:58710".parse().unwrap()
        );
        assert_eq!(
            resolve("127.0.0.1:9", 58710).unwrap(),
            "127.0.0.1:9".parse().unwrap()
        );
        assert_eq!(
            resolve("::1", 58710).unwrap(),
            "[::1]:58710".parse().unwrap()
        );
        assert_eq!(
            resolve("[::1]", 58710).unwrap(),
            "[::1]:58710".parse().unwrap()
        );
        assert_eq!(
            resolve("[::1]:9", 58710).unwrap(),
            "[::1]:9".parse().unwrap()
        );
        assert!(matches!(
            resolve("127.0.0.1:0", 58710),
            Err(Error::Config(_))
        ));
        assert!(matches!(resolve("127.0.0.1", 0), Err(Error::Config(_))));
    }
}
