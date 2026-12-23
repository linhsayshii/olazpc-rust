//! The call's one UDP socket: choosing a relay server, finding a direct path to the peer, and
//! sorting what arrives.
//!
//! Ported from zalux-r `zalo-core/src/call/relay.rs` (GPL-3.0-only, see NOTICE.md). Different
//! here: no request to a public STUN server (the relay already tells our address), and a direct
//! address carries media only when the peer announced it or its media passed authentication.

use std::io::{ErrorKind, Result};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::packet::{self, FromPeer, FromRelay, Hello, HelloReply, Stream, StreamId};

/// How long one read waits, and how often an unanswered hello is repeated.
const READ_TIMEOUT: Duration = Duration::from_millis(200);
/// A direct path is in use while something came over it this recently.
const DIRECT_ALIVE: Duration = Duration::from_millis(2500);
const MAX_CANDIDATES: usize = 16;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An open stream on a relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relay {
    pub addr: SocketAddr,
    pub stream_id: StreamId,
    /// The id the stream was opened with.
    pub own_id: u32,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RelayError {
    #[error("the relay refused the call (code {0})")]
    Refused(i32),
    #[error("no relay answered")]
    NoAnswer,
}

#[derive(Default)]
struct Direct {
    /// What the peer announced, and whether each has answered.
    candidates: Vec<(SocketAddr, bool)>,
    path: Option<SocketAddr>,
    /// Last packet over `path` that shows the peer hears us too.
    heard: Option<Instant>,
    round: u16,
}

pub struct Link {
    socket: UdpSocket,
    call_id: u32,
    /// 0 for the caller, 1 for the callee.
    side: u8,
    /// `None` when no relay took the call and only a direct path is left.
    pub relay: Option<Relay>,
    /// Where RTCP goes when not to the relay's own address (group calls).
    pub rtcp: Option<SocketAddr>,
    /// This machine's address as the relay sees it.
    pub public: Option<SocketAddr>,
    direct: Mutex<Direct>,
    forward_seq: AtomicU32,
    /// One bit for each kind already logged: messages of the peer, and what we do not know.
    forwards_logged: AtomicU32,
    unknown_logged: AtomicU32,
    /// Packets that came from the peer, for noticing a dead call.
    heard_from_peer: AtomicU64,
}

/// One packet, sorted.
#[derive(Debug, PartialEq, Eq)]
pub enum Incoming<'a> {
    /// SRTP, with the sender when it did not come through the relay.
    Media(&'a [u8], Option<SocketAddr>),
    Rtcp {
        video: bool,
        data: &'a [u8],
    },
    PeerCamera(bool),
    PeerEnded,
    /// Nothing for the caller: a timeout, or something the link answered by itself.
    Nothing,
}

/// Whether `kind` was not in `seen` yet. Everything from 31 on counts as one.
fn is_first(seen: &AtomicU32, kind: u8) -> bool {
    let bit = 1u32 << kind.min(31);
    seen.fetch_or(bit, Ordering::Relaxed) & bit == 0
}

impl Link {
    pub fn new(call_id: u32, caller: bool) -> Result<Self> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.set_read_timeout(Some(READ_TIMEOUT))?;
        Ok(Self {
            socket,
            call_id,
            side: u8::from(!caller),
            relay: None,
            rtcp: None,
            public: None,
            direct: Mutex::default(),
            forward_seq: AtomicU32::new(1),
            forwards_logged: AtomicU32::new(0),
            unknown_logged: AtomicU32::new(0),
            heard_from_peer: AtomicU64::new(0),
        })
    }

    /// This machine's address on the network that leads to `towards`.
    pub fn local_addr(&self, towards: SocketAddr) -> Result<SocketAddr> {
        let probe = UdpSocket::bind("0.0.0.0:0")?;
        probe.connect(towards)?;
        Ok(SocketAddr::new(
            probe.local_addr()?.ip(),
            self.socket.local_addr()?.port(),
        ))
    }

    /// Opens a stream on the first relay that takes one of `hellos`, all sent at once. The
    /// stream open before stays in use when none does. Blocks up to `timeout`.
    pub fn open(
        &mut self,
        relays: &[SocketAddr],
        hellos: &[Hello<'_>],
        timeout: Duration,
    ) -> std::result::Result<(), RelayError> {
        let packets: Vec<_> = hellos.iter().map(Hello::build).collect();
        let ids: Vec<_> = hellos.iter().map(|h| h.own_id).collect();
        self.open_with(relays, &packets, &ids, packet::parse_hello_reply, timeout)
    }

    /// [`Self::open`] with the hellos built: `ids` are what they open the stream with.
    pub fn open_with(
        &mut self,
        relays: &[SocketAddr],
        hellos: &[Vec<u8>],
        ids: &[u32],
        parse: fn(&[u8]) -> Option<HelloReply>,
        timeout: Duration,
    ) -> std::result::Result<(), RelayError> {
        let deadline = Instant::now() + timeout;
        let mut refused = None;
        let mut buf = [0; 2048];
        for round in 0.. {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            for (i, relay) in (0..).zip(relays) {
                self.send(&packet::probe(round + 0x14 * i, 551 + round), *relay);
                for p in hellos {
                    self.send(p, *relay);
                }
            }
            let next_round = deadline.min(now + READ_TIMEOUT);
            while Instant::now() < next_round {
                let Some((len, from)) = self.read(&mut buf) else {
                    continue;
                };
                if !relays.contains(&from) {
                    continue;
                }
                match parse(&buf[..len]) {
                    Some(HelloReply::Accepted {
                        own_id,
                        stream_id,
                        public,
                    }) if ids.contains(&own_id) => {
                        self.relay = Some(Relay {
                            addr: from,
                            stream_id,
                            own_id,
                        });
                        self.public = public.or(self.public);
                        return Ok(());
                    }
                    Some(HelloReply::Refused(code)) => refused = Some(code),
                    _ => {}
                }
            }
        }
        Err(refused.map_or(RelayError::NoAnswer, RelayError::Refused))
    }

    fn send(&self, packet: &[u8], to: SocketAddr) {
        // UDP: a packet that cannot be sent is a lost packet, and losses are handled anyway.
        if let Err(error) = self.socket.send_to(packet, to) {
            tracing::trace!(%error, "call packet not sent");
        }
    }

    fn read(&self, buf: &mut [u8]) -> Option<(usize, SocketAddr)> {
        match self.socket.recv_from(buf) {
            Ok(read) => Some(read),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => None,
            // A closed port of one relay shows up here as "connection refused"; the others go on.
            Err(_) => {
                std::thread::sleep(Duration::from_millis(5));
                None
            }
        }
    }

    // ------------------------------------------------------------ direct path

    /// Adds addresses the peer announced.
    pub fn add_candidates(&self, addrs: impl IntoIterator<Item = SocketAddr>) {
        let mut direct = lock(&self.direct);
        for addr in addrs {
            let usable = addr.port() != 0
                && addr.is_ipv4()
                && !addr.ip().is_unspecified()
                && !addr.ip().is_multicast()
                && addr.ip() != std::net::Ipv4Addr::BROADCAST;
            if usable
                && direct.candidates.len() < MAX_CANDIDATES
                && direct.candidates.iter().all(|(a, _)| *a != addr)
            {
                direct.candidates.push((addr, false));
            }
        }
    }

    pub fn has_candidates(&self) -> bool {
        !lock(&self.direct).candidates.is_empty()
    }

    /// Asks the candidates that have not answered yet. `false` when there are none.
    pub fn send_direct_hellos(&self) -> bool {
        let (round, waiting) = {
            let mut direct = lock(&self.direct);
            direct.round += 1;
            let waiting: Vec<_> = (0u8..)
                .zip(&direct.candidates)
                .filter(|(_, (_, answered))| !answered)
                .map(|(i, (addr, _))| (i, *addr))
                .collect();
            (direct.round, waiting)
        };
        for (i, addr) in &waiting {
            self.send(
                &packet::direct_hello(self.side, self.call_id, round, *i),
                *addr,
            );
        }
        !waiting.is_empty()
    }

    /// Tells the peer that media starts on the direct path (only the caller does).
    pub fn announce_direct(&self) -> bool {
        let Some(path) = lock(&self.direct).path else {
            return false;
        };
        if self.side == 0 {
            for _ in 0..3 {
                self.send(&packet::direct_announce(self.side, self.call_id), path);
            }
        }
        true
    }

    pub fn ping_direct(&self, elapsed: Duration) {
        if let Some(path) = lock(&self.direct).path {
            let ms = u16::try_from(elapsed.as_millis() % 10_000).unwrap_or_default();
            self.send(&packet::direct_ping(self.side, self.call_id, ms), path);
        }
    }

    fn is_known(&self, from: SocketAddr) -> bool {
        let direct = lock(&self.direct);
        direct.path == Some(from) || direct.candidates.iter().any(|(a, _)| *a == from)
    }

    /// Media from `from` passed authentication: the peer is there.
    pub fn trust_direct(&self, from: SocketAddr) {
        let mut direct = lock(&self.direct);
        direct.path = Some(from);
        direct.heard = Some(Instant::now());
    }

    /// The direct path works both ways right now.
    pub fn direct_alive(&self) -> bool {
        lock(&self.direct)
            .heard
            .is_some_and(|at| at.elapsed() < DIRECT_ALIVE)
    }

    // ------------------------------------------------------------ sending

    pub fn send_relay(&self, stream: Stream, body: &[u8]) {
        if let Some(relay) = self.relay {
            let to = match stream {
                Stream::Audio | Stream::Video => relay.addr,
                Stream::AudioRtcp | Stream::VideoRtcp => self.rtcp.unwrap_or(relay.addr),
            };
            self.send(&packet::wrap_relay(stream, relay.stream_id, body), to);
        }
    }

    pub fn send_direct(&self, stream: Stream, body: &[u8]) {
        if let Some(path) = lock(&self.direct).path {
            self.send(
                &packet::wrap_direct(self.side, self.call_id, stream, body),
                path,
            );
        }
    }

    pub fn register(&self, session: &str) {
        if let Some(r) = self.relay {
            self.send(&packet::register(r.own_id, r.stream_id, session), r.addr);
        }
    }

    pub fn keepalive(&self, elapsed: Duration) {
        if let Some(r) = self.relay {
            let ms = u32::try_from(elapsed.as_millis()).unwrap_or_default();
            for _ in 0..3 {
                self.send(&packet::keepalive(ms), r.addr);
            }
        }
    }

    /// Sends a packet built for the open stream to the relay.
    pub fn send_built(&self, build: impl Fn(&Relay) -> Vec<u8>) {
        if let Some(relay) = &self.relay {
            self.send(&build(relay), relay.addr);
        }
    }

    pub fn next_forward_seq(&self) -> u32 {
        self.forward_seq.fetch_add(1, Ordering::Relaxed)
    }

    pub fn forward(&self, kind: u8, body: &[u8], copies: usize) {
        if let Some(r) = self.relay {
            let seq = self.next_forward_seq();
            let packet = packet::forward(r.own_id, r.stream_id, seq, kind, body);
            for _ in 0..copies {
                self.send(&packet, r.addr);
            }
        }
    }

    pub fn forward_camera(&self, on: bool) {
        let kind = if on {
            packet::FORWARD_CAMERA_ON
        } else {
            packet::FORWARD_CAMERA_OFF
        };
        self.forward(kind, &packet::FORWARD_CAMERA_BODY, 2);
    }

    /// Logs the first message of each kind; the numbers only where they are known to be a state.
    fn log_forward(&self, kind: u8, body: &[u8]) {
        if is_first(&self.forwards_logged, kind) {
            let numbers = matches!(kind, 7..=10).then(|| &body[..body.len().min(32)]);
            tracing::info!(kind, len = body.len(), ?numbers, "call relay message");
        }
    }

    pub fn forward_status(&self, pictures: u32, audio_packets: u32) {
        self.forward(
            packet::FORWARD_STATUS,
            &packet::forward_status_body(pictures, audio_packets),
            1,
        );
    }

    /// Hangs up on the relay, which tells the peer.
    pub fn end(&self) {
        if let Some(r) = self.relay {
            let packet = packet::end_call(r.own_id, r.stream_id, self.call_id);
            for _ in 0..3 {
                self.send(&packet, r.addr);
            }
        }
    }

    // ------------------------------------------------------------ receiving

    pub fn heard_from_peer(&self) -> u64 {
        self.heard_from_peer.load(Ordering::Relaxed)
    }

    /// Reads one packet, waiting up to 200 ms.
    pub fn receive<'a>(&self, buf: &'a mut [u8]) -> Incoming<'a> {
        let Some((len, from)) = self.read(buf) else {
            return Incoming::Nothing;
        };
        let data = &buf[..len];
        if packet::is_direct(data) {
            return self.receive_direct(data, from);
        }
        let Some(relay) = self
            .relay
            .filter(|r| r.addr == from || self.rtcp == Some(from))
        else {
            return Incoming::Nothing;
        };
        let Some(parsed) = packet::parse_relay(data) else {
            // The command of a relay packet; anything else has its type in front.
            let kind = match data {
                [1 | 2, ..] => data.get(18),
                _ => data.first(),
            };
            if kind.is_some_and(|k| is_first(&self.unknown_logged, *k)) {
                // The start only: ids come after it.
                let start = data.get(1..5);
                tracing::info!(?kind, len, ?start, "call relay packet not known");
            }
            return Incoming::Nothing;
        };
        self.heard_from_peer.fetch_add(1, Ordering::Relaxed);
        match parsed {
            FromRelay::Media(srtp) => Incoming::Media(srtp, None),
            FromRelay::AudioRtcp(data) => Incoming::Rtcp { video: false, data },
            FromRelay::VideoRtcp(data) => Incoming::Rtcp { video: true, data },
            FromRelay::CallEnded(id) if id == 0 || id == self.call_id => Incoming::PeerEnded,
            FromRelay::CallEnded(_) => Incoming::Nothing,
            FromRelay::Forward { kind, seq, body } => {
                // The relay's receipt for a message of ours. Taken for the peer's, our own camera
                // looked like the peer's.
                if body == [0; 4] {
                    return Incoming::Nothing;
                }
                self.log_forward(kind, body);
                match kind {
                    packet::FORWARD_CAMERA_ON => return Incoming::PeerCamera(true),
                    packet::FORWARD_CAMERA_OFF | packet::FORWARD_CAMERA_PAUSED => {
                        return Incoming::PeerCamera(false);
                    }
                    _ => {}
                }
                if packet::FORWARD_PING.contains(&kind) {
                    let (id, stream) = (relay.own_id, relay.stream_id);
                    let pong = packet::forward(id, stream, seq, packet::FORWARD_PONG, body);
                    self.send(&pong, relay.addr);
                }
                Incoming::Nothing
            }
        }
    }

    fn receive_direct<'a>(&self, data: &'a [u8], from: SocketAddr) -> Incoming<'a> {
        let Some(parsed) = packet::parse_direct(data, self.side, self.call_id, from) else {
            return Incoming::Nothing;
        };
        let known = self.is_known(from);
        if known {
            self.heard_from_peer.fetch_add(1, Ordering::Relaxed);
        }
        match parsed {
            FromPeer::Media(srtp) => Incoming::Media(srtp, Some(from)),
            FromPeer::AudioRtcp(data) if known => Incoming::Rtcp { video: false, data },
            FromPeer::VideoRtcp(data) if known => Incoming::Rtcp { video: true, data },
            FromPeer::Control { reply, heard } => {
                // Answered even to a stranger: behind some routers the peer's packets come from
                // an address it could not announce.
                if let Some(reply) = reply {
                    self.send(&reply, from);
                }
                if known {
                    let mut direct = lock(&self.direct);
                    direct.path.get_or_insert(from);
                    if let Some(c) = direct.candidates.iter_mut().find(|(a, _)| *a == from) {
                        c.1 = true;
                    }
                    if heard && direct.path == Some(from) {
                        direct.heard = Some(Instant::now());
                    }
                }
                Incoming::Nothing
            }
            _ => Incoming::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::{self, RtpHeader};

    fn hello(own_id: u32, mode: u8) -> Hello<'static> {
        Hello {
            own_id,
            peer_id: 2,
            call_id: 77,
            session: "s",
            mode,
            role: 0x0b,
        }
    }

    fn relay_socket() -> (UdpSocket, SocketAddr) {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let addr = s.local_addr().unwrap();
        (s, addr)
    }

    fn accept_reply(own_id: u32) -> Vec<u8> {
        let mut p = vec![0u8; 33];
        p[..2].copy_from_slice(&[2, 0x7e]);
        p[10..14].copy_from_slice(&own_id.to_le_bytes());
        p[29..].copy_from_slice(&[9, 8, 7, 6]);
        p.extend_from_slice(&[14, 0]);
        p.extend_from_slice(b"192.0.2.1|4000");
        p
    }

    /// Reads until a packet starts with `head`.
    fn wait_for(s: &UdpSocket, head: &[u8]) -> (Vec<u8>, SocketAddr) {
        let mut buf = [0; 2048];
        loop {
            let (n, from) = s.recv_from(&mut buf).unwrap();
            if buf[..n].starts_with(head) {
                return (buf[..n].to_vec(), from);
            }
        }
    }

    #[test]
    fn opens_on_the_relay_that_accepts() {
        let (live, live_addr) = relay_socket();
        let (stranger, _) = relay_socket();
        // A port nobody listens on answers "connection refused".
        let dead_addr = relay_socket().1;
        let mut link = Link::new(77, true).unwrap();
        let handle = std::thread::spawn(move || {
            let (first, from) = wait_for(&live, &[1, 0x7e]);
            stranger.send_to(&accept_reply(1), from).unwrap();
            let mut refusal = accept_reply(1);
            refusal[21..25].copy_from_slice(&(-106i32).to_le_bytes());
            live.send_to(&refusal, from).unwrap();
            assert_eq!(first[20], 1, "voice first");
            // The second form of the hello is the one it takes.
            let (second, _) = wait_for(&live, &[1, 0x7e]);
            assert_eq!(second[20], 2);
            live.send_to(&accept_reply(5), from).unwrap();
        });
        link.open(
            &[dead_addr, live_addr],
            &[hello(1, 1), hello(5, 2)],
            Duration::from_secs(3),
        )
        .unwrap();
        handle.join().unwrap();
        assert_eq!(
            link.relay,
            Some(Relay {
                addr: live_addr,
                stream_id: [9, 8, 7, 6],
                own_id: 5
            })
        );
        assert_eq!(link.public, "192.0.2.1:4000".parse().ok());
    }

    #[test]
    fn a_failed_switch_keeps_the_open_stream() {
        let mut link = Link::new(77, true).unwrap();
        let before = Relay {
            addr: relay_socket().1,
            stream_id: [1; 4],
            own_id: 1,
        };
        link.relay = Some(before);
        let error = link
            .open(
                &[relay_socket().1],
                &[hello(1, 1)],
                Duration::from_millis(250),
            )
            .unwrap_err();
        assert_eq!(error, RelayError::NoAnswer);
        assert_eq!(link.relay, Some(before));
    }

    /// Two links on this machine that know each other's address.
    fn pair() -> (Link, Link, SocketAddr, SocketAddr) {
        let (a, b) = (Link::new(77, true).unwrap(), Link::new(77, false).unwrap());
        let addr = |l: &Link| {
            SocketAddr::new(
                std::net::Ipv4Addr::LOCALHOST.into(),
                l.socket.local_addr().unwrap().port(),
            )
        };
        let (a_addr, b_addr) = (addr(&a), addr(&b));
        (a, b, a_addr, b_addr)
    }

    fn media() -> Vec<u8> {
        let header = RtpHeader {
            payload_type: 112,
            marker: false,
            seq: 1,
            timestamp: 1,
            ssrc: 1,
        };
        rtp::build(header, 1, &[1, 2, 3])
    }

    #[test]
    fn finds_a_direct_path() {
        let (a, b, a_addr, b_addr) = pair();
        a.add_candidates([b_addr, b_addr, "0.0.0.0:5".parse().unwrap()]);
        b.add_candidates([a_addr]);
        assert!(!a.announce_direct(), "no path yet");
        assert!(a.send_direct_hellos());
        let mut buf = [0; 2048];
        // b gets the hello, a gets the report, b gets the confirmation.
        for link in [&b, &a, &b] {
            assert_eq!(link.receive(&mut buf), Incoming::Nothing);
        }
        assert!(a.direct_alive() && b.direct_alive());
        assert!(!a.send_direct_hellos(), "everyone answered");
        assert!(a.announce_direct());
        for _ in 0..3 {
            b.receive(&mut buf);
        }
        a.send_direct(Stream::Audio, &media());
        assert_eq!(b.receive(&mut buf), Incoming::Media(&media(), Some(a_addr)));
        b.ping_direct(Duration::from_millis(12));
        assert_eq!(a.receive(&mut buf), Incoming::Nothing, "answers the ping");
        assert_eq!(b.receive(&mut buf), Incoming::Nothing, "takes the answer");
        assert_eq!(b.heard_from_peer(), 7);
    }

    #[test]
    fn a_stranger_gets_no_media_and_cannot_steer_the_call() {
        let (a, stranger, a_addr, stranger_addr) = pair();
        let mut buf = [0; 2048];
        stranger.add_candidates([a_addr]);
        stranger.send_direct_hellos();
        assert_eq!(a.receive(&mut buf), Incoming::Nothing);
        assert_eq!(lock(&a.direct).path, None);
        lock(&stranger.direct).path = Some(a_addr);
        stranger.send_direct(Stream::VideoRtcp, &crate::rtcp::key_frame_request(1, 2));
        assert_eq!(a.receive(&mut buf), Incoming::Nothing);
        assert_eq!(a.heard_from_peer(), 0);
        // Its media is handed up to be checked against the key; only then it becomes the path.
        stranger.send_direct(Stream::Audio, &media());
        assert!(matches!(
            a.receive(&mut buf),
            Incoming::Media(_, Some(from)) if from == stranger_addr
        ));
        a.trust_direct(stranger_addr);
        assert!(a.direct_alive());
    }

    #[test]
    fn relay_messages() {
        let (relay, relay_addr) = relay_socket();
        let mut link = Link::new(77, true).unwrap();
        link.relay = Some(Relay {
            addr: relay_addr,
            stream_id: [1, 2, 3, 4],
            own_id: 1,
        });
        link.forward_camera(true);
        let (camera, link_addr) = wait_for(&relay, &[1, 1]);
        let mut buf = [0; 2048];
        relay.send_to(&camera, link_addr).unwrap();
        assert_eq!(link.receive(&mut buf), Incoming::PeerCamera(true));

        wait_for(&relay, &camera); // the second copy
        for kind in packet::FORWARD_PING {
            let ping = packet::forward(2, [1, 2, 3, 4], 40, kind, b"abc");
            relay.send_to(&ping, link_addr).unwrap();
            assert_eq!(link.receive(&mut buf), Incoming::Nothing);
            let (pong, _) = wait_for(&relay, &[1, 1]);
            assert_eq!((pong[6], pong[20]), (40, packet::FORWARD_PONG));
            assert_eq!(&pong[21..], b"abc");
        }

        for (id, expected) in [(78, Incoming::Nothing), (77, Incoming::PeerEnded)] {
            let mut end = packet::end_call(2, [1, 2, 3, 4], id);
            end[0] = 2;
            relay.send_to(&end, link_addr).unwrap();
            assert_eq!(link.receive(&mut buf), expected);
        }
        // Not from the chosen relay.
        let mut end = packet::end_call(2, [1, 2, 3, 4], 77);
        end[0] = 2;
        relay_socket().0.send_to(&end, link_addr).unwrap();
        assert_eq!(link.receive(&mut buf), Incoming::Nothing);
    }
}
