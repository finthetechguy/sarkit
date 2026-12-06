//! Stream playback: blocks of a stream file decoded one at a time, with loops and seeking.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sarkit_codec::{DspDecoder, DspHistory, ImaDecoder, ImaState};
use sarkit_format::stm::{SeekEntry, StreamHeader, StreamInfo, Track};
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_format::{Endian, Stream};

use crate::mixer::{Mixer, SoundMix};
use crate::resample::Interpolation;
use crate::source::{FileError, FileSource, LoadError};
use crate::voice::pan_gains;

/// A stream file whose blocks are read on demand.
pub trait StreamSource: Send {
    /// Stream settings.
    fn info(&self) -> &StreamInfo;

    /// Byte order of 16-bit PCM samples.
    fn endian(&self) -> Endian;

    /// Tracks, or an empty slice if the file has no track table.
    fn tracks(&self) -> &[Track];

    /// ADPCM settings of each channel.
    fn channels(&self) -> &[AdpcmInfo];

    /// ADPCM history of `channel` at the start of block `index`.
    fn seek_entry(&self, index: u32, channel: u8) -> Option<SeekEntry>;

    /// Copies the data of `channel` in block `index` into `out` and returns the byte count.
    ///
    /// [`FileError::NotReady`] makes the reader wait and ask again on a later frame.
    fn read_block(&mut self, index: u32, channel: u8, out: &mut [u8]) -> Result<usize, FileError>;

    /// Called once each time the stream is rendered, so a source that reads ahead can do it here.
    fn poll(&mut self) {}
}

/// A stream file held whole in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryStream {
    stream: Stream,
}

impl MemoryStream {
    /// Wraps a parsed stream file.
    pub fn new(stream: Stream) -> Self {
        Self { stream }
    }
}

impl StreamSource for MemoryStream {
    fn info(&self) -> &StreamInfo {
        &self.stream.info
    }

    fn endian(&self) -> Endian {
        self.stream.header.endian
    }

    fn tracks(&self) -> &[Track] {
        self.stream.tracks.as_deref().unwrap_or(&[])
    }

    fn channels(&self) -> &[AdpcmInfo] {
        &self.stream.channels
    }

    fn seek_entry(&self, index: u32, channel: u8) -> Option<SeekEntry> {
        self.stream.seek_entry(index, channel)
    }

    fn read_block(&mut self, index: u32, channel: u8, out: &mut [u8]) -> Result<usize, FileError> {
        let data = self.stream.block(index, channel).ok_or(FileError::Failed)?;
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
}

/// One block of a [`FileStream`], all channels together.
#[derive(Debug)]
struct CachedBlock {
    index: Option<u32>,
    data: Vec<u8>,
}

/// A stream file read through a [`FileSource`] while it plays, a block at a time and one block ahead.
///
/// Only the header, INFO and SEEK blocks are read up front. After that each read asks the
/// file source for one block of every channel, and at most two blocks are held.
pub struct FileStream {
    files: Box<dyn FileSource>,
    path: String,
    header: StreamHeader,
    cache: [CachedBlock; 2],
    current: Option<u32>,
}

impl core::fmt::Debug for FileStream {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FileStream")
            .field("path", &self.path)
            .field("info", &self.header.info)
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

impl FileStream {
    /// Reads the header of the stream file at `path` from `files`; sample data is read as it plays.
    pub fn open(
        mut files: Box<dyn FileSource>,
        path: impl Into<String>,
    ) -> Result<Self, LoadError> {
        let path = path.into();
        let external = |error| LoadError::External {
            path: path.clone(),
            error,
        };
        let size = files.size(&path).map_err(external)?;
        let mut prefix = Vec::new();
        loop {
            let need = StreamHeader::prefix_len(&prefix).map_err(LoadError::Format)?;
            let need = need.min(usize::try_from(size).unwrap_or(usize::MAX));
            if need <= prefix.len() {
                break;
            }
            let have = prefix.len();
            prefix.resize(need, 0);
            read_exact(&mut *files, &path, have as u64, &mut prefix[have..]).map_err(external)?;
        }
        let header = StreamHeader::from_prefix(&prefix).map_err(LoadError::Format)?;
        let info = header.info;
        let last = info.block_count.checked_sub(1);
        let fits = last
            .and_then(|b| info.block_span(b))
            .is_some_and(|span| span.end <= header.data_size as usize)
            && u64::from(header.data_offset) + u64::from(header.data_size) <= size;
        if !fits {
            let kind = sarkit_format::ErrorKind::Invalid("stream blocks run past the DATA block");
            return Err(LoadError::Format(sarkit_format::Error::new(kind, 0)));
        }
        let largest = (0..info.block_count.min(2))
            .chain(last)
            .filter_map(|b| info.block_span(b))
            .map(|span| span.len())
            .max()
            .unwrap_or(0);
        let cache = core::array::from_fn(|_| CachedBlock {
            index: None,
            data: vec![0; largest],
        });
        Ok(Self {
            files,
            path,
            header,
            cache,
            current: None,
        })
    }

    /// The parsed header, INFO and SEEK blocks.
    pub fn header(&self) -> &StreamHeader {
        &self.header
    }

    /// The block played after `index`: the next one, or the loop start block after the last.
    fn next_block(&self, index: u32) -> Option<u32> {
        let info = &self.header.info;
        if index + 1 < info.block_count {
            Some(index + 1)
        } else if info.loop_flag != 0 && info.block_samples > 0 {
            Some(info.loop_start / info.block_samples).filter(|&b| b < info.block_count)
        } else {
            None
        }
    }

    /// The cache slot holding block `index`, reading it into the slot not holding the current block if needed.
    fn fill(&mut self, index: u32) -> Result<usize, FileError> {
        if let Some(i) = self.cache.iter().position(|c| c.index == Some(index)) {
            return Ok(i);
        }
        let span = self
            .header
            .info
            .block_span(index)
            .ok_or(FileError::Failed)?;
        let slot = match self.current {
            Some(cur) if self.cache[0].index == Some(cur) => 1,
            _ => 0,
        };
        let c = &mut self.cache[slot];
        c.index = None;
        let out = c.data.get_mut(..span.len()).ok_or(FileError::Failed)?;
        let offset = u64::from(self.header.data_offset) + span.start as u64;
        if self.files.read_at(&self.path, offset, out)? != out.len() {
            return Err(FileError::Failed);
        }
        c.index = Some(index);
        Ok(slot)
    }

    /// Reads the block after the current one if it is not held yet; a block not ready is tried again later.
    fn prefetch(&mut self) {
        if let Some(next) = self.current.and_then(|c| self.next_block(c)) {
            let _ = self.fill(next);
        }
    }
}

impl StreamSource for FileStream {
    fn info(&self) -> &StreamInfo {
        &self.header.info
    }

    fn endian(&self) -> Endian {
        self.header.header.endian
    }

    fn tracks(&self) -> &[Track] {
        self.header.tracks.as_deref().unwrap_or(&[])
    }

    fn channels(&self) -> &[AdpcmInfo] {
        &self.header.channels
    }

    fn seek_entry(&self, index: u32, channel: u8) -> Option<SeekEntry> {
        self.header.seek_entry(index, channel)
    }

    fn read_block(&mut self, index: u32, channel: u8, out: &mut [u8]) -> Result<usize, FileError> {
        let info = &self.header.info;
        let (Some(span), Some(range)) = (info.block_span(index), info.block_range(index, channel))
        else {
            return Err(FileError::Failed);
        };
        let slot = self.fill(index)?;
        self.current = Some(index);
        let data = &self.cache[slot].data[range.start - span.start..range.end - span.start];
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        self.prefetch();
        Ok(n)
    }

    fn poll(&mut self) {
        self.prefetch();
    }
}

/// Fills `out` from `offset` of `path`, failing if the file ends first.
fn read_exact(
    files: &mut dyn FileSource,
    path: &str,
    mut offset: u64,
    mut out: &mut [u8],
) -> Result<(), FileError> {
    while !out.is_empty() {
        let n = files.read_at(path, offset, out)?;
        if n == 0 {
            return Err(FileError::Failed);
        }
        offset += n as u64;
        out = &mut out[n..];
    }
    Ok(())
}

/// Why a stream cannot be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StreamError {
    /// The encoding is not one sarkit decodes.
    UnknownCodec(u8),
    /// The block layout or channel table does not fit together.
    Invalid,
    /// The stream is an AAC file, which sarkit does not decode.
    Aac,
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StreamError::UnknownCodec(c) => write!(f, "unknown stream encoding {c}"),
            StreamError::Invalid => f.write_str("stream block layout is invalid"),
            StreamError::Aac => f.write_str("AAC streams are not supported"),
        }
    }
}

impl core::error::Error for StreamError {}

#[derive(Debug, Clone)]
enum Decoder {
    Pcm8,
    Pcm16(Endian),
    Dsp(DspDecoder),
    Ima(ImaDecoder),
}

/// Most channels a reader decodes.
pub const MAX_CHANNELS: usize = 16;

/// Decodes channels of a stream in order, looping and seeking, without allocating after creation.
pub struct StreamReader {
    source: Box<dyn StreamSource>,
    channels: Vec<u8>,
    decoders: Vec<Decoder>,
    raw: Vec<u8>,
    pcm: Vec<Vec<i16>>,
    frame: Vec<i16>,
    block: Option<u32>,
    block_len: usize,
    pos: u32,
    error: Option<FileError>,
    stalled: bool,
    loop_limit: Option<u32>,
    passes: u32,
}

impl core::fmt::Debug for StreamReader {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StreamReader")
            .field("channels", &self.channels)
            .field("pos", &self.pos)
            .finish_non_exhaustive()
    }
}

impl StreamReader {
    /// A reader of `channels` (1 to [`MAX_CHANNELS`] channel indices) of `source`, at the start.
    pub fn new(source: Box<dyn StreamSource>, channels: &[u8]) -> Result<Self, StreamError> {
        let info = *source.info();
        let codec =
            Codec::from_u8(info.encoding).ok_or(StreamError::UnknownCodec(info.encoding))?;
        if !(1..=MAX_CHANNELS).contains(&channels.len())
            || channels.iter().any(|&c| c >= info.channel_count)
            || info.block_samples == 0
            || info.block_count == 0
        {
            return Err(StreamError::Invalid);
        }
        let decoder = |c: u8| match (codec, source.channels().get(usize::from(c))) {
            (Codec::Pcm8, _) => Ok(Decoder::Pcm8),
            (Codec::Pcm16, _) => Ok(Decoder::Pcm16(source.endian())),
            (Codec::DspAdpcm, Some(AdpcmInfo::Dsp(d))) => {
                let h = DspHistory {
                    history1: d.context.history1,
                    history2: d.context.history2,
                };
                Ok(Decoder::Dsp(DspDecoder::new(d.coefficients, h)))
            }
            (Codec::ImaAdpcm, Some(AdpcmInfo::Ima(d))) => {
                Ok(Decoder::Ima(ImaDecoder::new(ImaState {
                    predictor: d.context.data,
                    step_index: d.context.index,
                })))
            }
            _ => Err(StreamError::Invalid),
        };
        let decoders = channels
            .iter()
            .map(|&c| decoder(c))
            .collect::<Result<Vec<_>, _>>()?;
        let block_bytes = info.block_size.max(info.last_block_padded_size) as usize;
        let samples = info.block_samples as usize;
        Ok(Self {
            source,
            channels: channels.to_vec(),
            decoders,
            raw: vec![0; block_bytes * channels.len()],
            pcm: vec![vec![0; samples]; channels.len()],
            frame: vec![0; channels.len()],
            block: None,
            block_len: 0,
            pos: 0,
            error: None,
            stalled: false,
            loop_limit: None,
            passes: 0,
        })
    }

    /// Ends a looping stream once it reaches the loop end for the `passes`-th time; `None` loops forever.
    pub fn set_loop_limit(&mut self, passes: Option<u32>) {
        self.loop_limit = passes;
        self.passes = 0;
    }

    /// Stream settings.
    pub fn info(&self) -> &StreamInfo {
        self.source.info()
    }

    /// The source being read.
    pub fn source(&self) -> &dyn StreamSource {
        &*self.source
    }

    /// The channel indices read, in the order of each frame.
    pub fn channels(&self) -> &[u8] {
        &self.channels
    }

    /// The next sample to be read.
    pub fn position(&self) -> u32 {
        self.pos
    }

    /// The read error that stopped the stream, if any.
    pub fn error(&self) -> Option<FileError> {
        self.error
    }

    /// True if the last read found its block not ready; reading again retries it.
    pub fn stalled(&self) -> bool {
        self.stalled
    }

    /// Lets the source read ahead; call it once per stretch of output.
    pub fn poll(&mut self) {
        self.source.poll();
    }

    /// Length in samples.
    fn len(&self) -> u32 {
        self.info().loop_end
    }

    /// Moves to `sample`, which is clamped to the length.
    pub fn seek(&mut self, sample: u32) {
        let sample = sample.min(self.len());
        let block = sample / self.info().block_samples;
        self.pos = sample;
        self.block = None;
        self.stalled = false;
        if block < self.info().block_count {
            // A block not ready yet is loaded by the next read.
            let _ = self.load_seek(block);
        }
    }

    /// Loads `block` with the decoder state at its start.
    fn load_seek(&mut self, block: u32) -> Result<(), ()> {
        for i in 0..self.channels.len() {
            let c = self.channels[i];
            let entry = self.source.seek_entry(block, c);
            let start = self.start_state(c);
            match &mut self.decoders[i] {
                Decoder::Dsp(d) => match (block, entry) {
                    (0, _) => d.set_history(start.0),
                    (_, Some(e)) => d.set_history(DspHistory {
                        history1: e.history1,
                        history2: e.history2,
                    }),
                    _ => return Err(()),
                },
                Decoder::Ima(d) => d.set_state(start.1),
                Decoder::Pcm8 | Decoder::Pcm16(_) => {}
            }
        }
        if matches!(self.decoders[0], Decoder::Ima(_)) && block > 0 {
            // IMA blocks carry no starting state, so decode every block before this one.
            for b in 0..block {
                self.load(b)?;
            }
        }
        self.load(block)
    }

    fn start_state(&self, channel: u8) -> (DspHistory, ImaState) {
        match self.source.channels().get(usize::from(channel)) {
            Some(AdpcmInfo::Dsp(d)) => (
                DspHistory {
                    history1: d.context.history1,
                    history2: d.context.history2,
                },
                ImaState::default(),
            ),
            Some(AdpcmInfo::Ima(d)) => (
                DspHistory::default(),
                ImaState {
                    predictor: d.context.data,
                    step_index: d.context.index,
                },
            ),
            _ => Default::default(),
        }
    }

    /// Reads and decodes `block`, continuing from the current decoder state.
    fn load(&mut self, block: u32) -> Result<(), ()> {
        let info = *self.info();
        let last = block + 1 == info.block_count;
        let (bytes, samples) = if last {
            (info.last_block_size, info.last_block_samples)
        } else {
            (info.block_size, info.block_samples)
        };
        let (bytes, samples) = (bytes as usize, (samples as usize).min(self.pcm[0].len()));
        // A last block may end part way through a DSP frame, so the rest of that frame reads as zero.
        let chunk = match self.decoders[0] {
            Decoder::Dsp(_) => bytes.max(sarkit_codec::dsp::frame_bytes(samples)),
            _ => bytes,
        };
        if chunk * self.channels.len() > self.raw.len() {
            self.error = Some(FileError::Failed);
            return Err(());
        }
        // Every channel is read before any is decoded, so a block not ready leaves the decoders as they were.
        for (raw, &c) in self.raw.chunks_exact_mut(chunk.max(1)).zip(&self.channels) {
            raw[bytes..].fill(0);
            match self.source.read_block(block, c, &mut raw[..bytes]) {
                Ok(_) => {}
                Err(FileError::NotReady) => {
                    self.stalled = true;
                    return Err(());
                }
                Err(e) => {
                    self.error = Some(e);
                    return Err(());
                }
            }
        }
        for i in 0..self.channels.len() {
            let raw = &self.raw[i * chunk..(i + 1) * chunk];
            let out = &mut self.pcm[i][..samples];
            let ok = match &mut self.decoders[i] {
                Decoder::Dsp(d) => d.decode_into(raw, 0, out).is_ok(),
                Decoder::Ima(d) => d.decode_into(raw, 0, out).is_ok(),
                Decoder::Pcm8 => decode_pcm8(raw, out),
                Decoder::Pcm16(e) => decode_pcm16(raw, *e, out),
            };
            if !ok {
                self.error = Some(FileError::Failed);
                return Err(());
            }
        }
        self.block = Some(block);
        self.block_len = samples;
        Ok(())
    }

    /// The next frame, one sample per channel in [`StreamReader::channels`] order.
    ///
    /// `None` at the end, after an error, or while the block is not ready, which
    /// [`StreamReader::stalled`] tells apart; reading again after a stall retries it.
    pub fn read(&mut self) -> Option<&[i16]> {
        self.stalled = false;
        if self.error.is_some() {
            return None;
        }
        let info = *self.info();
        if self.pos >= info.loop_end {
            if info.loop_flag == 0 || info.loop_start >= info.loop_end {
                return None;
            }
            self.passes = self.passes.saturating_add(1);
            if self.loop_limit.is_some_and(|n| self.passes >= n) {
                return None;
            }
            // The loop start block is loaded afresh from its seek entry below.
            self.pos = info.loop_start;
            self.block = None;
        }
        let bs = info.block_samples;
        let block = self.pos / bs;
        if self.block != Some(block) {
            let loaded = if self.block == Some(block.wrapping_sub(1)) {
                self.load(block)
            } else {
                self.load_seek(block)
            };
            if loaded.is_err() {
                return None;
            }
        }
        let i = (self.pos % bs) as usize;
        if i >= self.block_len {
            self.error = Some(FileError::Failed);
            return None;
        }
        self.pos += 1;
        for (f, pcm) in self.frame.iter_mut().zip(&self.pcm) {
            *f = pcm[i];
        }
        Some(&self.frame)
    }
}

impl Iterator for StreamReader {
    type Item = [i16; 2];

    /// The first and last channel of the next frame, which are the same sample for one channel.
    fn next(&mut self) -> Option<[i16; 2]> {
        let f = self.read()?;
        Some([f[0], f[f.len() - 1]])
    }
}

fn decode_pcm8(raw: &[u8], out: &mut [i16]) -> bool {
    if raw.len() < out.len() {
        return false;
    }
    for (o, &b) in out.iter_mut().zip(raw) {
        *o = i16::from(b as i8) << 8;
    }
    true
}

fn decode_pcm16(raw: &[u8], endian: Endian, out: &mut [i16]) -> bool {
    if raw.len() < out.len() * 2 {
        return false;
    }
    for (o, b) in out.iter_mut().zip(raw.chunks_exact(2)) {
        *o = match endian {
            Endian::Little => i16::from_le_bytes([b[0], b[1]]),
            Endian::Big => i16::from_be_bytes([b[0], b[1]]),
        };
    }
    true
}

/// The channels of track `track`, or every channel if the file has no track table.
pub fn track_channels(source: &dyn StreamSource, track: usize) -> Option<Vec<u8>> {
    match source.tracks().get(track) {
        Some(t) => Some(t.channels.clone()),
        None if track == 0 && source.tracks().is_empty() => {
            Some((0..source.info().channel_count).collect())
        }
        None => None,
    }
}

/// One stream track: which decoded channels it uses, and its level and pan.
#[derive(Debug, Clone, PartialEq)]
struct TrackMix {
    channels: Vec<usize>,
    amp: f32,
    pan: i32,
    user: f32,
}

/// A stream played at the output rate, its tracks mixed together.
///
/// It is read with linear interpolation, or with the console's 4-tap filter for [`Interpolation::Hardware`].
#[derive(Debug)]
pub(crate) struct StreamVoice {
    reader: StreamReader,
    tracks: Vec<TrackMix>,
    ratio: f64,
    step: f64,
    phase: f64,
    /// Frames around the read point, oldest first, one sample per channel.
    frames: Vec<Vec<f32>>,
    valid: Vec<bool>,
    /// Index in `frames` of the frame at the read point.
    cur: usize,
    hardware: bool,
    /// Read speed that picks the 4-tap filter, as for a voice.
    dsp_speed: Option<f64>,
    pending: bool,
    gains: Vec<(f32, f32)>,
    mix: SoundMix,
}

impl StreamVoice {
    /// Plays the tracks of `source` whose bits are set in `mask` at an output rate of `sample_rate`.
    pub(crate) fn new(
        source: Box<dyn StreamSource>,
        mask: u32,
        sample_rate: u32,
        interpolation: Interpolation,
    ) -> Result<Self, StreamError> {
        let count = source.tracks().len().max(1);
        let mut wanted: Vec<(Vec<u8>, u8, u8)> = Vec::new();
        for t in (0..count.min(32)).filter(|t| mask & (1 << t) != 0) {
            let channels = track_channels(&*source, t).ok_or(StreamError::Invalid)?;
            let (volume, pan) = source
                .tracks()
                .get(t)
                .map_or((127, 64), |t| (t.volume, t.pan));
            wanted.push((channels, volume, pan));
        }
        let mut used: Vec<u8> = wanted.iter().flat_map(|w| w.0.iter().copied()).collect();
        used.sort_unstable();
        used.dedup();
        if used.is_empty() {
            return Err(StreamError::Invalid);
        }
        let tracks = wanted
            .iter()
            .map(|(channels, volume, pan)| TrackMix {
                channels: channels
                    .iter()
                    .filter_map(|c| used.iter().position(|u| u == c))
                    .collect(),
                amp: f32::from(*volume) / 127.0,
                pan: i32::from(*pan) - 64,
                user: 1.0,
            })
            .collect();
        let reader = StreamReader::new(source, &used)?;
        let ratio = f64::from(reader.info().sample_rate) / f64::from(sample_rate.max(1));
        let n = used.len();
        let hardware = interpolation == Interpolation::Hardware;
        // The 4-tap filter reads one frame before the read point and two after it.
        let (len, cur) = if hardware { (4, 1) } else { (2, 0) };
        let mut voice = Self {
            reader,
            tracks,
            ratio,
            step: ratio,
            phase: 0.0,
            frames: vec![vec![0.0; n]; len],
            valid: vec![false; len],
            cur,
            hardware,
            dsp_speed: None,
            pending: false,
            gains: vec![(0.0, 0.0); n],
            mix: SoundMix::default(),
        };
        voice.restart();
        Ok(voice)
    }

    /// Fetches the frames from the reader's position on, with silence before it.
    fn restart(&mut self) {
        for f in &mut self.frames {
            f.fill(0.0);
        }
        self.valid.fill(true);
        self.pending = false;
        self.phase = (self.frames.len() - self.cur) as f64;
        self.pull();
    }

    /// Fetches frames until the phase is inside the frame at the read point and the next; false if the reader stalled.
    fn pull(&mut self) -> bool {
        let last = self.frames.len() - 1;
        while self.phase >= 1.0 {
            if !self.pending {
                self.frames.rotate_left(1);
                self.valid.rotate_left(1);
                self.pending = true;
            }
            match fetch(&mut self.reader, &mut self.frames[last]) {
                Fetch::Stalled => return false,
                f => self.valid[last] = f == Fetch::Frame,
            }
            self.pending = false;
            self.phase -= 1.0;
        }
        true
    }

    /// The reader, for its position and errors.
    pub(crate) fn reader(&self) -> &StreamReader {
        &self.reader
    }

    /// Ends a looping stream after `passes` passes; `None` loops forever.
    pub(crate) fn set_loop_limit(&mut self, passes: Option<u32>) {
        self.reader.set_loop_limit(passes);
    }

    /// Moves playback to `sample`.
    pub(crate) fn seek(&mut self, sample: u32) {
        self.reader.seek(sample);
        self.restart();
    }

    /// Sets a linear volume on the tracks whose bits are set in `tracks`.
    pub(crate) fn set_track_volume(&mut self, tracks: u32, volume: f32) {
        for (i, t) in self.tracks.iter_mut().enumerate() {
            if i < 32 && tracks & (1 << i) != 0 {
                t.user = volume.max(0.0);
            }
        }
        let mix = self.mix;
        self.apply(&mix);
    }

    /// Applies the sound's mix: gain, pitch and pan.
    pub(crate) fn apply(&mut self, mix: &SoundMix) {
        self.mix = *mix;
        self.step = self.ratio * mix.pitch;
        self.gains.fill((0.0, 0.0));
        for t in &self.tracks {
            let amp = t.amp * t.user * mix.gain;
            let shift = t.pan + mix.pan;
            let curve = mix.pan_curve;
            let gains = |pan: i32| pan_gains(amp, pan.clamp(0, 127) as f32, curve);
            match t.channels[..] {
                [] => {}
                [c] => {
                    let (l, r) = gains(64 + shift);
                    self.gains[c].0 += l;
                    self.gains[c].1 += r;
                }
                [l, r, ..] if mix.pan_mode == 1 => {
                    // Balance: each channel stays on its own side, at that side's gain.
                    let (gl, gr) = gains(64 + shift);
                    self.gains[l].0 += gl;
                    self.gains[r].1 += gr;
                }
                [l, r, ..] => {
                    // Dual: each channel is panned a full side away from the centre.
                    for (c, pan) in [(l, shift), (r, 127 + shift)] {
                        let (gl, gr) = gains(pan);
                        self.gains[c].0 += gl;
                        self.gains[c].1 += gr;
                    }
                }
            }
        }
    }

    /// True once every sample has been played.
    pub(crate) fn ended(&self) -> bool {
        !self.valid[self.cur]
    }

    /// Adds the stream into interleaved stereo `out`, which must stay inside one sound frame of `mixer`.
    ///
    /// A block not ready leaves the rest of `out` silent.
    pub(crate) fn render(&mut self, out: &mut [f32], mixer: &Mixer) {
        self.reader.poll();
        if self.hardware && (self.dsp_speed.is_none() || mixer.frame_starting().is_some()) {
            let platform = mixer.platform();
            self.dsp_speed = platform.dsp_speed(self.dsp_speed, self.step, mixer.sample_rate());
        }
        let resampler = mixer.resampler();
        let speed = self.dsp_speed.unwrap_or(self.step);
        for frame in out.chunks_exact_mut(2) {
            if !self.pull() || !self.valid[self.cur] {
                return;
            }
            let t = self.phase as f32;
            let frames = &self.frames;
            for (c, (gl, gr)) in self.gains.iter().enumerate() {
                let v = if self.hardware {
                    resampler.dsp(|i| frames[(i + 1) as usize][c], 0, t, speed)
                } else {
                    let (a, b) = (frames[0][c], frames[1][c]);
                    a + (b - a) * t
                };
                frame[0] += v * gl;
                frame[1] += v * gr;
            }
            self.phase += self.step;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fetch {
    Frame,
    End,
    Stalled,
}

/// Reads the next frame into `out` as floats; at the end `out` is left silent, and on a stall untouched.
fn fetch(reader: &mut StreamReader, out: &mut [f32]) -> Fetch {
    if let Some(f) = reader.read() {
        for (o, &s) in out.iter_mut().zip(f) {
            *o = f32::from(s) / 32768.0;
        }
        Fetch::Frame
    } else if reader.stalled() {
        Fetch::Stalled
    } else {
        out.fill(0.0);
        Fetch::End
    }
}
