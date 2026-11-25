//! Standard MIDI File writer for format 0 and format 1.

/// An event placed at an absolute tick.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Event {
    tick: u64,
    rank: u8,
    order: u64,
    data: Vec<u8>,
}

/// Same-tick order: note-offs first, then controls and metas as added, then note-ons.
const RANK_OFF: u8 = 0;
const RANK_CONTROL: u8 = 1;
const RANK_ON: u8 = 2;

/// Meta event types written as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextKind {
    /// Text (`FF 01`).
    Text,
    /// Track name (`FF 03`).
    TrackName,
    /// Marker (`FF 06`).
    Marker,
}

/// A MIDI file built from events at absolute ticks, sorted and encoded on [`MidiFile::to_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiFile {
    division: u16,
    format: u16,
    order: u64,
    tracks: Vec<Vec<Event>>,
}

fn clamp7(v: i32) -> u8 {
    v.clamp(0, 127) as u8
}

fn write_vlq(out: &mut Vec<u8>, mut v: u32) {
    let mut buf = [0u8; 5];
    let mut n = 0;
    buf[n] = (v & 0x7F) as u8;
    n += 1;
    v >>= 7;
    while v != 0 {
        buf[n] = (v & 0x7F) as u8 | 0x80;
        n += 1;
        v >>= 7;
    }
    out.extend(buf[..n].iter().rev());
}

impl MidiFile {
    /// An empty file with `division` ticks per quarter note; format 0 merges every track into one.
    pub fn new(division: u16, format: u16) -> Self {
        Self {
            division,
            format,
            order: 0,
            tracks: Vec::new(),
        }
    }

    /// Adds a track and returns its index.
    pub fn add_track(&mut self) -> usize {
        self.tracks.push(Vec::new());
        self.tracks.len() - 1
    }

    fn add(&mut self, track: usize, tick: u64, rank: u8, data: Vec<u8>) {
        self.tracks[track].push(Event {
            tick,
            rank,
            order: self.order,
            data,
        });
        self.order += 1;
    }

    fn add_meta(&mut self, track: usize, tick: u64, kind: u8, payload: &[u8]) {
        let mut data = vec![0xFF, kind];
        write_vlq(&mut data, payload.len() as u32);
        data.extend_from_slice(payload);
        self.add(track, tick, RANK_CONTROL, data);
    }

    /// Note-on on channel `ch`.
    pub fn note_on(&mut self, track: usize, tick: u64, ch: u8, key: u8, velocity: u8) {
        self.add(track, tick, RANK_ON, vec![0x90 | (ch & 15), key, velocity]);
    }

    /// Note-off with release velocity 64.
    pub fn note_off(&mut self, track: usize, tick: u64, ch: u8, key: u8) {
        self.add(track, tick, RANK_OFF, vec![0x80 | (ch & 15), key, 64]);
    }

    /// Control change, with the value clamped to 0–127.
    pub fn cc(&mut self, track: usize, tick: u64, ch: u8, control: u8, value: i32) {
        let data = vec![0xB0 | (ch & 15), control & 0x7F, clamp7(value)];
        self.add(track, tick, RANK_CONTROL, data);
    }

    /// Program change, keeping the low 7 bits of `program`.
    pub fn program(&mut self, track: usize, tick: u64, ch: u8, program: i64) {
        let data = vec![0xC0 | (ch & 15), (program & 0x7F) as u8];
        self.add(track, tick, RANK_CONTROL, data);
    }

    /// Pitch bend with a 14-bit value, where 8192 is the centre.
    pub fn pitch_bend(&mut self, track: usize, tick: u64, ch: u8, value: u16) {
        let data = vec![
            0xE0 | (ch & 15),
            (value & 0x7F) as u8,
            ((value >> 7) & 0x7F) as u8,
        ];
        self.add(track, tick, RANK_CONTROL, data);
    }

    /// Tempo meta for `bpm` beats per minute, where 0 or less counts as 1.
    pub fn tempo(&mut self, track: usize, tick: u64, bpm: i32) {
        let us = (60_000_000.0 / f64::from(bpm.max(1))) as u32;
        let payload = [(us >> 16) as u8, (us >> 8) as u8, us as u8];
        self.add_meta(track, tick, 0x51, &payload);
    }

    /// 4/4 time signature meta.
    pub fn time_signature_4_4(&mut self, track: usize, tick: u64) {
        self.add_meta(track, tick, 0x58, &[4, 2, 24, 8]);
    }

    /// Text meta of `kind`.
    pub fn text(&mut self, track: usize, tick: u64, kind: TextKind, text: &str) {
        let code = match kind {
            TextKind::Text => 0x01,
            TextKind::TrackName => 0x03,
            TextKind::Marker => 0x06,
        };
        self.add_meta(track, tick, code, text.as_bytes());
    }

    /// Encodes the file, sorting each track by tick, then rank, then the order events were added.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut tracks = self.tracks.clone();
        if self.format == 0 && tracks.len() > 1 {
            tracks = vec![tracks.concat()];
        }
        if tracks.is_empty() {
            tracks.push(Vec::new());
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"MThd");
        out.extend_from_slice(&6u32.to_be_bytes());
        out.extend_from_slice(&self.format.to_be_bytes());
        out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.division.to_be_bytes());
        for track in &mut tracks {
            track.sort_by_key(|e| (e.tick, e.rank, e.order));
            let mut body = Vec::new();
            let mut prev = 0;
            let mut running = 0u8;
            for e in track.iter() {
                write_vlq(&mut body, (e.tick - prev) as u32);
                prev = e.tick;
                let status = e.data[0];
                if status < 0xF0 && status == running {
                    body.extend_from_slice(&e.data[1..]);
                } else {
                    body.extend_from_slice(&e.data);
                    // Metas cancel running status.
                    running = if status < 0xF0 { status } else { 0 };
                }
            }
            body.extend_from_slice(&[0, 0xFF, 0x2F, 0]);
            out.extend_from_slice(b"MTrk");
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vlq() {
        let enc = |v| {
            let mut b = Vec::new();
            write_vlq(&mut b, v);
            b
        };
        assert_eq!(enc(0), [0]);
        assert_eq!(enc(0x7F), [0x7F]);
        assert_eq!(enc(0x80), [0x81, 0]);
        assert_eq!(enc(0x3FFF), [0xFF, 0x7F]);
        assert_eq!(enc(0x0FFF_FFFF), [0xFF, 0xFF, 0xFF, 0x7F]);
    }

    #[test]
    fn same_tick_order_and_running_status() {
        let mut f = MidiFile::new(96, 1);
        let t = f.add_track();
        f.note_on(t, 0, 0, 60, 100);
        f.note_on(t, 96, 0, 62, 100);
        f.cc(t, 96, 0, 7, 200);
        f.note_off(t, 96, 0, 60);
        f.text(t, 96, TextKind::Text, "x");
        f.note_off(t, 192, 0, 62);
        let b = f.to_bytes();
        assert_eq!(&b[..14], b"MThd\0\0\0\x06\0\x01\0\x01\0\x60");
        let body = [
            0x00, 0x90, 60, 100, // on
            0x60, 0x80, 60, 64, // off comes first at tick 96
            0x00, 0xB0, 7, 127, // control, clamped
            0x00, 0xFF, 0x01, 1, b'x', // meta cancels running status
            0x00, 0x90, 62, 100, // on
            0x60, 0x80, 62, 64, // off
            0x00, 0xFF, 0x2F, 0x00,
        ];
        assert_eq!(&b[14..18], b"MTrk");
        assert_eq!(
            u32::from_be_bytes(b[18..22].try_into().unwrap()) as usize,
            body.len()
        );
        assert_eq!(&b[22..], &body);
    }

    #[test]
    fn running_status_skips_repeated_status() {
        let mut f = MidiFile::new(48, 0);
        let t = f.add_track();
        f.cc(t, 0, 3, 7, 100);
        f.cc(t, 0, 3, 10, 64);
        let b = f.to_bytes();
        assert_eq!(&b[22..], &[0, 0xB3, 7, 100, 0, 10, 64, 0, 0xFF, 0x2F, 0]);
    }

    #[test]
    fn format_0_merges_tracks_in_insertion_order() {
        let mut f = MidiFile::new(48, 0);
        let a = f.add_track();
        let b = f.add_track();
        f.tempo(a, 0, 120);
        f.program(b, 0, 1, 130);
        f.pitch_bend(b, 10, 1, 8192 + 64);
        f.time_signature_4_4(a, 0);
        let bytes = f.to_bytes();
        assert_eq!(&bytes[10..12], &[0, 1]);
        let body = &bytes[22..];
        assert_eq!(
            body,
            &[
                0, 0xFF, 0x51, 3, 0x07, 0xA1, 0x20, // tempo 500000 µs
                0, 0xC1, 2, // program 130 keeps its low bits
                0, 0xFF, 0x58, 4, 4, 2, 24, 8, // added last, so after the program change
                10, 0xE1, 0x40, 0x40, // pitch bend
                0, 0xFF, 0x2F, 0,
            ]
        );
    }

    #[test]
    fn empty_file_has_one_track() {
        let b = MidiFile::new(48, 1).to_bytes();
        assert_eq!(b.len(), 14 + 8 + 4);
        assert_eq!(&b[10..12], &[0, 1]);
    }
}
