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

/// Decodes one or two channels of a stream in order, looping and seeking, without allocating after creation.
pub struct StreamReader {
    source: Box<dyn StreamSource>,
    channels: [u8; 2],
    count: usize,
    decoders: [Decoder; 2],
    raw: Vec<u8>,
    pcm: [Vec<i16>; 2],
    block: Option<u32>,
    block_len: usize,
    pos: u32,
    error: Option<FileError>,
}

impl core::fmt::Debug for StreamReader {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StreamReader")
            .field("channels", &&self.channels[..self.count])
            .field("pos", &self.pos)
            .finish_non_exhaustive()
    }
}

impl StreamReader {
    /// A reader of `channels` (one or two channel indices) of `source`, at the start.
    pub fn new(source: Box<dyn StreamSource>, channels: &[u8]) -> Result<Self, StreamError> {
        let info = *source.info();
        let codec =
            Codec::from_u8(info.encoding).ok_or(StreamError::UnknownCodec(info.encoding))?;
        let count = channels.len();
        if !(1..=2).contains(&count)
            || channels.iter().any(|&c| c >= info.channel_count)
            || info.block_samples == 0
            || info.block_count == 0
        {
            return Err(StreamError::Invalid);
        }
        let ch = [channels[0], channels[count - 1]];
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
        let decoders = [decoder(ch[0])?, decoder(ch[1])?];
        let block_bytes = info.block_size.max(info.last_block_padded_size) as usize;
        let samples = info.block_samples as usize;
        Ok(Self {
            source,
            channels: ch,
            count,
            decoders,
            raw: vec![0; block_bytes],
            pcm: [vec![0; samples], vec![0; samples]],
            block: None,
            block_len: 0,
            pos: 0,
            error: None,
        })
    }

    /// Stream settings.
    pub fn info(&self) -> &StreamInfo {
        self.source.info()
    }

    /// The source being read.
    pub fn source(&self) -> &dyn StreamSource {
        &*self.source
    }

    /// Number of channels read, 1 or 2.
    pub fn channel_count(&self) -> usize {
        self.count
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
        for i in 0..self.count {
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
        for i in 0..self.count {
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
}

impl Iterator for StreamReader {
    type Item = [i16; 2];

    /// The next sample of each channel, the second equal to the first for one channel, or `None` at the end.
    fn next(&mut self) -> Option<[i16; 2]> {
        if self.error.is_some() {
            return None;
        }
        let info = *self.info();
        if self.pos >= info.loop_end {
            if info.loop_flag == 0 || info.loop_start >= info.loop_end {
                return None;
            }
            self.seek(info.loop_start);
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
        Some([self.pcm[0][i], self.pcm[self.count - 1][i]])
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

/// The channels of track `track`, or the first one or two channels if the file has no track table.
pub fn track_channels(source: &dyn StreamSource, track: usize) -> Option<Vec<u8>> {
    match source.tracks().get(track) {
        Some(t) => Some(t.channels.iter().copied().take(2).collect()),
        None if track == 0 => {
            let n = source.info().channel_count.min(2);
            Some((0..n).collect())
        }
        None => None,
    }
}

/// A stream played at the output rate with linear interpolation.
#[derive(Debug)]
pub(crate) struct StreamVoice {
    reader: StreamReader,
    ratio: f64,
    step: f64,
    phase: f64,
    s0: [f32; 2],
    s1: [f32; 2],
    valid: [bool; 2],
    track_amp: f32,
    track_pan: i32,
    gains: [(f32, f32); 2],
}

impl StreamVoice {
    /// Plays `reader` at an output rate of `sample_rate` with track volume and pan from 0 to 127.
    pub(crate) fn new(mut reader: StreamReader, sample_rate: u32, volume: u8, pan: u8) -> Self {
        let ratio = f64::from(reader.info().sample_rate) / f64::from(sample_rate.max(1));
        let mut fetch = || reader.next().map(scale);
        let (a, b) = (fetch(), fetch());
        Self {
            reader,
            ratio,
            step: ratio,
            phase: 0.0,
            s0: a.unwrap_or_default(),
            s1: b.unwrap_or_default(),
            valid: [a.is_some(), b.is_some()],
            track_amp: f32::from(volume) / 127.0,
            track_pan: i32::from(pan) - 64,
            gains: [(0.0, 0.0); 2],
        }
    }

    /// The reader, for its position and errors.
    pub(crate) fn reader(&self) -> &StreamReader {
        &self.reader
    }

    /// Moves playback to `sample`.
    pub(crate) fn seek(&mut self, sample: u32) {
        self.reader.seek(sample);
        let a = self.reader.next().map(scale);
        let b = self.reader.next().map(scale);
        self.s0 = a.unwrap_or_default();
        self.s1 = b.unwrap_or_default();
        self.valid = [a.is_some(), b.is_some()];
        self.phase = 0.0;
    }

    /// Applies the sound's mix: gain, pitch and pan.
    pub(crate) fn apply(&mut self, mix: &SoundMix) {
        self.step = self.ratio * mix.pitch;
        let amp = self.track_amp * mix.gain;
        let shift = self.track_pan + mix.pan;
        if self.reader.channel_count() == 1 {
            let g = pan_gains(amp, (64 + shift).clamp(0, 127) as f32);
            self.gains = [g, (0.0, 0.0)];
        } else {
            self.gains = [
                pan_gains(amp, shift.clamp(0, 127) as f32),
                pan_gains(amp, (127 + shift).clamp(0, 127) as f32),
            ];
        }
    }

    /// True once every sample has been played.
    pub(crate) fn ended(&self) -> bool {
        !self.valid[0]
    }

    /// Adds the stream into interleaved stereo `out`.
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        let [(l0, r0), (l1, r1)] = self.gains;
        for frame in out.chunks_exact_mut(2) {
            while self.phase >= 1.0 {
                self.s0 = self.s1;
                self.valid[0] = self.valid[1];
                let next = self.reader.next().map(scale);
                self.s1 = next.unwrap_or_default();
                self.valid[1] = next.is_some();
                self.phase -= 1.0;
            }
            if !self.valid[0] {
                return;
            }
            let t = self.phase as f32;
            let a = self.s0[0] + (self.s1[0] - self.s0[0]) * t;
            let b = self.s0[1] + (self.s1[1] - self.s0[1]) * t;
            frame[0] += a * l0 + b * l1;
            frame[1] += a * r0 + b * r1;
            self.phase += self.step;
        }
    }
}

fn scale(s: [i16; 2]) -> [f32; 2] {
    [f32::from(s[0]) / 32768.0, f32::from(s[1]) / 32768.0]
}
