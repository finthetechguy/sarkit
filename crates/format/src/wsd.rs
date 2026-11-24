//! Wave sound set files (`CWSD` / `FWSD`): simple sounds that each play one wave.

use alloc::vec::Vec;

use crate::bnk::{Envelope, WaveRef};
use crate::common::{ItemId, OptionParams, Reference, block_body, open_file, type_id, write_file};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::Reader;
use crate::writer::Writer;

/// Reference type of a wave sound.
const WAVE_SOUND: u16 = 0x4900;
/// Reference type of a wave sound's settings.
const WAVE_SOUND_INFO: u16 = 0x4901;
/// Reference type of a note.
const NOTE_INFO: u16 = 0x4902;
/// Reference type of a track.
const TRACK_INFO: u16 = 0x4903;
/// Reference type of a note event.
const NOTE_EVENT: u16 = 0x4904;

/// Option bits of a wave sound.
pub mod sound_bit {
    /// Pan in the low byte and surround pan in the next byte.
    pub const PAN: u32 = 0;
    /// Pitch ratio stored as an `f32`.
    pub const PITCH: u32 = 1;
    /// Offset of the send levels from the start of the settings.
    pub const SENDS: u32 = 8;
    /// Offset of the envelope reference from the start of the settings.
    pub const ENVELOPE: u32 = 9;
}

/// Send levels of a wave sound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Sends {
    /// Main send.
    pub main: u8,
    /// Number of effect sends in use.
    pub fx_count: u8,
    /// Effect sends, followed by padding.
    pub fx: [u8; 6],
}

impl Sends {
    /// The effect sends in use.
    pub fn fx_sends(&self) -> &[u8] {
        &self.fx[..usize::from(self.fx_count).min(self.fx.len())]
    }
}

/// Settings of a wave sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WaveSoundInfo {
    /// Settings; the send and envelope offsets are recomputed on write.
    pub options: OptionParams,
    /// Send levels, when the send bit is set.
    pub sends: Option<Sends>,
    /// The envelope, when the envelope bit is set.
    pub envelope: Option<Envelope>,
}

impl WaveSoundInfo {
    /// Pan, where 64 is the centre.
    pub fn pan(&self) -> Option<u8> {
        self.options.get(sound_bit::PAN).map(|v| v as u8)
    }

    /// Surround pan.
    pub fn surround_pan(&self) -> Option<u8> {
        self.options.get(sound_bit::PAN).map(|v| (v >> 8) as u8)
    }

    /// Pitch ratio.
    pub fn pitch(&self) -> Option<f32> {
        self.options.get(sound_bit::PITCH).map(f32::from_bits)
    }
}

/// A note played on a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteEvent {
    /// Start time.
    pub position: f32,
    /// Length.
    pub length: f32,
    /// Index into the sound's notes.
    pub note: u32,
    /// Last field, kept as read.
    pub reserved: u32,
}

/// A track of note events.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// Note events in order.
    pub events: Vec<NoteEvent>,
}

/// A note: the wave to play and its settings.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NoteInfo {
    /// Index into the file's wave table.
    pub wave: u32,
    /// Settings.
    pub options: OptionParams,
}

/// One wave sound.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveSound {
    /// Settings.
    pub info: WaveSoundInfo,
    /// Tracks.
    pub tracks: Vec<Track>,
    /// Notes the tracks play.
    pub notes: Vec<NoteInfo>,
}

impl WaveSound {
    /// The wave table index of the first note, which is the wave a simple sound plays.
    pub fn wave(&self) -> Option<u32> {
        Some(self.notes.first()?.wave)
    }
}

/// A wave sound set file.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveSoundSet {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: crate::common::FileHeader,
    /// The wave table.
    pub waves: Vec<WaveRef>,
    /// Wave sounds, by index inside the set.
    pub sounds: Vec<WaveSound>,
}

/// Reads a reference table and returns the target of each entry.
fn read_table(r: &Reader<'_>, at: usize, expected: u16) -> Result<Vec<usize>> {
    let mut c = r.at(at)?;
    let count = c.u32()? as usize;
    c.check_count(count, Reference::SIZE)?;
    (0..count)
        .map(|_| {
            let reference = Reference::read(&mut c)?;
            match reference.target(at) {
                Some(t) if reference.type_id == expected => Ok(t),
                _ => Err(c.error(ErrorKind::Invalid("bad table reference"))),
            }
        })
        .collect()
}

/// Follows the reference at `at`, whose offset counts from `base`.
fn target(r: &Reader<'_>, at: usize, base: usize, expected: u16) -> Result<usize> {
    let mut c = r.at(at)?;
    let reference = Reference::read(&mut c)?;
    match reference.target(base) {
        Some(t) if reference.type_id == expected => Ok(t),
        _ => Err(c.error_at(at, ErrorKind::Invalid("bad reference"))),
    }
}

fn read_info(r: &Reader<'_>, at: usize) -> Result<WaveSoundInfo> {
    let options = OptionParams::read(&mut r.at(at)?)?;
    let sends = match options.get(sound_bit::SENDS) {
        Some(off) => {
            let mut c = r.at(at.saturating_add(off as usize))?;
            Some(Sends {
                main: c.u8()?,
                fx_count: c.u8()?,
                fx: c.array()?,
            })
        }
        None => None,
    };
    let envelope = match options.get(sound_bit::ENVELOPE) {
        Some(off) => {
            let p = at.saturating_add(off as usize);
            let p = target(r, p, p, 0)?;
            let mut c = r.at(p)?;
            Some(Envelope {
                attack: c.u8()?,
                decay: c.u8()?,
                sustain: c.u8()?,
                hold: c.u8()?,
                release: c.u8()?,
            })
        }
        None => None,
    };
    Ok(WaveSoundInfo {
        options,
        sends,
        envelope,
    })
}

fn read_sound(r: &Reader<'_>, at: usize) -> Result<WaveSound> {
    let info = read_info(r, target(r, at, at, WAVE_SOUND_INFO)?).context("info")?;
    let mut tracks = Vec::new();
    for (i, t) in read_table(
        r,
        target(r, at + 8, at, type_id::REFERENCE_TABLE)?,
        TRACK_INFO,
    )?
    .into_iter()
    .enumerate()
    {
        let mut events = Vec::new();
        for e in read_table(r, target(r, t, t, 0)?, NOTE_EVENT).context(("track", i))? {
            let mut c = r.at(e)?;
            events.push(NoteEvent {
                position: c.f32()?,
                length: c.f32()?,
                note: c.u32()?,
                reserved: c.u32()?,
            });
        }
        tracks.push(Track { events });
    }
    let mut notes = Vec::new();
    for (i, n) in read_table(
        r,
        target(r, at + 16, at, type_id::REFERENCE_TABLE)?,
        NOTE_INFO,
    )?
    .into_iter()
    .enumerate()
    {
        let mut c = r.at(n)?;
        notes.push(NoteInfo {
            wave: c.u32()?,
            options: OptionParams::read(&mut c).context(("note", i))?,
        });
    }
    Ok(WaveSound {
        info,
        tracks,
        notes,
    })
}

/// Writes a reference table whose items follow it back to back, each written by `item`.
fn write_table<T>(
    w: &mut Writer,
    type_id: u16,
    items: &[T],
    size: impl Fn(&T) -> usize,
    mut item: impl FnMut(&mut Writer, &T) -> Result<()>,
) -> Result<()> {
    w.u32(to_u32(items.len())?);
    let mut at = 4 + items.len() * Reference::SIZE;
    for i in items {
        Reference::new(type_id, to_u32(at)?).write(w);
        at += size(i);
    }
    for i in items {
        let start = w.pos();
        item(w, i)?;
        if w.pos() - start != size(i) {
            return Err(Error::new(ErrorKind::Invalid("item size mismatch"), start));
        }
    }
    Ok(())
}

impl WaveSoundInfo {
    fn layout(&self) -> (OptionParams, usize) {
        let mut options = self.options.clone();
        if self.sends.is_some() {
            options.set(sound_bit::SENDS, 0);
        }
        if self.envelope.is_some() {
            options.set(sound_bit::ENVELOPE, 0);
        }
        let mut at = options.size();
        if self.sends.is_some() {
            options.set(sound_bit::SENDS, at as u32);
            at += 8;
        }
        if self.envelope.is_some() {
            options.set(sound_bit::ENVELOPE, at as u32);
            at += 16;
        }
        (options, at)
    }

    fn size(&self) -> usize {
        self.layout().1
    }

    fn write(&self, w: &mut Writer) {
        self.layout().0.write(w);
        if let Some(s) = self.sends {
            w.u8(s.main);
            w.u8(s.fx_count);
            w.bytes(&s.fx);
        }
        if let Some(e) = self.envelope {
            Reference::new(0, Reference::SIZE as u32).write(w);
            w.bytes(&[e.attack, e.decay, e.sustain, e.hold, e.release, 0, 0, 0]);
        }
    }
}

impl Track {
    fn size(&self) -> usize {
        8 + 4 + self.events.len() * (Reference::SIZE + 16)
    }
}

impl NoteInfo {
    fn size(&self) -> usize {
        4 + self.options.size()
    }
}

impl WaveSound {
    fn tracks_size(&self) -> usize {
        4 + self.tracks.len() * Reference::SIZE + self.tracks.iter().map(Track::size).sum::<usize>()
    }

    fn size(&self) -> usize {
        24 + self.info.size()
            + self.tracks_size()
            + 4
            + self.notes.len() * Reference::SIZE
            + self.notes.iter().map(NoteInfo::size).sum::<usize>()
    }

    fn write(&self, w: &mut Writer) -> Result<()> {
        let info = 24;
        let tracks = info + self.info.size();
        let notes = tracks + self.tracks_size();
        Reference::new(WAVE_SOUND_INFO, to_u32(info)?).write(w);
        Reference::new(type_id::REFERENCE_TABLE, to_u32(tracks)?).write(w);
        Reference::new(type_id::REFERENCE_TABLE, to_u32(notes)?).write(w);
        self.info.write(w);
        write_table(w, TRACK_INFO, &self.tracks, Track::size, |w, t| {
            Reference::new(0, Reference::SIZE as u32).write(w);
            write_table(
                w,
                NOTE_EVENT,
                &t.events,
                |_| 16,
                |w, e| {
                    w.f32(e.position);
                    w.f32(e.length);
                    w.u32(e.note);
                    w.u32(e.reserved);
                    Ok(())
                },
            )
        })?;
        write_table(w, NOTE_INFO, &self.notes, NoteInfo::size, |w, n| {
            w.u32(n.wave);
            n.options.write(w);
            Ok(())
        })
    }
}

impl WaveSoundSet {
    /// Parses a wave sound set; only files in the standard layout are accepted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (header, blocks) = open_file(bytes, b"WSD", *b"CWSD")?;
        let [(type_id::WAVE_ARCHIVE_INFO_BLOCK, info)] = blocks.as_slice() else {
            return Err(Error::new(ErrorKind::Invalid("expected one INFO block"), 0));
        };
        let body = block_body(info, *b"INFO").context("INFO")?;
        let mut c = body.at(target(&body, 0, 0, type_id::BYTE_TABLE).context("INFO")?)?;
        let count = c.u32()? as usize;
        c.check_count(count, 8)?;
        let mut waves = Vec::with_capacity(count);
        for _ in 0..count {
            waves.push(WaveRef {
                archive: ItemId::read(&mut c)?,
                index: c.u32()?,
            });
        }
        let table = target(&body, 8, 0, type_id::REFERENCE_TABLE).context("INFO")?;
        let sounds = read_table(&body, table, WAVE_SOUND)
            .context("INFO")?
            .into_iter()
            .enumerate()
            .map(|(i, at)| read_sound(&body, at).context(("sound", i)).context("INFO"))
            .collect::<Result<Vec<_>>>()?;
        let set = WaveSoundSet {
            header,
            waves,
            sounds,
        };
        if set.to_bytes()? != bytes {
            return Err(Error::new(
                ErrorKind::Invalid("wave sound set is not in the standard layout"),
                0,
            ));
        }
        Ok(set)
    }

    /// Writes the file in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut w = Writer::new(self.header.endian);
        w.bytes(b"INFO");
        let size = w.reserve_u32();
        let waves = 16;
        let sounds = waves + 4 + self.waves.len() * 8;
        Reference::new(type_id::BYTE_TABLE, to_u32(waves)?).write(&mut w);
        Reference::new(type_id::REFERENCE_TABLE, to_u32(sounds)?).write(&mut w);
        w.u32(to_u32(self.waves.len())?);
        for wave in &self.waves {
            wave.archive.write(&mut w);
            w.u32(wave.index);
        }
        write_table(&mut w, WAVE_SOUND, &self.sounds, WaveSound::size, |w, s| {
            s.write(w)
        })?;
        w.patch_offset(size, 0)?;
        write_file(&self.header, &[w.as_slice()])
    }

    /// The wave a sound's first note plays.
    pub fn sound_wave(&self, sound: usize) -> Option<&WaveRef> {
        self.waves.get(self.sounds.get(sound)?.wave()? as usize)
    }
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("wave sound set too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{FileHeader, SizedReference, item_type};
    use crate::reader::Endian;
    use alloc::vec;

    fn sound(wave: u32, sends: bool, envelope: bool) -> WaveSound {
        let mut options = OptionParams::default();
        options.set(sound_bit::PAN, 0x40);
        options.set(sound_bit::PITCH, 1.5f32.to_bits());
        WaveSound {
            info: WaveSoundInfo {
                options,
                sends: sends.then_some(Sends {
                    main: 127,
                    fx_count: 2,
                    fx: [10, 20, 0, 0, 0, 0],
                }),
                envelope: envelope.then_some(Envelope {
                    attack: 127,
                    decay: 100,
                    sustain: 90,
                    hold: 0,
                    release: 120,
                }),
            },
            tracks: vec![Track {
                events: vec![NoteEvent {
                    position: 0.0,
                    length: 1.0,
                    note: 0,
                    reserved: 0,
                }],
            }],
            notes: vec![NoteInfo {
                wave,
                options: OptionParams::default(),
            }],
        }
    }

    fn sample(endian: Endian) -> WaveSoundSet {
        let magic = if endian == Endian::Little {
            *b"CWSD"
        } else {
            *b"FWSD"
        };
        WaveSoundSet {
            header: FileHeader {
                magic,
                endian,
                header_size: 0x20,
                version: 0x0100_0000,
                file_size: 0,
                reserved: 0,
                blocks: vec![SizedReference::new(type_id::WAVE_ARCHIVE_INFO_BLOCK, 0, 0)],
                padding: vec![],
            },
            waves: (0..3)
                .map(|i| WaveRef {
                    archive: ItemId::new(item_type::WAVE_ARCHIVE, 1),
                    index: i,
                })
                .collect(),
            sounds: vec![
                sound(0, true, true),
                sound(2, true, false),
                sound(1, false, false),
            ],
        }
    }

    #[test]
    fn round_trip() {
        for endian in [Endian::Little, Endian::Big] {
            let set = sample(endian);
            let bytes = set.to_bytes().unwrap();
            let back = WaveSoundSet::from_bytes(&bytes).unwrap();
            assert_eq!(back.waves, set.waves);
            assert_eq!(back.to_bytes().unwrap(), bytes);
            assert_eq!(back.sound_wave(1).unwrap().index, 2);
            let info = &back.sounds[0].info;
            assert_eq!(info.pan(), Some(0x40));
            assert_eq!(info.surround_pan(), Some(0));
            assert_eq!(info.pitch(), Some(1.5));
            assert_eq!(info.sends.unwrap().fx_sends(), &[10, 20]);
            assert_eq!(info.envelope.unwrap().release, 120);
            assert_eq!(back.sounds[2].info.sends, None);
            assert_eq!(back.sounds[0].tracks[0].events[0].length, 1.0);
        }
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(Endian::Little).to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(WaveSoundSet::from_bytes(&bytes[..len]).is_err());
        }
        let mut seed = 0x7f4a_7c15u32;
        for _ in 0..3000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = (seed >> 8) as usize % b.len();
            b[i] ^= (seed >> 24) as u8 | 1;
            let _ = WaveSoundSet::from_bytes(&b);
        }
    }
}
