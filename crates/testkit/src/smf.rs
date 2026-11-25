//! Structural checks of Standard MIDI Files.

use std::collections::{BTreeMap, VecDeque};

/// What a valid MIDI file holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmfSummary {
    /// SMF format.
    pub format: u16,
    /// Ticks per quarter note.
    pub division: u16,
    /// Number of tracks.
    pub tracks: usize,
    /// Note-ons paired with a note-off.
    pub notes: usize,
}

fn vlq(d: &[u8], p: &mut usize) -> Result<u32, String> {
    let mut v = 0u32;
    for _ in 0..4 {
        let b = *d
            .get(*p)
            .ok_or("variable-length number runs past the track end")?;
        *p += 1;
        v = (v << 7) | u32::from(b & 0x7F);
        if b < 0x80 {
            return Ok(v);
        }
    }
    Err("variable-length number is longer than 4 bytes".into())
}

/// Checks chunk framing, variable-length numbers, running status, the end-of-track event, and that note-ons and note-offs pair up.
pub fn validate(d: &[u8]) -> Result<SmfSummary, Vec<String>> {
    let mut problems = Vec::new();
    if d.len() < 14 || &d[..4] != b"MThd" {
        return Err(vec!["no MThd header".into()]);
    }
    let header_len = u32::from_be_bytes(d[4..8].try_into().unwrap()) as usize;
    let format = u16::from_be_bytes([d[8], d[9]]);
    let count = u16::from_be_bytes([d[10], d[11]]);
    let division = u16::from_be_bytes([d[12], d[13]]);
    if header_len != 6 {
        problems.push(format!("MThd length is {header_len}, not 6"));
    }
    if division & 0x8000 != 0 {
        problems.push("SMPTE division".into());
    }
    if format > 2 {
        problems.push(format!("unknown format {format}"));
    }
    if format == 0 && count != 1 {
        problems.push(format!("format 0 file has {count} tracks"));
    }
    // Note-ons waiting for their note-off, per channel and key, across all tracks.
    let mut events: Vec<(u64, bool, u8, u8)> = Vec::new();
    let mut p = 8 + header_len;
    for t in 0..count {
        if d.get(p..p + 4) != Some(b"MTrk") {
            problems.push(format!("track {t}: no MTrk at {p:#x}"));
            return Err(problems);
        }
        let len = u32::from_be_bytes(d[p + 4..p + 8].try_into().unwrap()) as usize;
        p += 8;
        let end = p + len;
        if end > d.len() {
            problems.push(format!("track {t}: chunk runs past the end of the file"));
            return Err(problems);
        }
        let body = &d[..end];
        let (mut tick, mut running, mut ended) = (0u64, 0u8, false);
        let mut q = p;
        let result: Result<(), String> = (|| {
            while q < end {
                tick += u64::from(vlq(body, &mut q)?);
                let s = *body.get(q).ok_or("event runs past the track end")?;
                if ended {
                    return Err("events after the end of track".into());
                }
                match s {
                    0xFF => {
                        let kind = *body.get(q + 1).ok_or("meta runs past the track end")?;
                        q += 2;
                        let n = vlq(body, &mut q)? as usize;
                        if q + n > end {
                            return Err("meta runs past the track end".into());
                        }
                        q += n;
                        if kind == 0x2F {
                            if n != 0 {
                                return Err("end of track has data".into());
                            }
                            ended = true;
                        }
                        running = 0;
                    }
                    0xF0 | 0xF7 => {
                        q += 1;
                        let n = vlq(body, &mut q)? as usize;
                        q += n;
                        running = 0;
                    }
                    _ => {
                        if s & 0x80 != 0 {
                            if s >= 0xF0 {
                                return Err(format!("system message {s:#04x} in a file"));
                            }
                            running = s;
                            q += 1;
                        } else if running == 0 {
                            return Err("data byte with no running status".into());
                        }
                        let n = if matches!(running & 0xF0, 0xC0 | 0xD0) {
                            1
                        } else {
                            2
                        };
                        let data = body.get(q..q + n).ok_or("event runs past the track end")?;
                        if data.iter().any(|&b| b >= 0x80) {
                            return Err("data byte above 127".into());
                        }
                        let ch = running & 0x0F;
                        match running & 0xF0 {
                            0x90 if data[1] > 0 => events.push((tick, true, ch, data[0])),
                            0x80 | 0x90 => events.push((tick, false, ch, data[0])),
                            _ => {}
                        }
                        q += n;
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            problems.push(format!("track {t}: {e}"));
        } else if !ended {
            problems.push(format!("track {t}: no end of track"));
        }
        p = end;
    }
    if p != d.len() {
        problems.push(format!("{} bytes after the last track", d.len() - p));
    }
    // Ties at the same tick keep file order, as players read them.
    events.sort_by_key(|e| e.0);
    let mut open: BTreeMap<(u8, u8), VecDeque<u64>> = BTreeMap::new();
    let (mut notes, mut stray) = (0, 0);
    for (tick, on, ch, key) in events {
        let q = open.entry((ch, key)).or_default();
        if on {
            q.push_back(tick);
        } else if q.pop_front().is_some() {
            notes += 1;
        } else {
            stray += 1;
        }
    }
    let unreleased: usize = open.values().map(VecDeque::len).sum();
    if unreleased > 0 {
        problems.push(format!("{unreleased} note-ons never released"));
    }
    if stray > 0 {
        problems.push(format!("{stray} note-offs with no note-on"));
    }
    if problems.is_empty() {
        Ok(SmfSummary {
            format,
            division,
            tracks: usize::from(count),
            notes,
        })
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(format: u16, tracks: &[&[u8]]) -> Vec<u8> {
        let mut d = b"MThd\0\0\0\x06".to_vec();
        d.extend_from_slice(&format.to_be_bytes());
        d.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
        d.extend_from_slice(&96u16.to_be_bytes());
        for t in tracks {
            d.extend_from_slice(b"MTrk");
            d.extend_from_slice(&(t.len() as u32).to_be_bytes());
            d.extend_from_slice(t);
        }
        d
    }

    const EOT: [u8; 4] = [0, 0xFF, 0x2F, 0];

    #[test]
    fn accepts_running_status_and_counts_notes() {
        let t = [&[0, 0x90, 60, 100, 0x60, 60, 0][..], &EOT].concat();
        let s = validate(&file(0, &[&t])).unwrap();
        assert_eq!((s.format, s.division, s.tracks, s.notes), (0, 96, 1, 1));
    }

    #[test]
    fn finds_problems() {
        let no_end = [0, 0x90, 60, 100, 0, 0x80, 60, 0];
        assert!(validate(&file(0, &[&no_end])).unwrap_err()[0].contains("no end of track"));
        let orphan = [&[0, 60, 100][..], &EOT].concat();
        assert!(validate(&file(0, &[&orphan])).unwrap_err()[0].contains("running status"));
        let held = [&[0, 0x90, 60, 100][..], &EOT].concat();
        assert!(validate(&file(0, &[&held])).unwrap_err()[0].contains("never released"));
        let after = [&EOT[..], &[0, 0x90, 60, 0]].concat();
        assert!(validate(&file(0, &[&after])).unwrap_err()[0].contains("after the end"));
        let two = validate(&file(0, &[&EOT, &EOT])).unwrap_err();
        assert!(two[0].contains("format 0 file has 2 tracks"));
        let mut short = file(1, &[&EOT]);
        short.truncate(short.len() - 1);
        assert!(validate(&short).unwrap_err()[0].contains("past the end"));
    }
}
