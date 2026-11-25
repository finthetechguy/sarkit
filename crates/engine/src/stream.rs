//! Stream playback: blocks of a stream file decoded one at a time, with loops and seeking.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use sarkit_codec::{DspDecoder, DspHistory, ImaDecoder, ImaState};
use sarkit_format::stm::{SeekEntry, StreamInfo, Track};
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_format::{Endian, Stream};

use crate::mixer::SoundMix;
use crate::source::FileError;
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
    fn read_block(&mut self, index: u32, channel: u8, out: &mut [u8]) -> Result<usize, FileError>;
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

/// Why a stream cannot be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamError {
    /// The encoding is not one sarkit decodes.
    UnknownCodec(u8),
    /// The block layout or channel table does not fit together.
    Invalid,
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StreamError::UnknownCodec(c) => write!(f, "unknown stream encoding {c}"),
            StreamError::Invalid => f.write_str("stream block layout is invalid"),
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
            raw: vec![0; block_bytes],
            pcm: vec![vec![0; samples]; channels.len()],
            frame: vec![0; channels.len()],
            block: None,
            block_len: 0,
            pos: 0,
            error: None,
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

    /// Length in samples.
    fn len(&self) -> u32 {
        self.info().loop_end
    }

    /// Moves to `sample`, which is clamped to the length.
    pub fn seek(&mut self, sample: u32) {
        let sample = sample.min(self.len());
        let bs = self.info().block_samples;
        let block = sample / bs;
        if block < self.info().block_count && self.load_seek(block).is_err() {
            return;
        }
        self.pos = sample;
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
        if bytes > self.raw.len() {
            self.error = Some(FileError::Failed);
            return Err(());
        }
        for i in 0..self.channels.len() {
            let raw = &mut self.raw[..bytes];
            if let Err(e) = self.source.read_block(block, self.channels[i], raw) {
                self.error = Some(e);
                return Err(());
            }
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

    /// The next frame, one sample per channel in [`StreamReader::channels`] order, or `None` at the end.
    pub fn read(&mut self) -> Option<&[i16]> {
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
            let passes = self.passes;
            self.seek(info.loop_start);
            self.passes = passes;
            if self.error.is_some() {
                return None;
            }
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

/// A stream played at the output rate with linear interpolation, its tracks mixed together.
#[derive(Debug)]
pub(crate) struct StreamVoice {
    reader: StreamReader,
    tracks: Vec<TrackMix>,
    ratio: f64,
    step: f64,
    phase: f64,
    s0: Vec<f32>,
    s1: Vec<f32>,
    valid: [bool; 2],
    gains: Vec<(f32, f32)>,
    mix: SoundMix,
}

impl StreamVoice {
    /// Plays the tracks of `source` whose bits are set in `mask` at an output rate of `sample_rate`.
    pub(crate) fn new(
        source: Box<dyn StreamSource>,
        mask: u32,
        sample_rate: u32,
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
        let mut voice = Self {
            reader,
            tracks,
            ratio,
            step: ratio,
            phase: 0.0,
            s0: vec![0.0; n],
            s1: vec![0.0; n],
            valid: [false; 2],
            gains: vec![(0.0, 0.0); n],
            mix: SoundMix::default(),
        };
        voice.restart();
        Ok(voice)
    }

    fn restart(&mut self) {
        self.valid[0] = fetch(&mut self.reader, &mut self.s0);
        self.valid[1] = fetch(&mut self.reader, &mut self.s1);
        self.phase = 0.0;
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
            let mut add = |c: usize, pan: i32| {
                let (l, r) = pan_gains(amp, pan.clamp(0, 127) as f32);
                self.gains[c].0 += l;
                self.gains[c].1 += r;
            };
            match t.channels[..] {
                [] => {}
                [c] => add(c, 64 + shift),
                [l, r, ..] => {
                    add(l, shift);
                    add(r, 127 + shift);
                }
            }
        }
    }

    /// True once every sample has been played.
    pub(crate) fn ended(&self) -> bool {
        !self.valid[0]
    }

    /// Adds the stream into interleaved stereo `out`.
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        for frame in out.chunks_exact_mut(2) {
            while self.phase >= 1.0 {
                core::mem::swap(&mut self.s0, &mut self.s1);
                self.valid[0] = self.valid[1];
                self.valid[1] = fetch(&mut self.reader, &mut self.s1);
                self.phase -= 1.0;
            }
            if !self.valid[0] {
                return;
            }
            let t = self.phase as f32;
            for ((a, b), (gl, gr)) in self.s0.iter().zip(&self.s1).zip(&self.gains) {
                let v = a + (b - a) * t;
                frame[0] += v * gl;
                frame[1] += v * gr;
            }
            self.phase += self.step;
        }
    }
}

/// Reads the next frame into `out` as floats; returns false at the end, leaving silence.
fn fetch(reader: &mut StreamReader, out: &mut [f32]) -> bool {
    match reader.read() {
        Some(f) => {
            for (o, &s) in out.iter_mut().zip(f) {
                *o = f32::from(s) / 32768.0;
            }
            true
        }
        None => {
            out.fill(0.0);
            false
        }
    }
}
