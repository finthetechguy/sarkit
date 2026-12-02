//! Built 3DS files made into Wii U or Switch files, which hold the same data with an `F` magic.

use sarkit_convert::asm::assemble_for;
use sarkit_convert::mml::listing;
use sarkit_format::wav::Codec;
use sarkit_format::{
    Bank, Endian, FileHeader, FileKind, Flavor, Sequence, Wave, WaveArchive, WaveSoundSet,
};

/// The version each Wii U file kind is written with, as the Wii U system titles store it.
pub fn cafe_version(kind: FileKind) -> u32 {
    match kind {
        FileKind::SoundArchive => 0x0002_0000,
        FileKind::Wave => 0x0001_0100,
        FileKind::Stream => 0x0003_0000,
        _ => 0x0001_0000,
    }
}

/// The version each Switch file kind is written with, as the Switch system titles store it.
pub fn nx_version(kind: FileKind) -> u32 {
    match kind {
        FileKind::SoundArchive => 0x0002_0600,
        FileKind::Sequence => 0x0002_0000,
        FileKind::WaveSound => 0x0001_0100,
        FileKind::Wave => 0x0001_0200,
        FileKind::Stream => 0x0004_0000,
        _ => 0x0001_0000,
    }
}

/// The version each file kind of `flavor` is written with; 3DS files keep the version they were built with.
pub fn file_version(flavor: Flavor, kind: FileKind) -> Option<u32> {
    match flavor {
        Flavor::Cafe => Some(cafe_version(kind)),
        Flavor::Nx => Some(nx_version(kind)),
        _ => None,
    }
}

/// The family and kind of a file, from its magic and byte order mark.
pub fn identify(bytes: &[u8]) -> Option<(Flavor, FileKind)> {
    let magic: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    let endian = match bytes.get(4..6)? {
        [0xff, 0xfe] => Endian::Little,
        [0xfe, 0xff] => Endian::Big,
        _ => return None,
    };
    Some((Flavor::detect(magic, endian)?, FileKind::from_magic(magic)?))
}

fn retag(h: &mut FileHeader, kind: FileKind, flavor: Flavor, version: u32) {
    h.magic = kind.magic(flavor);
    h.endian = flavor.endian();
    h.version = version;
}

/// `bytes` as a file of `flavor`: a 3DS sequence, bank, wave, wave archive or wave sound set becomes a Wii U or
/// Switch one, and any other file is returned unchanged.
pub fn convert(bytes: Vec<u8>, flavor: Flavor) -> Result<Vec<u8>, String> {
    let Some((Flavor::Ctr, kind)) = identify(&bytes) else {
        return Ok(bytes);
    };
    let Some(version) = file_version(flavor, kind) else {
        return Ok(bytes);
    };
    let retag = |h: &mut FileHeader| retag(h, kind, flavor, version);
    let e = |e: sarkit_format::Error| e.to_string();
    match kind {
        FileKind::Sequence => {
            let mut f = Sequence::from_bytes(&bytes).map_err(e)?;
            let endian = flavor.sequence_data_endian();
            if endian != f.data_endian() {
                // The operands change byte order, so the bytecode is listed and assembled again.
                f = assemble_for(&listing(&f), endian)
                    .map_err(|e| e.to_string())?
                    .to_sequence_for(flavor);
            }
            retag(&mut f.header);
            f.to_bytes().map_err(e)
        }
        FileKind::Bank => {
            let mut f = Bank::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header);
            f.to_bytes().map_err(e)
        }
        FileKind::WaveSound => {
            let mut f = WaveSoundSet::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header);
            f.to_bytes().map_err(e)
        }
        FileKind::WaveArchive => {
            let mut f = WaveArchive::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header);
            for w in f.waves.iter_mut().flatten() {
                *w = convert(std::mem::take(w), flavor)?;
            }
            f.to_bytes().map_err(e)
        }
        FileKind::Wave => {
            let mut f = Wave::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header);
            match f.codec() {
                // Wii U PCM16 samples are big-endian; the other codecs store bytes.
                Some(Codec::Pcm16) if flavor == Flavor::Cafe => {
                    f.data.chunks_exact_mut(2).for_each(|s| s.swap(0, 1))
                }
                Some(Codec::Pcm16 | Codec::Pcm8 | Codec::DspAdpcm) => {}
                _ => return Err("a Wii U or Switch wave can't use this encoding".into()),
            }
            f.to_bytes().map_err(e)
        }
        _ => Ok(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sarkit_format::wav::WaveSpec;

    #[test]
    fn a_3ds_wave_becomes_the_wii_u_one() {
        let samples: Vec<i16> = (0..300).map(|i| (i * 97 % 2000 - 1000) as i16).collect();
        for codec in [Codec::Pcm16, Codec::DspAdpcm] {
            let mut spec = WaveSpec::sound_maker(vec![&samples], codec, 32000);
            let ctr = Wave::build(&spec).unwrap().to_bytes().unwrap();
            spec.flavor = Flavor::Cafe;
            spec.version = cafe_version(FileKind::Wave);
            let cafe = Wave::build(&spec).unwrap().to_bytes().unwrap();
            assert_eq!(convert(ctr, Flavor::Cafe).unwrap(), cafe, "{codec:?}");
        }
    }

    #[test]
    fn a_3ds_sequence_gets_little_endian_operands_on_switch() {
        let text = "main:\n    tempo 120\n    jump main\n";
        let ctr = sarkit_convert::asm::assemble(text).unwrap().to_sequence();
        let nx = convert(ctr.to_bytes().unwrap(), Flavor::Nx).unwrap();
        let seq = Sequence::from_bytes(&nx).unwrap();
        assert_eq!(&nx[..6], b"FSEQ\xff\xfe");
        assert_eq!(seq.header.version, nx_version(FileKind::Sequence));
        // `tempo 120` then `jump` to offset 0.
        assert_eq!(
            &seq.data()[..8],
            &[0xe1, 0x78, 0x00, 0x89, 0x00, 0x00, 0x00, 0xff]
        );
    }

    #[test]
    fn a_3ds_wave_becomes_the_switch_one() {
        let samples: Vec<i16> = (0..300).map(|i| (i * 97 % 2000 - 1000) as i16).collect();
        for codec in [Codec::Pcm8, Codec::Pcm16, Codec::DspAdpcm] {
            let mut spec = WaveSpec::sound_maker(vec![&samples], codec, 48000);
            let ctr = Wave::build(&spec).unwrap().to_bytes().unwrap();
            spec.flavor = Flavor::Nx;
            spec.version = nx_version(FileKind::Wave);
            let nx = Wave::build(&spec).unwrap().to_bytes().unwrap();
            assert_eq!(convert(ctr, Flavor::Nx).unwrap(), nx, "{codec:?}");
        }
    }
}
