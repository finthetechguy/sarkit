//! MIDI exports of corpus sequences match the reference exports.

use sarkit_convert::midi::{MidiExport, MidiOptions, export};
use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;
use sarkit_testkit::require_corpus;

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn run(
    dir: &std::path::Path,
    file: &str,
    name: &str,
    tweak: impl Fn(&mut MidiOptions),
) -> MidiExport {
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join(file)).unwrap()).unwrap();
    let (index, sound) = ar.sound_by_name(name).unwrap();
    let info = ar.sequence(index).unwrap();
    let bank = ResolvedBank::resolve(&ar, &sequence_banks(info, BankSelection::Primary)).unwrap();
    let seq = Sequence::from_bytes(ar.file_data(sound.file_id).unwrap()).unwrap();
    let mut options = MidiOptions::default();
    options.max_seconds = 600.0;
    // Pinned results play only the tracks set in the high half of user parameter 0.
    options.note_mask = note_mask_from_track_mask((sound.user_param() >> 16) as u16);
    options.name = name.to_string();
    tweak(&mut options);
    export(
        seq.data(),
        seq.data_endian(),
        &bank,
        info.start_offset(),
        &options,
    )
    .unwrap()
}

#[test]
fn exports_match_reference() {
    let dir = require_corpus!();
    let cases = [
        ("mset.bcsar", "BGM_CTR_MSET", 0xd13f_2165_0d9f_40e0),
        (
            "TetrisAxis/simple.bcsar",
            "SEQ_SUPER_MARIO",
            0x5fe6_faae_c154_1e69,
        ),
        (
            "MoreApps/Miiverse/CAVE_olive.bcsar",
            "BGM_CAVE_MAIN_OFFLINE",
            0xd01e_13b8_ee35_bf73,
        ),
        (
            "TomodachiLife/clone_sound.bcsar",
            "BGM_SONG_OPERA",
            0xeb21_9080_c42c_8309,
        ),
        ("HomeMenu/menu.bcsar", "BGM_CTR_HOME", 0x9785_578b_301c_686f),
    ];
    let mut failed = Vec::new();
    for (file, name, want) in cases {
        let got = fnv(&run(&dir, file, name, |o| o.variants = false).bytes);
        if got != want {
            failed.push(format!("{file} {name}: {got:#018x}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Events of one track as absolute tick and bytes.
type Track = Vec<(u64, Vec<u8>)>;

/// Reads the tracks of an SMF as (absolute tick, event bytes) lists.
fn parse(bytes: &[u8]) -> (u16, u16, Vec<Track>) {
    assert_eq!(&bytes[..4], b"MThd");
    let format = u16::from_be_bytes([bytes[8], bytes[9]]);
    let count = u16::from_be_bytes([bytes[10], bytes[11]]);
    let division = u16::from_be_bytes([bytes[12], bytes[13]]);
    let mut pos = 14;
    let mut tracks = Vec::new();
    for _ in 0..count {
        assert_eq!(&bytes[pos..pos + 4], b"MTrk");
        let len = u32::from_be_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &bytes[pos + 8..pos + 8 + len];
        pos += 8 + len;
        let (mut i, mut tick, mut running) = (0, 0u64, 0u8);
        let mut events = Vec::new();
        let vlq = |i: &mut usize| {
            let mut v = 0u64;
            loop {
                let b = body[*i];
                *i += 1;
                v = (v << 7) | u64::from(b & 0x7F);
                if b & 0x80 == 0 {
                    return v;
                }
            }
        };
        while i < body.len() {
            tick += vlq(&mut i);
            let mut status = body[i];
            if status < 0x80 {
                status = running;
            } else {
                i += 1;
            }
            let mut ev = vec![status];
            if status == 0xFF {
                ev.push(body[i]);
                i += 1;
                let n = vlq(&mut i) as usize;
                ev.extend_from_slice(&body[i..i + n]);
                i += n;
                running = 0;
            } else {
                let n = if matches!(status & 0xF0, 0xC0 | 0xD0) {
                    1
                } else {
                    2
                };
                ev.extend_from_slice(&body[i..i + n]);
                i += n;
                running = status;
            }
            events.push((tick, ev));
        }
        assert_eq!(events.last().unwrap().1, [0xFF, 0x2F]);
        tracks.push(events);
    }
    assert_eq!(pos, bytes.len());
    (format, division, tracks)
}

fn markers(track: &[(u64, Vec<u8>)]) -> Vec<(u64, u8)> {
    track
        .iter()
        .filter(|(_, e)| e[..2] == [0xFF, 0x06])
        .map(|(t, e)| (*t, e[2]))
        .collect()
}

#[test]
fn loops_ppq_and_format_1() {
    let dir = require_corpus!();
    let one = run(&dir, "mset.bcsar", "BGM_CTR_MSET", |_| {});
    let (start, end) = one.loop_marks.expect("BGM_CTR_MSET loops");
    let (format, division, tracks) = parse(&one.bytes);
    assert_eq!((format, tracks.len()), (0, 1));
    assert_eq!(
        markers(&tracks[0]),
        [(start as u64, b'['), (end as u64, b']')]
    );
    // The loop start also gets CC111.
    assert!(
        tracks[0]
            .iter()
            .any(|(t, e)| *t == start as u64 && e[0] & 0xF0 == 0xB0 && e[1] == 111)
    );

    let three = run(&dir, "mset.bcsar", "BGM_CTR_MSET", |o| o.loops = 3);
    assert_eq!(three.loop_marks, None);
    assert_eq!(three.unrolled, Some(3));
    assert_eq!(three.ticks, end + 2 * (end - start));
    assert!(markers(&parse(&three.bytes).2[0]).is_empty());

    let fine = run(&dir, "mset.bcsar", "BGM_CTR_MSET", |o| {
        o.ppq = u32::from(division) * 4
    });
    let (_, fine_div, fine_tracks) = parse(&fine.bytes);
    assert_eq!(fine_div, division * 4);
    let scaled: Track = tracks[0].iter().map(|(t, e)| (t * 4, e.clone())).collect();
    assert_eq!(fine_tracks[0], scaled);

    let multi = run(&dir, "mset.bcsar", "BGM_CTR_MSET", |o| o.format = 1);
    let (format, _, multi_tracks) = parse(&multi.bytes);
    assert_eq!(format, 1);
    assert_eq!(multi_tracks.len(), multi.tracks + 1);
    for (i, track) in multi_tracks.iter().enumerate().skip(1) {
        assert_eq!(
            track[0].1[..2],
            [0xFF, 0x03],
            "track {i} starts with its name"
        );
        let channels: std::collections::BTreeSet<u8> = track
            .iter()
            .filter(|(_, e)| e[0] < 0xF0)
            .map(|(_, e)| e[0] & 0x0F)
            .collect();
        assert_eq!(channels.len(), 1, "track {i} uses one channel");
    }
    let notes = |tracks: &[Track]| {
        tracks
            .iter()
            .flatten()
            .filter(|(_, e)| e[0] & 0xF0 == 0x90)
            .count() as u64
    };
    assert_eq!(notes(&multi_tracks), multi.notes);
    assert_eq!(notes(&tracks), one.notes);

    let bad = |o: &mut MidiOptions| o.ppq = u32::from(division) + 1;
    let ar = std::fs::read(dir.join("mset.bcsar")).unwrap();
    let ar = SoundArchive::from_bytes(&ar).unwrap();
    let (index, sound) = ar.sound_by_name("BGM_CTR_MSET").unwrap();
    let info = ar.sequence(index).unwrap();
    let bank = ResolvedBank::resolve(&ar, &sequence_banks(info, BankSelection::Primary)).unwrap();
    let seq = Sequence::from_bytes(ar.file_data(sound.file_id).unwrap()).unwrap();
    let mut options = MidiOptions::default();
    bad(&mut options);
    assert!(
        export(
            seq.data(),
            seq.data_endian(),
            &bank,
            info.start_offset(),
            &options
        )
        .is_err()
    );
}

#[test]
fn variant_exports_match_reference() {
    let dir = require_corpus!();
    let cases = [
        ("mset.bcsar", "BGM_CTR_MSET", 0, 0x77e9_8c5e_f143_e792),
        ("mset.bcsar", "BGM_CTR_MSET_NET", 1, 0xae13_edb4_cfb4_d588),
        (
            "MoreApps/Miiverse/Cave_Account.bcsar",
            "BGM_ACCOUNT_MAIN",
            0,
            0x5680_9288_cf5b_dc31,
        ),
        (
            "ARGames/cplay.bcsar",
            "BGM_FISHING",
            1,
            0x1cfc_c606_d334_2742,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            0,
            0x5e64_02cf_7c9d_0253,
        ),
    ];
    let mut failed = Vec::new();
    for (file, name, format, want) in cases {
        let got = fnv(&run(&dir, file, name, |o| o.format = format).bytes);
        if got != want {
            failed.push(format!("{file} {name}: {got:#018x}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn plan_lists_variants_and_drum_aliases() {
    let dir = require_corpus!();
    let mset = run(&dir, "mset.bcsar", "BGM_CTR_MSET", |_| {});
    let names: Vec<&str> = mset.plan.variants.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "INST_002 A120 R124",
            "INST_012 A118 D64 S0 R120 L1.2/2/20",
            "INST_012 R120",
            "INST_008 A10 R120",
            "INST_002 D20 S0 R120",
        ]
    );
    let first = &mset.plan.variants[0];
    assert_eq!((first.program, first.bank, first.preset), (2, 1, 2));
    assert_eq!(first.envelope, [120, -1, -1, 124]);
    // A second variant of the same program takes the next bank.
    assert_eq!(
        (mset.plan.variants[4].bank, mset.plan.variants[4].preset),
        (2, 2)
    );
    assert!(mset.plan.aliases.is_empty());

    // Channel 10 notes put their preset at bank 128 as well.
    let net = run(&dir, "mset.bcsar", "BGM_CTR_MSET_NET", |_| {});
    assert_eq!(net.plan.aliases.len(), 1);
    assert_eq!(net.plan.aliases[0].dst_bank, 128);
    assert_eq!(
        net.plan.aliases[0].dst_preset,
        net.plan.aliases[0].src_preset
    );

    let pure = run(&dir, "mset.bcsar", "BGM_CTR_MSET", |o| o.variants = false);
    assert!(pure.plan.variants.is_empty());
    let (_, _, tracks) = parse(&pure.bytes);
    let bank_selects = tracks[0]
        .iter()
        .filter(|(_, e)| e[0] & 0xF0 == 0xB0 && e[1] == 0)
        .count();
    assert_eq!(bank_selects, 0, "a pure export never changes bank");
}
