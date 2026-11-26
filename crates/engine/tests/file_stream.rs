//! Streams read block by block through a file source; needs no corpus.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sarkit_engine::{
    Engine, EngineConfig, FileError, FileSource, FileStream, MemorySource, MemoryStream,
    PlayOptions, StreamSource,
};
use sarkit_format::common::OptionParams;
use sarkit_format::sar::info::{FileInfo, FileLocation, SoundDetail};
use sarkit_format::stm::StreamHeader;
use sarkit_format::{SoundArchive, Stream};

const PATH: &str = "stream/sine.bcstm";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/fixtures/synthetic/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

/// The synthetic stream with its loop starting mid-block.
fn stream() -> Stream {
    let mut s = Stream::from_bytes(&fixture("sine.bcstm")).unwrap();
    s.info.loop_start = 1000;
    s
}

/// What a [`Probe`] saw.
#[derive(Debug, Default)]
struct Log {
    /// Every read answered, as offset and length.
    reads: Vec<(u64, usize)>,
    /// Reads of sample data asked for, answered or not.
    data_calls: usize,
    data_offset: u64,
}

impl Log {
    /// Lengths of the reads that started in the sample data.
    fn data_reads(&self) -> Vec<usize> {
        self.reads
            .iter()
            .filter(|r| r.0 >= self.data_offset)
            .map(|r| r.1)
            .collect()
    }
}

/// A file source over memory that logs reads of sample data and can answer them with `NotReady`.
#[derive(Clone)]
struct Probe {
    inner: MemorySource,
    data_offset: u64,
    log: Arc<Mutex<Log>>,
    /// Answers `NotReady` to the sample data read with this call number.
    busy: Arc<dyn Fn(usize) -> bool + Send + Sync>,
    /// Hands out sources of its own, as [`FileSource::open`] allows.
    can_open: bool,
}

impl Probe {
    fn new(bytes: Vec<u8>, busy: impl Fn(usize) -> bool + Send + Sync + 'static) -> Self {
        let data_offset = u64::from(
            StreamHeader::from_prefix(&bytes[..StreamHeader::prefix_len(&bytes).unwrap()])
                .unwrap()
                .data_offset,
        );
        let mut inner = MemorySource::new();
        inner.insert(PATH, bytes);
        Self {
            inner,
            data_offset,
            log: Arc::new(Mutex::new(Log {
                data_offset,
                ..Log::default()
            })),
            busy: Arc::new(busy),
            can_open: true,
        }
    }
}

impl FileSource for Probe {
    fn size(&mut self, path: &str) -> Result<u64, FileError> {
        self.inner.size(path)
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, FileError> {
        let mut log = self.log.lock().unwrap();
        if offset >= self.data_offset {
            let call = log.data_calls;
            log.data_calls += 1;
            if (self.busy)(call) {
                return Err(FileError::NotReady);
            }
        }
        log.reads.push((offset, out.len()));
        self.inner.read_at(path, offset, out)
    }

    fn open(&mut self, _path: &str) -> Option<Box<dyn FileSource>> {
        self.can_open
            .then(|| Box::new(self.clone()) as Box<dyn FileSource>)
    }
}

fn config(s: &Stream) -> EngineConfig {
    EngineConfig {
        sample_rate: s.info.sample_rate,
        master: None,
        ..EngineConfig::default()
    }
}

fn engine(s: &Stream) -> Engine {
    let ar = SoundArchive::from_bytes(&fixture("synthetic.bcsar")).unwrap();
    Engine::new(ar, config(s))
}

/// `frames` of `e` rendered 251 frames at a time, so renders cross blocks at many places.
fn render(e: &mut Engine, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    for chunk in out.chunks_mut(2 * 251) {
        e.render(chunk);
    }
    out
}

/// Three passes of the stream played whole from memory.
fn memory_render(s: &Stream, options: PlayOptions) -> Vec<f32> {
    let mut e = engine(s);
    e.play_stream(Box::new(MemoryStream::new(s.clone())), options)
        .unwrap();
    render(&mut e, 3 * s.info.loop_end as usize)
}

/// Bytes of one block of every channel.
fn block_stride(s: &Stream) -> usize {
    s.info.block_size as usize * usize::from(s.info.channel_count)
}

#[test]
fn file_stream_renders_like_the_memory_stream() {
    let s = stream();
    let expected = memory_render(&s, PlayOptions::default());
    let probe = Probe::new(s.to_bytes().unwrap(), |_| false);
    let log = Arc::clone(&probe.log);

    let mut e = engine(&s);
    let source = FileStream::open(Box::new(probe), PATH).unwrap();
    assert_eq!(source.info(), &s.info);
    e.play_stream(Box::new(source), PlayOptions::default())
        .unwrap();
    // Starting reads the first block and the one after it, not the whole file.
    let started: usize = log.lock().unwrap().data_reads().iter().sum();
    assert!(
        started <= 2 * block_stride(&s),
        "read {started} bytes up front"
    );

    assert_eq!(render(&mut e, 3 * s.info.loop_end as usize), expected);
    // One read per block: the loop's two blocks stay held after the first pass.
    let reads = log.lock().unwrap().data_reads();
    assert_eq!(reads.len(), s.info.block_count as usize);
    for len in reads {
        assert!(len <= 2 * block_stride(&s), "read of {len} bytes");
    }
}

#[test]
fn blocks_not_ready_are_read_ahead_without_a_glitch() {
    let s = stream();
    let expected = memory_render(&s, PlayOptions::default());
    // Every other read of sample data is not ready the first time.
    let probe = Probe::new(s.to_bytes().unwrap(), |call| call % 2 == 0);
    let log = Arc::clone(&probe.log);
    let mut e = engine(&s);
    let source = FileStream::open(Box::new(probe), PATH).unwrap();
    e.play_stream(Box::new(source), PlayOptions::default())
        .unwrap();
    assert_eq!(render(&mut e, 3 * s.info.loop_end as usize), expected);
    let log = log.lock().unwrap();
    assert!(log.data_calls >= 2 * log.data_reads().len() - 1);
}

#[test]
fn a_stream_waits_for_a_late_block_and_goes_on() {
    let s = stream();
    let busy = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&busy);
    let probe = Probe::new(s.to_bytes().unwrap(), move |_| flag.load(Ordering::Relaxed));
    let mut e = engine(&s);
    let source = FileStream::open(Box::new(probe), PATH).unwrap();
    let h = e
        .play_stream(Box::new(source), PlayOptions::default())
        .unwrap();
    render(&mut e, 300);
    busy.store(true, Ordering::Relaxed);
    // Two blocks are held, so the stream plays on into the next block and then waits.
    let bs = s.info.block_samples as usize;
    let out = render(&mut e, 4 * bs);
    let stuck = e.stream_position(h).unwrap();
    assert!(e.is_active(h));
    assert!((stuck as usize) < 300 + 3 * bs, "position {stuck}");
    assert!(out[out.len() - 2 * 251..].iter().all(|&v| v == 0.0));
    render(&mut e, 500);
    assert_eq!(e.stream_position(h), Some(stuck));

    busy.store(false, Ordering::Relaxed);
    let out = render(&mut e, 500);
    assert!(e.is_active(h));
    assert!(e.stream_position(h).unwrap() > stuck);
    assert!(out.iter().any(|&v| v != 0.0));
}

/// The synthetic archive with a stream sound added as sound 1, its file stored at [`PATH`].
fn stream_archive() -> SoundArchive {
    let ar = SoundArchive::from_bytes(&fixture("synthetic.bcsar")).unwrap();
    let mut info = ar.info().clone();
    let mut files = ar.files().clone();
    let mut path = PATH.as_bytes().to_vec();
    path.push(0);
    info.files.push(FileInfo {
        location: FileLocation::External(path),
        location_reserved: 0,
        options: OptionParams::default(),
        tail: vec![],
    });
    files.slots.push(None);
    let mut sound = info.sounds[0].clone();
    sound.file_id = info.files.len() as u32 - 1;
    // Track 0 only.
    sound.detail = SoundDetail::Stream(vec![1, 0, 2, 0, 0, 0, 0, 0]);
    info.sounds.push(sound);
    // The fixture allows no stream sounds; allow one.
    info.archive_player[4..6].copy_from_slice(&1u16.to_le_bytes());
    SoundArchive::from_parts(ar.header().clone(), ar.strg().cloned(), info, files).unwrap()
}

#[test]
fn archive_stream_sound_reads_blocks_from_the_file_source() {
    let s = stream();
    let track0 = PlayOptions {
        note_mask: Some(1),
        ..PlayOptions::default()
    };
    let expected = memory_render(&s, track0);
    for can_open in [true, false] {
        let mut probe = Probe::new(s.to_bytes().unwrap(), |_| false);
        probe.can_open = can_open;
        let log = Arc::clone(&probe.log);
        let mut e = Engine::new(stream_archive(), config(&s));
        e.set_file_source(Box::new(probe));
        e.play(1).unwrap();
        assert_eq!(render(&mut e, 3 * s.info.loop_end as usize), expected);
        let log = log.lock().unwrap();
        let largest = log.reads.iter().map(|r| r.1).max().unwrap();
        if can_open {
            assert!(largest <= 2 * block_stride(&s), "read of {largest} bytes");
        } else {
            // Without a source of its own the stream is read whole when it starts.
            assert_eq!(log.reads, [(0, s.to_bytes().unwrap().len())]);
        }
    }
}

#[test]
fn opening_a_missing_or_truncated_stream_fails() {
    let probe = Probe::new(stream().to_bytes().unwrap(), |_| false);
    let err = FileStream::open(Box::new(probe), "stream/none.bcstm").unwrap_err();
    assert_eq!(err.to_string(), "missing external file: stream/none.bcstm");

    let bytes = stream().to_bytes().unwrap();
    let mut files = MemorySource::new();
    files.insert(PATH, bytes[..bytes.len() - 1].to_vec());
    assert!(FileStream::open(Box::new(files), PATH).is_err());
}
