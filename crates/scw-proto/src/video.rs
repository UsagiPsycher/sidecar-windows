//! UDP datagrams: video packets (host → client) and probes (client → host).

use std::collections::VecDeque;

use crate::is_newer;

pub const MAGIC: [u8; 2] = *b"SW";
pub const VERSION: u8 = 1;
pub const KIND_VIDEO: u8 = 0x01;
pub const KIND_PROBE: u8 = 0x02;
pub const FLAG_KEYFRAME: u8 = 0x01;

pub const MAX_DATAGRAM: usize = 1200;
pub const COMMON_HEADER_LEN: usize = 8;
pub const VIDEO_HEADER_LEN: usize = 28;
pub const PROBE_LEN: usize = 16;
pub const MAX_PAYLOAD: usize = MAX_DATAGRAM - VIDEO_HEADER_LEN;

/// Incomplete frames kept by the reassembler.
pub const MAX_PENDING_FRAMES: usize = 8;
/// An incomplete frame older than this is declared lost.
pub const FRAME_TIMEOUT_US: u64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoHeader {
    pub session_id: u32,
    pub frame_id: u32,
    pub packet_index: u16,
    pub packet_count: u16,
    pub capture_ts_us: u64,
    pub flags: u8,
}

impl VideoHeader {
    pub fn is_keyframe(&self) -> bool {
        self.flags & FLAG_KEYFRAME != 0
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(KIND_VIDEO);
        out.extend_from_slice(&self.session_id.to_be_bytes());
        out.extend_from_slice(&self.frame_id.to_be_bytes());
        out.extend_from_slice(&self.packet_index.to_be_bytes());
        out.extend_from_slice(&self.packet_count.to_be_bytes());
        out.extend_from_slice(&self.capture_ts_us.to_be_bytes());
        out.push(self.flags);
        out.extend_from_slice(&[0, 0, 0]);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datagram<'a> {
    Video(VideoHeader, &'a [u8]),
    Probe { session_id: u32, t_us: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    TooShort,
    BadMagic,
    BadVersion(u8),
    UnknownKind(u8),
    BadPacketIndex,
}

fn be_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes(b[..8].try_into().unwrap())
}

pub fn parse(buf: &[u8]) -> Result<Datagram<'_>, ParseError> {
    if buf.len() < COMMON_HEADER_LEN {
        return Err(ParseError::TooShort);
    }
    if buf[0..2] != MAGIC {
        return Err(ParseError::BadMagic);
    }
    if buf[2] != VERSION {
        return Err(ParseError::BadVersion(buf[2]));
    }
    let session_id = be_u32(&buf[4..]);
    match buf[3] {
        KIND_PROBE => {
            if buf.len() < PROBE_LEN {
                return Err(ParseError::TooShort);
            }
            Ok(Datagram::Probe { session_id, t_us: be_u64(&buf[8..]) })
        }
        KIND_VIDEO => {
            if buf.len() < VIDEO_HEADER_LEN {
                return Err(ParseError::TooShort);
            }
            let h = VideoHeader {
                session_id,
                frame_id: be_u32(&buf[8..]),
                packet_index: be_u16(&buf[12..]),
                packet_count: be_u16(&buf[14..]),
                capture_ts_us: be_u64(&buf[16..]),
                flags: buf[24],
            };
            if h.packet_count == 0 || h.packet_index >= h.packet_count {
                return Err(ParseError::BadPacketIndex);
            }
            Ok(Datagram::Video(h, &buf[VIDEO_HEADER_LEN..]))
        }
        k => Err(ParseError::UnknownKind(k)),
    }
}

pub fn probe(session_id: u32, t_us: u64) -> [u8; PROBE_LEN] {
    let mut out = [0u8; PROBE_LEN];
    out[0..2].copy_from_slice(&MAGIC);
    out[2] = VERSION;
    out[3] = KIND_PROBE;
    out[4..8].copy_from_slice(&session_id.to_be_bytes());
    out[8..16].copy_from_slice(&t_us.to_be_bytes());
    out
}

/// Splits one encoded frame into datagrams. Panics if the frame needs more than 65535 packets
/// (about 76 MB), which no sane encoder setting produces.
pub fn packetize(session_id: u32, frame_id: u32, capture_ts_us: u64, keyframe: bool, frame: &[u8]) -> Vec<Vec<u8>> {
    let count = frame.len().div_ceil(MAX_PAYLOAD).max(1);
    assert!(count <= u16::MAX as usize, "frame too large: {} bytes", frame.len());
    let mut chunks: Vec<&[u8]> = frame.chunks(MAX_PAYLOAD).collect();
    if chunks.is_empty() {
        chunks.push(&[]);
    }
    chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut out = Vec::with_capacity(VIDEO_HEADER_LEN + chunk.len());
            VideoHeader {
                session_id,
                frame_id,
                packet_index: i as u16,
                packet_count: count as u16,
                capture_ts_us,
                flags: if keyframe { FLAG_KEYFRAME } else { 0 },
            }
            .write(&mut out);
            out.extend_from_slice(chunk);
            out
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_id: u32,
    pub capture_ts_us: u64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReassemblyStats {
    pub delivered: u64,
    /// Frames that never completed, or were skipped by the frame id sequence.
    pub lost: u64,
    /// Complete frames thrown away while waiting for a keyframe.
    pub discarded: u64,
}

struct Pending {
    frame_id: u32,
    capture_ts_us: u64,
    keyframe: bool,
    first_seen_us: u64,
    chunks: Vec<Option<Vec<u8>>>,
    received: usize,
}

/// Rebuilds frames from video datagrams, following the rules in PROTOCOL.md.
pub struct Reassembler {
    session_id: u32,
    pending: VecDeque<Pending>,
    last_delivered: Option<u32>,
    waiting_keyframe: bool,
    keyframe_needed: bool,
    pub stats: ReassemblyStats,
}

impl Reassembler {
    pub fn new(session_id: u32) -> Self {
        Reassembler {
            session_id,
            pending: VecDeque::new(),
            last_delivered: None,
            waiting_keyframe: true,
            keyframe_needed: false,
            stats: ReassemblyStats::default(),
        }
    }

    /// `true` while frames are held back until the next keyframe.
    pub fn waiting_for_keyframe(&self) -> bool {
        self.waiting_keyframe
    }

    /// Drops everything in flight and waits for a keyframe again. Used when the consumer had to
    /// drop a delivered frame (decoder backlog), which breaks the reference chain just like a loss.
    pub fn force_resync(&mut self) {
        self.pending.clear();
        self.waiting_keyframe = true;
        self.keyframe_needed = true;
    }

    /// Returns `true` once after something happened that calls for a `keyframe_request`.
    /// The caller rate-limits the actual requests.
    pub fn take_keyframe_needed(&mut self) -> bool {
        std::mem::take(&mut self.keyframe_needed)
    }

    fn mark_lost(&mut self, n: u64) {
        if n > 0 {
            self.stats.lost += n;
            self.waiting_keyframe = true;
            self.keyframe_needed = true;
        }
    }

    /// Feeds one video packet received at `now_us` (client clock). Returns a frame when one
    /// is ready to decode.
    pub fn push(&mut self, header: &VideoHeader, payload: &[u8], now_us: u64) -> Option<Frame> {
        if header.session_id != self.session_id {
            return None;
        }
        if let Some(last) = self.last_delivered {
            if !is_newer(header.frame_id, last) {
                return None;
            }
        }
        let pos = match self.pending.iter().position(|p| p.frame_id == header.frame_id) {
            Some(pos) => pos,
            None => {
                if self.pending.len() >= MAX_PENDING_FRAMES {
                    self.pending.pop_front();
                    self.mark_lost(1);
                }
                self.pending.push_back(Pending {
                    frame_id: header.frame_id,
                    capture_ts_us: header.capture_ts_us,
                    keyframe: header.is_keyframe(),
                    first_seen_us: now_us,
                    chunks: vec![None; header.packet_count as usize],
                    received: 0,
                });
                self.pending.len() - 1
            }
        };
        let p = &mut self.pending[pos];
        if p.chunks.len() != header.packet_count as usize {
            return None; // inconsistent packet_count for the same frame: ignore the packet
        }
        let slot = &mut p.chunks[header.packet_index as usize];
        if slot.is_some() {
            return None;
        }
        *slot = Some(payload.to_vec());
        p.received += 1;
        if p.received < p.chunks.len() {
            return None;
        }

        let done = self.pending.remove(pos).unwrap();
        // Older incomplete frames can no longer be used.
        let before = self.pending.len();
        self.pending.retain(|p| is_newer(p.frame_id, done.frame_id));
        self.mark_lost((before - self.pending.len()) as u64);
        if let Some(last) = self.last_delivered {
            let skipped = done.frame_id.wrapping_sub(last).wrapping_sub(1) as u64;
            // Frames already counted as lost above were pending, so they are part of the gap too.
            let already = (before - self.pending.len()) as u64;
            self.mark_lost(skipped.saturating_sub(already));
        }
        self.last_delivered = Some(done.frame_id);

        if self.waiting_keyframe && !done.keyframe {
            self.stats.discarded += 1;
            self.keyframe_needed = true;
            return None;
        }
        self.waiting_keyframe = false;
        self.stats.delivered += 1;
        let mut data = Vec::with_capacity(done.chunks.iter().map(|c| c.as_ref().map_or(0, Vec::len)).sum());
        for c in done.chunks.into_iter().flatten() {
            data.extend_from_slice(&c);
        }
        Some(Frame { frame_id: done.frame_id, capture_ts_us: done.capture_ts_us, keyframe: done.keyframe, data })
    }

    /// Declares incomplete frames older than [`FRAME_TIMEOUT_US`] lost. Call it a few times per
    /// frame interval, also when no packets arrive (an idle screen sends nothing).
    pub fn expire(&mut self, now_us: u64) {
        let before = self.pending.len();
        let mut newest_expired = None;
        self.pending.retain(|p| {
            let keep = now_us.saturating_sub(p.first_seen_us) < FRAME_TIMEOUT_US;
            if !keep {
                newest_expired = Some(p.frame_id);
            }
            keep
        });
        let n = (before - self.pending.len()) as u64;
        self.mark_lost(n);
        // Packets of expired frames that arrive later must not resurrect them.
        if let Some(id) = newest_expired {
            if self.last_delivered.is_none_or(|last| is_newer(id, last)) {
                // Frames between the last delivered and this one are now accounted as lost.
                self.last_delivered = Some(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    fn feed(r: &mut Reassembler, packets: &[Vec<u8>], now: u64) -> Vec<Frame> {
        packets
            .iter()
            .filter_map(|p| match parse(p).unwrap() {
                Datagram::Video(h, payload) => r.push(&h, payload, now),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn header_layout() {
        let pkts = packetize(0xAABBCCDD, 7, 0x0102030405060708, true, &[9, 9]);
        assert_eq!(pkts.len(), 1);
        assert_eq!(
            pkts[0],
            vec![0x53, 0x57, 1, 1, 0xAA, 0xBB, 0xCC, 0xDD, 0, 0, 0, 7, 0, 0, 0, 1, 1, 2, 3, 4, 5, 6, 7, 8, 1, 0, 0, 0, 9, 9]
        );
        assert_eq!(probe(1, 2), [0x53, 0x57, 1, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2]);
    }

    #[test]
    fn split_sizes() {
        assert_eq!(packetize(1, 1, 0, false, &frame(MAX_PAYLOAD, 0)).len(), 1);
        let p = packetize(1, 1, 0, false, &frame(MAX_PAYLOAD + 1, 0));
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].len(), MAX_DATAGRAM);
        assert_eq!(p[1].len(), VIDEO_HEADER_LEN + 1);
        assert_eq!(packetize(1, 1, 0, false, &[]).len(), 1);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse(b"SW"), Err(ParseError::TooShort));
        assert_eq!(parse(b"XX\x01\x01\0\0\0\0"), Err(ParseError::BadMagic));
        assert_eq!(parse(b"SW\x02\x01\0\0\0\0"), Err(ParseError::BadVersion(2)));
        let mut p = packetize(1, 1, 0, false, &[1])[0].clone();
        p[13] = 5; // index 5 of 1
        assert_eq!(parse(&p), Err(ParseError::BadPacketIndex));
    }

    #[test]
    fn reorders_packets_within_a_frame() {
        let mut r = Reassembler::new(1);
        let data = frame(5000, 3);
        let mut pkts = packetize(1, 10, 55, true, &data);
        pkts.reverse();
        let out = feed(&mut r, &pkts, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, data);
        assert_eq!(out[0].capture_ts_us, 55);
        assert!(out[0].keyframe);
    }

    #[test]
    fn waits_for_first_keyframe() {
        let mut r = Reassembler::new(1);
        assert!(feed(&mut r, &packetize(1, 1, 0, false, &frame(10, 0)), 0).is_empty());
        assert!(r.take_keyframe_needed());
        assert_eq!(feed(&mut r, &packetize(1, 2, 0, true, &frame(10, 0)), 0).len(), 1);
        assert_eq!(feed(&mut r, &packetize(1, 3, 0, false, &frame(10, 0)), 0).len(), 1);
        assert_eq!(r.stats, ReassemblyStats { delivered: 2, lost: 0, discarded: 1 });
    }

    #[test]
    fn loss_holds_frames_until_keyframe() {
        let mut r = Reassembler::new(1);
        feed(&mut r, &packetize(1, 1, 0, true, &frame(10, 0)), 0);
        let f2 = packetize(1, 2, 0, false, &frame(3000, 0));
        feed(&mut r, &f2[..1], 0); // frame 2 loses its other packets
        assert!(feed(&mut r, &packetize(1, 3, 0, false, &frame(10, 0)), 0).is_empty());
        assert_eq!(r.stats.lost, 1);
        assert!(r.take_keyframe_needed());
        assert!(feed(&mut r, &packetize(1, 4, 0, false, &frame(10, 0)), 0).is_empty());
        assert_eq!(feed(&mut r, &packetize(1, 5, 0, true, &frame(10, 0)), 0).len(), 1);
        assert!(!r.waiting_for_keyframe());
        // A late packet of frame 2 is ignored.
        assert!(feed(&mut r, &f2[1..], 0).is_empty());
    }

    #[test]
    fn skipped_ids_count_as_lost() {
        let mut r = Reassembler::new(1);
        feed(&mut r, &packetize(1, 1, 0, true, &frame(10, 0)), 0);
        assert!(feed(&mut r, &packetize(1, 4, 0, false, &frame(10, 0)), 0).is_empty());
        assert_eq!(r.stats.lost, 2);
    }

    #[test]
    fn timeout_expires_incomplete_frames() {
        let mut r = Reassembler::new(1);
        feed(&mut r, &packetize(1, 1, 0, true, &frame(10, 0)), 0);
        let f2 = packetize(1, 2, 0, false, &frame(3000, 0));
        feed(&mut r, &f2[..1], 1_000);
        r.expire(50_000);
        assert_eq!(r.stats.lost, 0);
        r.expire(101_000);
        assert_eq!(r.stats.lost, 1);
        assert!(r.take_keyframe_needed());
        assert!(feed(&mut r, &f2[1..], 120_000).is_empty());
        // The keyframe sent in reply is delivered, and frame 2 is not counted twice.
        assert_eq!(feed(&mut r, &packetize(1, 3, 0, true, &frame(10, 0)), 130_000).len(), 1);
        assert_eq!(r.stats.lost, 1);
    }

    #[test]
    fn evicts_oldest_pending() {
        let mut r = Reassembler::new(1);
        for id in 1..=(MAX_PENDING_FRAMES as u32 + 1) {
            feed(&mut r, &packetize(1, id, 0, true, &frame(3000, 0))[..1], 0);
        }
        assert_eq!(r.stats.lost, 1);
    }

    #[test]
    fn wraps_frame_ids() {
        let mut r = Reassembler::new(1);
        let ids = [u32::MAX - 1, u32::MAX, 0, 1];
        let mut n = 0;
        for (i, id) in ids.iter().enumerate() {
            n += feed(&mut r, &packetize(1, *id, 0, i == 0, &frame(10, 0)), 0).len();
        }
        assert_eq!(n, 4);
        assert_eq!(r.stats.lost, 0);
    }

    #[test]
    fn ignores_other_sessions() {
        let mut r = Reassembler::new(1);
        assert!(feed(&mut r, &packetize(2, 1, 0, true, &frame(10, 0)), 0).is_empty());
        assert_eq!(r.stats, ReassemblyStats::default());
    }
}
