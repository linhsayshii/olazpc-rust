//! What only a group call says to Zalo's media server, which passes every member's packets on to
//! the others.
//!
//! Ported from zalux-r `zalo-core/src/call/zrtc.rs` (GPL-3.0-only, see NOTICE.md), whose layouts
//! come from an iPhone's and Zalo PC's packets.

use crate::packet::{HelloReply, StreamId, command, le32, parse_hello_reply, put_text};

/// Messages to the server, sent like the ones a 1-1 call's relay passes on.
pub const FORWARD_VIDEO_CONTROL: u8 = 0x0a;
pub const FORWARD_LAYERS: u8 = 0x0c;
pub const FORWARD_SUBSCRIPTION: u8 = 0x0d;

/// Bits a second and size of the one quality of video we send.
pub const VIDEO_BIT_RATE: u32 = 700_000;
const VIDEO_SIZE: [u16; 2] = [640, 480];

/// Head of the first packet and the pings: whoever started the call uses `7e`.
fn magic(host: bool) -> [u8; 2] {
    [0x01, if host { 0x7e } else { 0x01 }]
}

/// 3 in a video call, 2 in a voice call.
fn kind(video: bool) -> u8 {
    2 + u8::from(video)
}

/// Opens our stream.
pub fn hello(own_id: u32, session: &str, video: bool, host: bool) -> Vec<u8> {
    let mut out = magic(host).to_vec();
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&own_id.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&[0x0b, 0, 0x04]);
    out.extend_from_slice(&[0; 8]);
    put_text(&mut out, session);
    out.extend_from_slice(&[4, 0, 0, kind(video), 1, 1]);
    out
}

/// The server's answer to [`hello`]: `02 7e` or `02 01`, and in the shorter form the stream's id
/// stands in the head.
pub fn parse_reply(packet: &[u8]) -> Option<HelloReply> {
    let mut packet = packet.to_vec();
    if packet.starts_with(&[0x02, 0x01]) {
        packet[1] = 0x7e;
    }
    if packet.len() < 33 && le32(&packet, 21) == Some(0) {
        packet.resize(33, 0);
    }
    let head: StreamId = packet.get(14..18)?.try_into().ok()?;
    let reply = parse_hello_reply(&packet)?;
    Some(match reply {
        HelloReply::Accepted {
            own_id,
            stream_id: [0, 0, 0, 0],
            public,
        } => HelloReply::Accepted {
            own_id,
            stream_id: head,
            public,
        },
        other => other,
    })
}

/// Keeps our stream open, every six seconds.
pub fn ping(own_id: u32, stream_id: StreamId, session: &str, video: bool, host: bool) -> Vec<u8> {
    let mut out = magic(host).to_vec();
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&own_id.to_le_bytes());
    out.extend_from_slice(&stream_id);
    out.extend_from_slice(&[0x33, 0, 0x01]);
    out.extend_from_slice(&[0; 8]);
    put_text(&mut out, session);
    out.extend_from_slice(&[3, 0, 0, kind(video), 1]);
    out
}

/// Asks once for the server's clock (`0f`) and for the members' streams in step (`0e`).
pub fn sync(own_id: u32, stream_id: StreamId, seq: u32, what: u8) -> Vec<u8> {
    command(0x01, seq, own_id, stream_id, [0x21, 0, what])
}

/// A list the way the server reads it: its length, how many, and the entries.
fn list<const N: usize>(entries: &[[u8; N]]) -> Vec<u8> {
    // A call has at most a few dozen members.
    let count = entries.len().min(255);
    let len = u16::try_from(1 + N * count).unwrap_or(u16::MAX);
    let mut out = len.to_le_bytes().to_vec();
    out.push(u8::try_from(count).unwrap_or(u8::MAX));
    out.extend_from_slice(entries[..count].as_flattened());
    out
}

/// Which qualities of our video there are: one.
pub fn layers() -> Vec<u8> {
    let [a, b, c, d] = (VIDEO_BIT_RATE / 1000).to_le_bytes();
    let [[w, x], [y, z]] = VIDEO_SIZE.map(u16::to_le_bytes);
    list(&[[0, a, b, c, d, w, x, y, z]])
}

/// The qualities of a member's video, for [`subscription`]: 640x480 with 24 pictures a second, or
/// 480x360 with 20. ZaloCall chooses by the size of the tile.
const BEST: u8 = 6;
const MIDDLE: u8 = 3;
const NO_VIDEO: u8 = 0xff;
/// More tiles than this are small.
const LARGE_TILES: usize = 4;

pub fn quality_for(others: usize) -> u8 {
    if others <= LARGE_TILES { BEST } else { MIDDLE }
}

/// Whose media we want and in which `quality`, as Zalo's clients ask for it. One who did not
/// start the call names itself too.
pub fn subscription(own_id: u32, others: &[u32], quality: u8, host: bool) -> Vec<u8> {
    let mut wanted: Vec<(u32, u8)> = others
        .iter()
        .filter(|id| **id != 0 && **id != own_id)
        .map(|id| (*id, quality))
        .collect();
    if !host {
        wanted.push((own_id, NO_VIDEO));
    }
    wanted.sort_unstable();
    wanted.dedup();
    let entries: Vec<[u8; 5]> = wanted
        .iter()
        .map(|(id, quality)| {
            let [a, b, c, d] = id.to_le_bytes();
            [a, b, c, d, *quality]
        })
        .collect();
    list(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_and_ping_layout() {
        let session = "S".repeat(154);
        let p = hello(2002, &session, false, false);
        assert_eq!(p.len(), 191);
        assert_eq!(p[..2], [0x01, 0x01]);
        assert_eq!(p[10..14], 2002u32.to_le_bytes());
        assert_eq!(p[14..21], [0, 0, 0, 0, 0x0b, 0, 0x04]);
        assert_eq!(p[21..31], [0, 0, 0, 0, 0, 0, 0, 0, 154, 0]);
        assert_eq!(p[185..], [4, 0, 0, 2, 1, 1]);
        let p = hello(2002, &session, true, true);
        assert_eq!((p[1], p[188]), (0x7e, 3));

        let p = ping(2002, [1, 2, 3, 4], &session, false, false);
        assert_eq!(p.len(), 190);
        assert_eq!(p[14..21], [1, 2, 3, 4, 0x33, 0, 0x01]);
        assert_eq!(p[185..], [3, 0, 0, 2, 1]);
        assert_eq!(sync(1, [0; 4], 1, 0x0f).len(), 21);
    }

    #[test]
    fn both_forms_of_the_reply() {
        let mut p = vec![0; 25];
        p[..2].copy_from_slice(&[0x02, 0x01]);
        p[10..14].copy_from_slice(&2002u32.to_le_bytes());
        p[14..18].copy_from_slice(&[9, 8, 7, 6]);
        let accepted = |stream_id| HelloReply::Accepted {
            own_id: 2002,
            stream_id,
            public: None,
        };
        assert_eq!(parse_reply(&p), Some(accepted([9, 8, 7, 6])));
        p[1] = 0x7e;
        p.extend_from_slice(&[0, 0, 0, 0, 1, 2, 3, 4]);
        assert_eq!(parse_reply(&p), Some(accepted([1, 2, 3, 4])));
        p[21] = 1;
        assert_eq!(parse_reply(&p), Some(HelloReply::Refused(1)));
        assert_eq!(parse_reply(&p[..20]), None);
        assert_eq!(parse_reply(&[]), None);
    }

    /// The lists of real clients, from zalux-r.
    #[test]
    fn lists_of_real_clients() {
        let (own, peer) = (466_795_960, 100_589_984);
        assert_eq!(
            hex::encode(subscription(own, &[peer], MIDDLE, false)),
            "0b0002a0e1fe0503b8bdd21bff"
        );
        assert_eq!(
            hex::encode(subscription(own, &[peer, own, peer, 0], BEST, true)),
            "060001a0e1fe0506"
        );
        assert_eq!(hex::encode(layers()), "0a000100bc0200008002e001");
    }
}
