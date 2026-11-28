//! The C interface on the synthetic archive.

use std::ffi::{CStr, c_char};
use std::ptr;

use sarkit_ffi::*;

fn bytes() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/synthetic/synthetic.bcsar"
    );
    std::fs::read(path).unwrap()
}

fn load() -> *mut SarkitArchive {
    let data = bytes();
    let mut archive = ptr::null_mut();
    assert_eq!(
        unsafe { sarkit_archive_load(data.as_ptr(), data.len(), &mut archive) },
        SARKIT_OK
    );
    archive
}

fn text(p: *const c_char) -> String {
    assert!(!p.is_null());
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned()
}

#[test]
fn lists_and_finds_sounds() {
    let archive = load();
    unsafe {
        assert_eq!(sarkit_archive_sound_count(archive), 1);
        assert_eq!(text(sarkit_archive_sound_name(archive, 0)), "SEQ_SHORT");
        assert!(sarkit_archive_sound_name(archive, 1).is_null());
        let mut kind = 99;
        assert_eq!(sarkit_archive_sound_kind(archive, 0, &mut kind), SARKIT_OK);
        assert_eq!(kind, SARKIT_SOUND_SEQUENCE);
        let mut index = 99;
        assert_eq!(
            sarkit_archive_find_sound(archive, c"SEQ_SHORT".as_ptr(), &mut index),
            SARKIT_OK
        );
        assert_eq!(index, 0);
        assert_eq!(
            sarkit_archive_find_sound(archive, c"BANK_SINE".as_ptr(), &mut index),
            SARKIT_ERROR_NOT_FOUND
        );
        assert!(text(sarkit_last_error()).contains("BANK_SINE"));
        sarkit_archive_free(archive);
    }
}

#[test]
fn bad_input_gives_errors() {
    let mut archive = ptr::null_mut();
    unsafe {
        assert_eq!(
            sarkit_archive_load(b"junk".as_ptr(), 4, &mut archive),
            SARKIT_ERROR_INVALID_ARCHIVE
        );
        assert!(archive.is_null());
        assert_eq!(
            sarkit_archive_load(ptr::null(), 4, &mut archive),
            SARKIT_ERROR_NULL_POINTER
        );
        assert_eq!(sarkit_archive_sound_count(ptr::null()), 0);
        sarkit_archive_free(ptr::null_mut());
        sarkit_engine_free(ptr::null_mut());
        assert_eq!(
            sarkit_engine_render(ptr::null_mut(), ptr::null_mut(), 0),
            SARKIT_ERROR_NULL_POINTER
        );
    }
    assert_eq!(text(sarkit_status_string(SARKIT_OK)), "ok");
    assert_eq!(text(sarkit_status_string(-1)), "unknown status");

    let archive = load();
    let mut engine = ptr::null_mut();
    let mut config = sarkit_config_default();
    config.master = 9;
    unsafe {
        assert_eq!(
            sarkit_engine_new(archive, &config, &mut engine),
            SARKIT_ERROR_INVALID_ARGUMENT
        );
        config = sarkit_config_default();
        config.sample_rate = 0;
        assert_eq!(
            sarkit_engine_new(archive, &config, &mut engine),
            SARKIT_ERROR_INVALID_ARGUMENT
        );
        assert!(engine.is_null());
        sarkit_archive_free(archive);
    }
}

#[test]
fn plays_and_controls_a_sound() {
    let archive = load();
    let mut engine = ptr::null_mut();
    unsafe {
        assert_eq!(
            sarkit_engine_new(archive, ptr::null(), &mut engine),
            SARKIT_OK
        );
        sarkit_archive_free(archive);

        let mut h = 0;
        assert_eq!(sarkit_engine_play(engine, 0, &mut h), SARKIT_OK);
        assert_eq!(
            sarkit_engine_play(engine, 5, &mut h),
            SARKIT_ERROR_PLAY_FAILED
        );
        assert_eq!(sarkit_engine_state(engine, h), SARKIT_STATE_PLAYING);

        let mut buf = vec![0.0f32; 2 * 4800];
        assert_eq!(
            sarkit_engine_render(engine, buf.as_mut_ptr(), 4800),
            SARKIT_OK
        );
        assert!(buf.iter().any(|&x| x != 0.0));

        assert_eq!(sarkit_engine_set_variable(engine, h, 3, 7), SARKIT_OK);
        let mut v = 0;
        assert_eq!(sarkit_engine_variable(engine, h, 3, &mut v), SARKIT_OK);
        assert_eq!(v, 7);
        assert_eq!(
            sarkit_engine_set_variable(engine, h, 16, 1),
            SARKIT_ERROR_NOT_FOUND
        );
        assert_eq!(sarkit_engine_set_global_variable(engine, 2, -5), SARKIT_OK);
        assert_eq!(sarkit_engine_global_variable(engine, 2, &mut v), SARKIT_OK);
        assert_eq!(v, -5);

        sarkit_engine_set_volume(engine, h, 0.5);
        sarkit_engine_set_pitch(engine, h, 2.0);
        sarkit_engine_set_pan(engine, h, -1.0);
        sarkit_engine_set_tempo_ratio(engine, h, 1.5);
        sarkit_engine_set_track_volume(engine, h, 1, 0.5);
        sarkit_engine_pause(engine, h);
        assert_eq!(sarkit_engine_state(engine, h), SARKIT_STATE_PAUSED);
        sarkit_engine_resume(engine, h);
        sarkit_engine_stop(engine, h, 0);
        assert_eq!(sarkit_engine_state(engine, h), SARKIT_STATE_STOPPED);
        sarkit_engine_stop_all(engine);
        sarkit_engine_free(engine);
    }
}
