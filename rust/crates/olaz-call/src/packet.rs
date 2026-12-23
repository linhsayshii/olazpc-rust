//! Zalo's own packets around the media: the relay server's protocol and the direct (P2P) one.
//!
//! - to the relay: `type(1) stream_id(4)` then SRTP or RTCP
//! - from the relay: `type(1)` then SRTP or RTCP (sometimes with the stream id too)
//! - direct, both ways: `7f 00 side(1) call_id(4) kind(1) 00` then SRTP or RTCP
//!
//! Numbers are little-endian. Ported from zalux-r `zalo-core/src/call/zrtc.rs`
//! (GPL-3.0-only, see NOTICE.md). The packets only a group call has are in `group/wire.rs`.

use std::net::SocketAddr;

use crate::rtp;

pub type StreamId = [u8; 4];

/// What a packet with a media prefix holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Audio,
    Video,
    AudioRtcp,
    VideoRtcp,
}

impl Stream {
    fn relay_type(self) -> u8 {
        match self {
            Self::Audio => 0x03,
            Self::AudioRtcp => 0x05,
            Self::Video => 0x0d,
            Self::VideoRtcp => 0x0f,
        }
    }

    fn direct_kind(self) -> u8 {
        match self {
            Self::Audio => 0x06,
            Self::AudioRtcp => 0x07,
            Self::Video => 0x08,
            Self::VideoRtcp => 0x09,
        }
    }
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub fn put_text(out: &mut Vec<u8>, text: &str) {
    // The session is 152 characters; the length field has 16 bits.
    let len = u16::try_from(text.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&text.as_bytes()[..usize::from(len)]);
}

// ---------------------------------------------------------------- relay

/// Opens a stream on the relay for one side of a call.
#[derive(Clone, Copy)]
pub struct Hello<'a> {
    /// Short id of the side that opens the stream, also the SSRC of its media.
    pub own_id: u32,
    pub peer_id: u32,
    pub call_id: u32,
    /// The server's session of this call; the relay refuses (-106) any other.
    pub session: &'a str,
    /// 1 voice, 2 video.
    pub mode: u8,
    /// `0x0b` for the caller, `0x0c` for the callee.
    pub role: u8,
}

impl Hello<'_> {
    pub fn build(&self) -> Vec<u8> {
        let mut out = vec![0x01, 0x7e, 0, 0, 0, 0, 0, 0, 0, 0];
        out.extend_from_slice(&self.own_id.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&[self.role, 0, self.mode]);
        out.extend_from_slice(&self.call_id.to_le_bytes());
        out.extend_from_slice(&self.peer_id.to_le_bytes());
        put_text(&mut out, self.session);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloReply {
    Accepted {
        /// The id the stream was opened with.
        own_id: u32,
        stream_id: StreamId,
        /// This machine's address as the relay sees it.
        public: Option<SocketAddr>,
    },
    Refused(i32),
}

/// Reads the relay's answer to [`Hello`] (`02 7e`, 25, 33 or 55 bytes).
pub fn parse_hello_reply(packet: &[u8]) -> Option<HelloReply> {
    if !packet.starts_with(&[0x02, 0x7e]) {
        return None;
    }
    let own_id = le32(packet, 10)?;
    let code = le32(packet, 21)?.cast_signed();
    if code != 0 {
        return Some(HelloReply::Refused(code));
    }
    let stream_id: StreamId = packet.get(29..33)?.try_into().ok()?;
    let public = le16(packet, 33)
        .and_then(|len| packet.get(35..35 + usize::from(len)))
        .and_then(|text| parse_addr(std::str::from_utf8(text).ok()?));
    Some(HelloReply::Accepted {
        own_id,
        stream_id,
        public,
    })
}

/// `ip|port` or `ip:port`.
pub fn parse_addr(text: &str) -> Option<SocketAddr> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    if let Some((ip, port)) = text.split_once('|') {
        return Some(SocketAddr::new(
            ip.trim().parse().ok()?,
            port.trim().parse().ok()?,
        ));
    }
    text.parse().ok()
}

fn echo(index: u32, text: &str) -> Vec<u8> {
    let mut out = vec![0x01, 0x01, 0, 0, 0, 0];
    out.extend_from_slice(&index.to_le_bytes());
    // Two constants of the official client.
    out.extend_from_slice(&0x003e_9765u32.to_le_bytes());
    out.extend_from_slice(&0x012f_833cu32.to_le_bytes());
    out.extend_from_slice(&[0x05, 0, 0]);
    put_text(&mut out, text);
    out
}

/// Echo request sent with [`Hello`] while a relay is being chosen.
pub fn probe(index: u32, counter: u32) -> Vec<u8> {
    echo(index, &format!("{:03}", counter % 1000))
}

/// Echo request that keeps the chosen relay's path open.
pub fn keepalive(elapsed_ms: u32) -> Vec<u8> {
    echo(0x4e1f, &elapsed_ms.to_string())
}

/// Head of a packet for the open stream.
pub fn command(magic: u8, seq: u32, own_id: u32, stream_id: StreamId, cmd: [u8; 3]) -> Vec<u8> {
    let mut out = vec![0x01, magic, 0, 0, 0, 0];
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&own_id.to_le_bytes());
    out.extend_from_slice(&stream_id);
    out.extend_from_slice(&cmd);
    out
}

/// Renews the stream on the relay.
pub fn register(own_id: u32, stream_id: StreamId, session: &str) -> Vec<u8> {
    let mut out = command(0x01, 0, own_id, stream_id, [2, 0, 1]);
    put_text(&mut out, session);
    out
}

/// Tells the relay, and through it the peer, that the call is over.
pub fn end_call(own_id: u32, stream_id: StreamId, call_id: u32) -> Vec<u8> {
    let mut out = command(0x7e, 0, own_id, stream_id, [3, 0, 0]);
    out.extend_from_slice(&call_id.to_le_bytes());
    out
}

pub const FORWARD_CAMERA_ON: u8 = 7;
pub const FORWARD_CAMERA_OFF: u8 = 8;
/// A third state in ZaloCall, probably the phone's app in the background.
pub const FORWARD_CAMERA_PAUSED: u8 = 9;
pub const FORWARD_STATUS: u8 = 10;
/// VNG's ZaloCall pings with 11, zalux-r knows 15.
pub const FORWARD_PING: [u8; 2] = [11, 15];
pub const FORWARD_PONG: u8 = 16;

/// A message the relay passes on to the peer.
pub fn forward(own_id: u32, stream_id: StreamId, seq: u32, kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = command(0x01, seq, own_id, stream_id, [0x20, 0, kind]);
    out.extend_from_slice(body);
    out
}

/// Body of the camera messages.
pub const FORWARD_CAMERA_BODY: [u8; 8] = [4, 0, 0, 0, 0, 0, 0, 0];

/// Body of the once-a-second status: how many pictures and audio packets of the peer arrived in
/// that second. Without it a phone reports a weak network and hangs up.
///
/// Its length, then as ZaloCall reads them: pictures, HEVC, network type, audio, unknown.
pub fn forward_status_body(pictures: u32, audio_packets: u32) -> Vec<u8> {
    [20, pictures, 1, 1, audio_packets, 0]
        .iter()
        .flat_map(|v: &u32| v.to_le_bytes())
        .collect()
}

pub fn wrap_relay(stream: Stream, stream_id: StreamId, body: &[u8]) -> Vec<u8> {
    [&[stream.relay_type()], &stream_id[..], body].concat()
}

/// One packet from the relay.
#[derive(Debug, PartialEq, Eq)]
pub enum FromRelay<'a> {
    /// SRTP, audio or video.
    Media(&'a [u8]),
    AudioRtcp(&'a [u8]),
    VideoRtcp(&'a [u8]),
    Forward {
        kind: u8,
        seq: u32,
        body: &'a [u8],
    },
    /// The peer hung up; 0 when the packet names no call.
    CallEnded(u32),
}

/// `rtcp` types 200 to 207, version 2.
fn is_rtcp(data: &[u8]) -> bool {
    data.len() >= 8 && data[0] >> 6 == 2 && (200..=207).contains(&data[1])
}

fn is_media(data: &[u8]) -> bool {
    rtp::parse_header(data)
        .is_some_and(|h| h.payload_type >= 96 || h.payload_type == rtp::PT_OPUS_GROUP)
        && data[0] & 0x2f == 0
        && (data[0] & 0x10 == 0 || data[12..14] == [0xbe, 0xde])
}

pub fn parse_relay(packet: &[u8]) -> Option<FromRelay<'_>> {
    let &[first, second, ..] = packet else {
        return None;
    };
    // The body starts after 1 byte, or after 5 when the relay left the stream id in.
    let body = |ok: fn(&[u8]) -> bool| {
        [1, 5]
            .into_iter()
            .filter_map(|at| packet.get(at..))
            .find(|b| ok(b))
    };
    match first {
        0x05 => return body(is_rtcp).map(FromRelay::AudioRtcp),
        0x0f => return body(is_rtcp).map(FromRelay::VideoRtcp),
        // 03 and 0d is what we send; the relay answers with 04 and 0e.
        0x03 | 0x04 | 0x0d | 0x0e => return body(is_media).map(FromRelay::Media),
        0x01 | 0x02 => {}
        _ => return None,
    }
    if second == 0x01 && packet.get(18..20) == Some(&[0x20, 0]) {
        return Some(FromRelay::Forward {
            kind: *packet.get(20)?,
            seq: le32(packet, 6)?,
            body: &packet[21..],
        });
    }
    if first == 0x02 && packet.len() >= 21 && le16(packet, 18) == Some(3) {
        return Some(FromRelay::CallEnded(le32(packet, 21).unwrap_or(0)));
    }
    None
}

// ---------------------------------------------------------------- direct

/// Prefix of every direct packet.
fn direct(side: u8, call_id: u32, kind: u8) -> Vec<u8> {
    let mut out = vec![0x7f, 0, side];
    out.extend_from_slice(&call_id.to_le_bytes());
    out.extend_from_slice(&[kind, 0]);
    out
}

pub fn wrap_direct(side: u8, call_id: u32, stream: Stream, body: &[u8]) -> Vec<u8> {
    let mut out = direct(side, call_id, stream.direct_kind());
    out.extend_from_slice(body);
    out
}

/// Asks the peer's address `index` of its list to answer.
pub fn direct_hello(side: u8, call_id: u32, round: u16, index: u8) -> Vec<u8> {
    let mut out = direct(side, call_id, 0x01);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&round.to_le_bytes());
    out.extend_from_slice(&[0, index]);
    out
}

/// The caller's note that its audio starts on this path.
pub fn direct_announce(side: u8, call_id: u32) -> Vec<u8> {
    let mut out = direct(side, call_id, 0x05);
    out.extend_from_slice(&[1, 0, 0, 0, 0]);
    out
}

pub fn direct_ping(side: u8, call_id: u32, elapsed_ms: u16) -> Vec<u8> {
    let text = elapsed_ms.to_string();
    let mut out = direct(side, call_id, 0x04);
    out.push(1);
    out.extend_from_slice(&elapsed_ms.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    put_text(&mut out, &text);
    // The length has 32 bits here.
    let at = out.len() - text.len();
    out.splice(at..at, [0, 0]);
    out.resize(32, 0);
    out
}

/// One direct packet from the peer.
#[derive(Debug, PartialEq, Eq)]
pub enum FromPeer<'a> {
    /// SRTP, audio or video.
    Media(&'a [u8]),
    AudioRtcp(&'a [u8]),
    VideoRtcp(&'a [u8]),
    /// Path set-up. The reply goes back to the sender.
    Control {
        reply: Option<Vec<u8>>,
        /// The packet shows that the peer hears us (a hello does not).
        heard: bool,
    },
}

pub fn is_direct(packet: &[u8]) -> bool {
    packet.starts_with(&[0x7f, 0])
}

/// Reads a direct packet of call `call_id` that came from `from`. `None` for any other call.
pub fn parse_direct<'a>(
    packet: &'a [u8],
    side: u8,
    call_id: u32,
    from: SocketAddr,
) -> Option<FromPeer<'a>> {
    if !is_direct(packet) || le32(packet, 3)? != call_id || packet.len() < 10 {
        return None;
    }
    let body = &packet[9..];
    let seen = || {
        let text = format!("{}|{}", from.ip(), from.port());
        let mut out = u32::try_from(text.len())
            .unwrap_or_default()
            .to_le_bytes()
            .to_vec();
        out.extend_from_slice(text.as_bytes());
        out
    };
    Some(match packet[7] {
        // Hello: say which of our addresses it reached, and the address it came from.
        0x01 if packet.len() >= 15 => {
            let mut out = direct(side, call_id, 0x02);
            out.extend_from_slice(&[0, 0, 0, 0, 0, packet[14]]);
            out.extend_from_slice(&seen());
            // A hello without an index keeps the phone looking; its report is marked.
            if packet[14] == 0xff {
                out.push(0xff);
            }
            FromPeer::Control {
                reply: Some(out),
                heard: false,
            }
        }
        // Answer to our hello: confirm it.
        0x02 if packet.len() >= 19 => {
            let mut out = direct(side, call_id, 0x03);
            out.extend_from_slice(&packet[9..15]);
            out.extend_from_slice(&seen());
            FromPeer::Control {
                reply: Some(out),
                heard: true,
            }
        }
        0x04 if packet[9] == 1 => {
            let mut out = packet.to_vec();
            out[2] = side;
            out[9] = 2;
            FromPeer::Control {
                reply: Some(out),
                heard: true,
            }
        }
        0x06 | 0x08 if is_media(body) => FromPeer::Media(body),
        0x07 if is_rtcp(body) => FromPeer::AudioRtcp(body),
        0x09 if is_rtcp(body) => FromPeer::VideoRtcp(body),
        kind @ 0x01..=0x05 => FromPeer::Control {
            reply: None,
            heard: kind != 0x01,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::RtpHeader;

    const ID: StreamId = [0x11, 0x22, 0x33, 0x44];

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
    fn hello_layout() {
        let session = "A".repeat(154);
        let p = Hello {
            own_id: 0x1122_3344,
            peer_id: 0x0AAA_BBBB,
            call_id: 0x054A_AEA1,
            session: &session,
            mode: 2,
            role: 0x0c,
        }
        .build();
        assert_eq!(p.len(), 185);
        assert_eq!(p[..2], [0x01, 0x7e]);
        assert_eq!(p[10..14], 0x1122_3344u32.to_le_bytes());
        assert_eq!(p[18..21], [0x0c, 0, 2]);
        assert_eq!(p[21..25], 0x054A_AEA1u32.to_le_bytes());
        assert_eq!(p[25..29], 0x0AAA_BBBBu32.to_le_bytes());
        assert_eq!(p[29..31], 154u16.to_le_bytes());
        assert_eq!(&p[31..], session.as_bytes());
    }

    #[test]
    fn hello_replies() {
        let mut p = vec![0u8; 33];
        p[..2].copy_from_slice(&[0x02, 0x7e]);
        p[10..14].copy_from_slice(&466_795_960u32.to_le_bytes());
        p[29..33].copy_from_slice(&ID);
        let accepted = |public| HelloReply::Accepted {
            own_id: 466_795_960,
            stream_id: ID,
            public,
        };
        assert_eq!(parse_hello_reply(&p), Some(accepted(None)));
        p.extend_from_slice(&17u16.to_le_bytes());
        p.extend_from_slice(b"203.0.113.7|32970");
        assert_eq!(
            parse_hello_reply(&p),
            Some(accepted("203.0.113.7:32970".parse().ok()))
        );
        p.truncate(25);
        p[21..25].copy_from_slice(&(-106i32).to_le_bytes());
        assert_eq!(parse_hello_reply(&p), Some(HelloReply::Refused(-106)));
        assert_eq!(parse_hello_reply(&probe(0, 1)), None);
    }

    #[test]
    fn relay_command_layouts() {
        let p = probe(0x14, 551);
        assert_eq!(p.len(), 26);
        assert_eq!(p[6..10], [0x14, 0, 0, 0]);
        assert_eq!(p[18..23], [5, 0, 0, 3, 0]);
        assert_eq!(p[23..], *b"551");
        assert_eq!(keepalive(12_345)[21..], *b"\x05\x0012345");

        let end = end_call(100, ID, 1_830_001_234);
        assert_eq!(end.len(), 25);
        assert_eq!(end[..2], [0x01, 0x7e]);
        assert_eq!(end[18..21], [3, 0, 0]);
        let mut reply = end;
        reply[0] = 0x02;
        assert_eq!(
            parse_relay(&reply),
            Some(FromRelay::CallEnded(1_830_001_234))
        );

        let status = forward(100, ID, 7, FORWARD_STATUS, &forward_status_body(15, 50));
        assert_eq!(status.len(), 45);
        assert_eq!(status[6..10], 7u32.to_le_bytes());
        assert_eq!(status[18..21], [0x20, 0, 0x0a]);
        assert_eq!(status[25..29], 15u32.to_le_bytes());
        assert_eq!(status[37..41], 50u32.to_le_bytes());
        assert!(matches!(
            parse_relay(&status),
            Some(FromRelay::Forward {
                kind: FORWARD_STATUS,
                seq: 7,
                ..
            })
        ));

        let register = register(100, ID, "abc");
        assert_eq!(
            register[14..],
            [0x11, 0x22, 0x33, 0x44, 2, 0, 1, 3, 0, 97, 98, 99]
        );
    }

    #[test]
    fn relay_media_with_and_without_the_stream_id() {
        let rtp = media();
        for prefix in [
            &[0x04][..],
            &[0x04, 0xaa, 0xbb, 0xcc, 0xdd],
            // A stream id that looks like an RTP header.
            &[0x04, 0x90, 0x6f, 0x12, 0x34],
        ] {
            let wire = [prefix, &rtp].concat();
            assert_eq!(parse_relay(&wire), Some(FromRelay::Media(&rtp)));
        }
        let bye = [0x81, 203, 0, 1, 0, 0, 0, 1];
        let wire = wrap_relay(Stream::AudioRtcp, ID, &bye);
        assert_eq!(parse_relay(&wire), Some(FromRelay::AudioRtcp(&bye)));
    }

    #[test]
    fn direct_path_set_up() {
        let from: SocketAddr = "192.168.1.9:5000".parse().unwrap();
        let call = 0x0102_0304;
        let hello = direct_hello(0, call, 3, 2);
        assert_eq!(hello, [0x7f, 0, 0, 4, 3, 2, 1, 1, 0, 0, 0, 3, 0, 0, 2]);
        let Some(FromPeer::Control {
            reply: Some(report),
            heard: false,
        }) = parse_direct(&hello, 1, call, from)
        else {
            panic!("a hello is answered");
        };
        assert_eq!(
            report[..15],
            [0x7f, 0, 1, 4, 3, 2, 1, 2, 0, 0, 0, 0, 0, 0, 2]
        );
        assert_eq!(report[15..19], 16u32.to_le_bytes());
        assert_eq!(report[19..], *b"192.168.1.9|5000");
        let Some(FromPeer::Control {
            reply: Some(answer),
            heard: true,
        }) = parse_direct(&report, 0, call, from)
        else {
            panic!("the report is confirmed");
        };
        assert_eq!((answer[2], answer[7], answer[14]), (0, 3, 2));
        assert_eq!(
            parse_direct(&answer, 1, call, from),
            Some(FromPeer::Control {
                reply: None,
                heard: true
            })
        );
        assert_eq!(parse_direct(&hello, 1, call + 1, from), None, "other call");

        let ping = direct_ping(0, call, 1234);
        assert_eq!(ping.len(), 32);
        assert_eq!(ping[14..22], [4, 0, 0, 0, b'1', b'2', b'3', b'4']);
        let Some(FromPeer::Control {
            reply: Some(pong),
            heard: true,
        }) = parse_direct(&ping, 1, call, from)
        else {
            panic!("a ping is answered");
        };
        assert_eq!((pong[2], pong[9]), (1, 2));
        assert_eq!(
            parse_direct(&pong, 0, call, from),
            Some(FromPeer::Control {
                reply: None,
                heard: true
            })
        );

        let rtp = media();
        let wire = wrap_direct(1, call, Stream::Audio, &rtp);
        assert_eq!(
            parse_direct(&wire, 0, call, from),
            Some(FromPeer::Media(&rtp))
        );
    }

    #[test]
    fn random_packets_never_panic() {
        let from: SocketAddr = "10.0.0.1:1".parse().unwrap();
        let firsts = [0x01, 0x02, 0x03, 0x04, 0x05, 0x0d, 0x0e, 0x0f, 0x7f, 0x20];
        for i in 0..200_000usize {
            let len = usize::from(rand::random::<u8>() % 48);
            let mut p: Vec<u8> = (0..len).map(|_| rand::random::<u8>()).collect();
            if let Some(b) = p.first_mut() {
                *b = firsts[i % firsts.len()];
            }
            if p.len() > 9 && p[0] == 0x7f {
                p[1] = 0;
                p[3..7].fill(0);
                p[7] %= 10;
            }
            let _ = (
                parse_relay(&p),
                parse_hello_reply(&p),
                parse_direct(&p, 0, 0, from),
            );
        }
    }
}
