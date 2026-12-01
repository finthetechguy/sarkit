//! Built 3DS files made into Wii U files, which hold the same data in big-endian order.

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

fn retag(h: &mut FileHeader, kind: FileKind) {
    h.magic = kind.magic(Flavor::Cafe);
    h.endian = Flavor::Cafe.endian();
    h.version = cafe_version(kind);
}

/// `bytes` as a file of `flavor`: a 3DS sequence, bank, wave, wave archive or wave sound set becomes a Wii U one, and
/// any other file is returned unchanged.
pub fn convert(bytes: Vec<u8>, flavor: Flavor) -> Result<Vec<u8>, String> {
    let Some((Flavor::Ctr, kind)) = identify(&bytes) else {
        return Ok(bytes);
    };
    if flavor != Flavor::Cafe {
        return Ok(bytes);
    }
    let e = |e: sarkit_format::Error| e.to_string();
    match kind {
        FileKind::Sequence => {
            let mut f = Sequence::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header, kind);
            f.to_bytes().map_err(e)
        }
        FileKind::Bank => {
            let mut f = Bank::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header, kind);
            f.to_bytes().map_err(e)
        }
        FileKind::WaveSound => {
            let mut f = WaveSoundSet::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header, kind);
            f.to_bytes().map_err(e)
        }
        FileKind::WaveArchive => {
            let mut f = WaveArchive::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header, kind);
            for w in f.waves.iter_mut().flatten() {
                *w = convert(std::mem::take(w), flavor)?;
            }
            f.to_bytes().map_err(e)
        }
        FileKind::Wave => {
            let mut f = Wave::from_bytes(&bytes).map_err(e)?;
            retag(&mut f.header, kind);
            match f.codec() {
                // Wii U PCM16 samples are big-endian; the other codecs store bytes.
                Some(Codec::Pcm16) => f.data.chunks_exact_mut(2).for_each(|s| s.swap(0, 1)),
                Some(Codec::Pcm8 | Codec::DspAdpcm) => {}
                _ => return Err("a Wii U wave can't use this encoding".into()),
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
}
