//! `Engine::render` must not allocate once every sound has started.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use sarkit_engine::{
    Engine, EngineConfig, FileStream, MasterMode, MemorySource, MemoryStream, PlayOptions, Quality,
};
use sarkit_format::common::OptionParams;
use sarkit_format::sar::info::{FileInfo, FileLocation, SoundDetail, WaveSoundInfo};
use sarkit_format::{SoundArchive, Stream};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

fn count() {
    if COUNTING.with(Cell::get) {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: every call goes straight to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc` contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc` contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc` contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller upholds the `GlobalAlloc` contract.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Heap calls made by `f` on this thread.
fn allocations(f: impl FnOnce()) -> usize {
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.load(Ordering::Relaxed) - before
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/fixtures/synthetic/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

/// The synthetic archive with a wave sound added as sound 1, read from an external file.
fn archive() -> (SoundArchive, MemorySource) {
    let ar = SoundArchive::from_bytes(&fixture("synthetic.bcsar")).unwrap();
    let mut info = ar.info().clone();
    let mut files = ar.files().clone();
    info.files.push(FileInfo {
        location: FileLocation::External(b"wsd/sine.bcwsd\0".to_vec()),
        location_reserved: 0,
        options: OptionParams::default(),
        tail: vec![],
    });
    files.slots.push(None);
    let mut wave = info.sounds[0].clone();
    wave.file_id = info.files.len() as u32 - 1;
    wave.detail = SoundDetail::Wave(WaveSoundInfo {
        index: 0,
        alloc_track_count: 1,
        options: OptionParams::default(),
    });
    info.sounds.push(wave);
    let ar =
        SoundArchive::from_parts(ar.header().clone(), ar.strg().cloned(), info, files).unwrap();
    let mut source = MemorySource::new();
    source.insert("wsd/sine.bcwsd", fixture("sine.bcwsd"));
    source.insert("strm/sine.bcstm", fixture("sine.bcstm"));
    (ar, source)
}

fn check(quality: Quality, master: Option<MasterMode>) {
    let (ar, source) = archive();
    let config = EngineConfig {
        master,
        ..EngineConfig::with_quality(quality)
    };
    let mut e = Engine::new(ar, config);
    e.set_player_limit(0, 4);
    let read_ahead = FileStream::open(Box::new(source.clone()), "strm/sine.bcstm").unwrap();
    e.set_file_source(Box::new(source));
    let seq = e.play(0).unwrap();
    let wave = e.play(1).unwrap();
    let stream = Stream::from_bytes(&fixture("sine.bcstm")).unwrap();
    let stream = e
        .play_stream(Box::new(MemoryStream::new(stream)), PlayOptions::default())
        .unwrap();
    e.set_pitch(stream, 1.3);
    e.fade_out(stream, 2000);
    // Read block by block through the file source, a block ahead.
    let file_stream = e
        .play_stream(Box::new(read_ahead), PlayOptions::default())
        .unwrap();
    e.set_pitch(file_stream, 0.7);
    // Odd block sizes cross ticks, fade steps and stream blocks at many places.
    let mut out = vec![0.0f32; 2 * 331];
    for _ in 0..20 {
        e.render(&mut out);
    }
    let n = allocations(|| {
        for _ in 0..200 {
            e.render(&mut out);
        }
    });
    for h in [seq, wave, stream, file_stream] {
        assert!(e.is_active(h), "{quality:?}: {h:?} ended too soon");
    }
    assert!(out.iter().any(|&s| s != 0.0));
    assert!(
        e.active_voices() >= 2,
        "{quality:?}: sequence or wave sound is silent"
    );
    assert_eq!(n, 0, "{quality:?} {master:?}: render allocated {n} times");
}

#[test]
fn render_does_not_allocate() {
    for quality in [Quality::High, Quality::Hardware] {
        for master in [
            None,
            Some(MasterMode::Hard),
            Some(MasterMode::Tanh),
            Some(MasterMode::Limit),
        ] {
            check(quality, master);
        }
    }
}
