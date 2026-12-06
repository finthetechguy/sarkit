//! Stream sound settings: the track mask, the tracks with their channels, the pitch, the sends and the prefetch file.

use alloc::vec::Vec;

use crate::common::{Flavor, Reference, type_id};
use crate::error::{ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::Writer;
use crate::wsd::Sends;

/// Size of the header of the long form.
const LONG_HEADER: u32 = 0x24;

/// Size of the header of the table form.
const TABLE_HEADER: u32 = 0x10;

/// The layout of stream sound settings, which depends on the family and archive version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamSettingsForm {
    /// Track mask, channel count and a zero word.
    Plain,
    /// Track mask, channel count and a track table, as in Wii U archives before 2.2.0.
    Table,
    /// A 0x24-byte header with pitch, sends and prefetch file, then the track table, as in Wii U and Switch archives
    /// from 2.2.0.
    Long,
}

impl StreamSettingsForm {
    /// The form that builds of `flavor` and version `major.minor` write; 3DS builds keep the plain form.
    pub fn of(flavor: Flavor, major: u8, minor: u8) -> Self {
        match flavor {
            Flavor::Ctr => StreamSettingsForm::Plain,
            _ if (major, minor) >= (2, 2) => StreamSettingsForm::Long,
            _ => StreamSettingsForm::Table,
        }
    }
}

/// One track of a stream sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamTrackSettings {
    /// Volume, 0 to 127.
    pub volume: u8,
    /// Pan, 0 (left) to 127 (right).
    pub pan: u8,
    /// Surround pan.
    pub surround_pan: u8,
    /// Flags; bit 0 skips the front channels' effects.
    pub flags: u8,
    /// The stream channels the track plays.
    pub channels: Vec<u8>,
    /// Low-pass cut-off; only the long form has it.
    pub lpf: u8,
    /// Kind of biquad filter; only the long form has it.
    pub biquad_type: u8,
    /// Biquad strength; only the long form has it.
    pub biquad: u8,
    /// Send levels; only the long form has them.
    pub sends: Sends,
}

impl StreamTrackSettings {
    /// A track that plays `channels` with no filter and the usual levels.
    pub fn new(channels: Vec<u8>) -> Self {
        StreamTrackSettings {
            volume: 127,
            pan: 64,
            surround_pan: 0,
            flags: 0,
            channels,
            lpf: 64,
            biquad_type: 0,
            biquad: 0,
            sends: default_sends(),
        }
    }
}

/// Full main send and no effect sends.
pub fn default_sends() -> Sends {
    Sends {
        main: 127,
        fx_count: 0,
        fx: [0; 6],
    }
}

/// The settings of a stream sound.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamSettings {
    /// Bit `n` set means track `n` plays.
    pub track_mask: u16,
    /// Number of channels.
    pub channels: u16,
    /// The tracks; empty in the plain form.
    pub tracks: Vec<StreamTrackSettings>,
    /// Pitch ratio; only the long form has it.
    pub pitch: f32,
    /// Send levels of the whole sound; only the long form has them.
    pub sends: Sends,
    /// File ID of the prefetch data; only the long form has it.
    pub prefetch_file: Option<u32>,
}

fn read_sends(r: &Reader<'_>, at: usize) -> Result<Sends> {
    let mut r = r.at(at)?;
    Ok(Sends {
        main: r.u8()?,
        fx_count: r.u8()?,
        fx: r.array()?,
    })
}

fn write_sends(w: &mut Writer, s: &Sends) {
    w.u8(s.main);
    w.u8(s.fx_count);
    w.bytes(&s.fx);
}

fn target(r: &Reader<'_>, reference: Reference, base: usize) -> Result<usize> {
    reference
        .target(base)
        .ok_or_else(|| r.error(ErrorKind::Invalid("null reference in stream settings")))
}

impl StreamSettings {
    /// Settings with one track per entry of `tracks`, each the number of channels it plays, in order.
    pub fn with_tracks(tracks: &[u16]) -> Self {
        let mut next = 0u8;
        let tracks: Vec<StreamTrackSettings> = tracks
            .iter()
            .map(|&n| {
                let first = next;
                next = next.saturating_add(n as u8);
                StreamTrackSettings::new((first..next).collect())
            })
            .collect();
        StreamSettings {
            track_mask: ((1u32 << tracks.len().min(16)) - 1) as u16,
            channels: u16::from(next),
            tracks,
            pitch: 1.0,
            sends: default_sends(),
            prefetch_file: None,
        }
    }

    /// Reads settings in `endian`, the byte order of their archive, and says which form they have.
    pub fn read(raw: &[u8], endian: Endian) -> Result<(Self, StreamSettingsForm)> {
        let mut r = Reader::new(raw, endian);
        let track_mask = r.u16()?;
        let channels = r.u16()?;
        let mut settings = StreamSettings {
            track_mask,
            channels,
            tracks: Vec::new(),
            pitch: 1.0,
            sends: default_sends(),
            prefetch_file: None,
        };
        if r.remaining() < Reference::SIZE {
            return Ok((settings, StreamSettingsForm::Plain));
        }
        let table = Reference::read(&mut r)?;
        if table.type_id != type_id::REFERENCE_TABLE || table.is_null() {
            return Ok((settings, StreamSettingsForm::Plain));
        }
        let long = table.offset >= LONG_HEADER;
        if long {
            settings.pitch = r.f32()?;
            let sends = Reference::read(&mut r)?;
            settings.sends = read_sends(&r, target(&r, sends, 0)?)?;
            Reference::read(&mut r)?;
            settings.prefetch_file = Some(r.u32()?).filter(|&id| id != u32::MAX);
        }
        let start = target(&r, table, 0)?;
        let mut t = r.at(start)?;
        let count = t.u32()? as usize;
        let count = t.check_count(count, Reference::SIZE)?;
        for _ in 0..count {
            let at = target(&r, Reference::read(&mut t)?, start)?;
            let mut k = r.at(at)?;
            let mut track = StreamTrackSettings::new(Vec::new());
            track.volume = k.u8()?;
            track.pan = k.u8()?;
            track.surround_pan = k.u8()?;
            track.flags = k.u8()?;
            let list = target(&r, Reference::read(&mut k)?, at)?;
            if long {
                let sends = target(&r, Reference::read(&mut k)?, at)?;
                track.lpf = k.u8()?;
                track.biquad_type = k.u8()?;
                track.biquad = k.u8()?;
                track.sends = read_sends(&r, sends)?;
            }
            let mut c = r.at(list)?;
            let n = c.u32()? as usize;
            track.channels = c.bytes(n)?.to_vec();
            settings.tracks.push(track);
        }
        let form = match long {
            true => StreamSettingsForm::Long,
            false => StreamSettingsForm::Table,
        };
        Ok((settings, form))
    }

    /// The settings in `form`, in `endian`, the byte order of their archive.
    pub fn to_bytes(&self, form: StreamSettingsForm, endian: Endian) -> Vec<u8> {
        let mut w = Writer::new(endian);
        w.u16(self.track_mask);
        w.u16(self.channels);
        let header = match form {
            StreamSettingsForm::Plain => {
                w.u32(0);
                return w.into_inner();
            }
            StreamSettingsForm::Table => TABLE_HEADER,
            StreamSettingsForm::Long => LONG_HEADER,
        };
        let long = form == StreamSettingsForm::Long;
        // Each track: 4 bytes, its references and filters, the channel list and its sends.
        let list_size = |t: &StreamTrackSettings| 4 + t.channels.len().next_multiple_of(4) as u32;
        let head = if long { 0x18 } else { 0x0c };
        let track_size = |t: &StreamTrackSettings| head + list_size(t) + if long { 8 } else { 0 };
        let table_size = 4 + Reference::SIZE as u32 * self.tracks.len() as u32;
        let end = header + table_size + self.tracks.iter().map(track_size).sum::<u32>();
        Reference::new(type_id::REFERENCE_TABLE, header).write(&mut w);
        if long {
            w.f32(self.pitch);
            Reference::new(type_id::SEND_INFO, end).write(&mut w);
            Reference::NULL.write(&mut w);
            w.u32(self.prefetch_file.unwrap_or(u32::MAX));
        } else {
            w.u32(0);
        }
        w.u32(self.tracks.len() as u32);
        let mut at = table_size;
        for t in &self.tracks {
            Reference::new(type_id::STREAM_TRACK_INFO, at).write(&mut w);
            at += track_size(t);
        }
        for t in &self.tracks {
            w.u8(t.volume);
            w.u8(t.pan);
            w.u8(t.surround_pan);
            w.u8(t.flags);
            Reference::new(type_id::BYTE_TABLE, head).write(&mut w);
            if long {
                Reference::new(type_id::SEND_INFO, head + list_size(t)).write(&mut w);
                w.u8(t.lpf);
                w.u8(t.biquad_type);
                w.u8(t.biquad);
                w.u8(0);
            }
            w.u32(t.channels.len() as u32);
            w.bytes(&t.channels);
            w.align(4, 0);
            if long {
                write_sends(&mut w, &t.sends);
            }
        }
        if long {
            write_sends(&mut w, &self.sends);
        }
        w.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Two tracks of two channels in the long form, as a Switch 2.4.0 archive stores them.
    const LONG: [u8; 144] = [
        0x03, 0x00, 0x04, 0x00, 0x01, 0x01, 0x00, 0x00, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80,
        0x3f, 0x0f, 0x22, 0x00, 0x00, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff,
        0xff, 0xff, 0x18, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x0e, 0x22, 0x00, 0x00, 0x14,
        0x00, 0x00, 0x00, 0x0e, 0x22, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x7f, 0x40, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00, 0x0f, 0x22, 0x00, 0x00, 0x20, 0x00, 0x00,
        0x00, 0x40, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x7f, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7f, 0x40, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x18,
        0x00, 0x00, 0x00, 0x0f, 0x22, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00,
        0x02, 0x00, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// Two tracks of two channels in the table form, as a Wii U 2.0.0 archive stores them.
    const TABLE: [u8; 76] = [
        0x00, 0x03, 0x00, 0x04, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x22, 0x0e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x22, 0x0e,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x17, 0x40, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x7f, 0x40, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x02, 0x02, 0x03, 0x00,
        0x00,
    ];

    #[test]
    fn long_form_round_trips() {
        let (s, form) = StreamSettings::read(&LONG, Endian::Little).unwrap();
        assert_eq!(form, StreamSettingsForm::Long);
        assert_eq!(s.prefetch_file, Some(0x18));
        assert_eq!(s.tracks.len(), 2);
        assert_eq!(s.tracks[1].channels, [2, 3]);
        assert_eq!(s.tracks[0].lpf, 64);
        assert_eq!(s.to_bytes(form, Endian::Little), LONG);
        let mut built = StreamSettings::with_tracks(&[2, 2]);
        built.prefetch_file = Some(0x18);
        assert_eq!(built, s);
    }

    #[test]
    fn table_form_round_trips() {
        let (s, form) = StreamSettings::read(&TABLE, Endian::Big).unwrap();
        assert_eq!(form, StreamSettingsForm::Table);
        assert_eq!(s.tracks[0].volume, 0x17);
        assert_eq!(s.tracks[1].channels, [2, 3]);
        assert_eq!(s.prefetch_file, None);
        assert_eq!(s.to_bytes(form, Endian::Big), TABLE);
    }

    #[test]
    fn plain_form_has_no_tracks() {
        let raw = [1, 0, 2, 0, 0, 0, 0, 0];
        let (s, form) = StreamSettings::read(&raw, Endian::Little).unwrap();
        assert_eq!(form, StreamSettingsForm::Plain);
        assert!(s.tracks.is_empty());
        assert_eq!(s.to_bytes(form, Endian::Little), raw);
        let one = StreamSettings::with_tracks(&[3]);
        assert_eq!((one.track_mask, one.channels), (1, 3));
        assert_eq!(one.tracks[0].channels, vec![0, 1, 2]);
    }

    #[test]
    fn forms_follow_the_version() {
        assert_eq!(
            StreamSettingsForm::of(Flavor::Ctr, 2, 4),
            StreamSettingsForm::Plain
        );
        assert_eq!(
            StreamSettingsForm::of(Flavor::Cafe, 2, 0),
            StreamSettingsForm::Table
        );
        assert_eq!(
            StreamSettingsForm::of(Flavor::Cafe, 2, 2),
            StreamSettingsForm::Long
        );
        assert_eq!(
            StreamSettingsForm::of(Flavor::Nx, 2, 4),
            StreamSettingsForm::Long
        );
    }
}
