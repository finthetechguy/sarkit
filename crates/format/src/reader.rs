//! Bounds-checked reader with a byte order that can change per section.

use crate::error::{Error, ErrorKind, Result};

/// Byte order of a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endian {
    /// Least significant byte first.
    Little,
    /// Most significant byte first.
    Big,
}

impl Endian {
    /// Reads a byte order mark (`FF FE` is little, `FE FF` is big).
    pub fn from_bom(bom: [u8; 2]) -> Option<Self> {
        match bom {
            [0xff, 0xfe] => Some(Endian::Little),
            [0xfe, 0xff] => Some(Endian::Big),
            _ => None,
        }
    }

    /// The byte order mark for this byte order.
    pub fn bom(self) -> [u8; 2] {
        match self {
            Endian::Little => [0xff, 0xfe],
            Endian::Big => [0xfe, 0xff],
        }
    }
}

/// A cursor over a byte slice, with positions relative to the slice and errors at file offsets.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    base: usize,
    endian: Endian,
}

macro_rules! read_int {
    ($name:ident, $peek:ident, $ty:ty, $n:literal) => {
        #[doc = concat!("Reads a `", stringify!($ty), "` in the current byte order.")]
        pub fn $name(&mut self) -> Result<$ty> {
            let v = self.$peek(self.pos)?;
            self.pos += $n;
            Ok(v)
        }

        #[doc = concat!("Reads a `", stringify!($ty), "` at `pos` without moving.")]
        pub fn $peek(&self, pos: usize) -> Result<$ty> {
            let b: [u8; $n] = self.array_at(pos)?;
            Ok(match self.endian {
                Endian::Little => <$ty>::from_le_bytes(b),
                Endian::Big => <$ty>::from_be_bytes(b),
            })
        }
    };
}

impl<'a> Reader<'a> {
    /// Creates a reader at the start of `data`.
    pub fn new(data: &'a [u8], endian: Endian) -> Self {
        Reader {
            data,
            pos: 0,
            base: 0,
            endian,
        }
    }

    /// The whole slice.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Length of the slice.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// True if the slice is empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Current position in the slice.
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// File offset of the current position.
    pub fn offset(&self) -> usize {
        self.base + self.pos
    }

    /// File offset of the start of the slice.
    pub fn base(&self) -> usize {
        self.base
    }

    /// Bytes left after the current position.
    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// The current byte order.
    pub fn endian(&self) -> Endian {
        self.endian
    }

    /// Changes the byte order.
    pub fn set_endian(&mut self, endian: Endian) {
        self.endian = endian;
    }

    /// Creates an error at the current position.
    pub fn error(&self, kind: ErrorKind) -> Error {
        Error::new(kind, self.offset())
    }

    /// Creates an error at a position in the slice.
    pub fn error_at(&self, pos: usize, kind: ErrorKind) -> Error {
        Error::new(kind, self.base.saturating_add(pos))
    }

    /// Moves to a position in the slice; the end of the slice is allowed.
    pub fn seek(&mut self, pos: usize) -> Result<()> {
        if pos > self.data.len() {
            return Err(self.error_at(pos, ErrorKind::OutOfBounds { start: pos, len: 0 }));
        }
        self.pos = pos;
        Ok(())
    }

    /// Moves forward by `n` bytes.
    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.bytes(n).map(|_| ())
    }

    /// Moves forward to the next multiple of `align`, relative to the slice start.
    pub fn align(&mut self, align: usize) -> Result<()> {
        if align <= 1 {
            return Ok(());
        }
        let pad = (align - self.pos % align) % align;
        self.skip(pad)
    }

    /// A copy of this reader at another position.
    pub fn at(&self, pos: usize) -> Result<Self> {
        let mut r = self.clone();
        r.seek(pos)?;
        Ok(r)
    }

    /// A new reader over `len` bytes starting at `start`.
    pub fn sub(&self, start: usize, len: usize) -> Result<Self> {
        let data = self.slice(start, len)?;
        Ok(Reader {
            data,
            pos: 0,
            base: self.base + start,
            endian: self.endian,
        })
    }

    /// The bytes in `start..start + len`.
    pub fn slice(&self, start: usize, len: usize) -> Result<&'a [u8]> {
        start
            .checked_add(len)
            .and_then(|end| self.data.get(start..end))
            .ok_or_else(|| self.error_at(start, ErrorKind::OutOfBounds { start, len }))
    }

    fn array_at<const N: usize>(&self, pos: usize) -> Result<[u8; N]> {
        match pos.checked_add(N).and_then(|end| self.data.get(pos..end)) {
            Some(b) => {
                let mut out = [0; N];
                out.copy_from_slice(b);
                Ok(out)
            }
            None => Err(self.error_at(
                pos,
                ErrorKind::UnexpectedEof {
                    needed: N,
                    available: self.data.len().saturating_sub(pos),
                },
            )),
        }
    }

    /// Reads `n` raw bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let b = self
            .pos
            .checked_add(n)
            .and_then(|end| self.data.get(self.pos..end))
            .ok_or_else(|| {
                self.error(ErrorKind::UnexpectedEof {
                    needed: n,
                    available: self.remaining(),
                })
            })?;
        self.pos += n;
        Ok(b)
    }

    /// Reads a fixed number of raw bytes.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let b = self.array_at(self.pos)?;
        self.pos += N;
        Ok(b)
    }

    /// Reads four bytes and checks them against `expected`.
    pub fn expect_magic(&mut self, expected: [u8; 4]) -> Result<()> {
        let start = self.pos;
        let found = self.array::<4>()?;
        if found != expected {
            return Err(self.error_at(start, ErrorKind::BadMagic { expected, found }));
        }
        Ok(())
    }

    /// Reads a `u8`.
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    /// Reads a `u8` at `pos` without moving.
    pub fn peek_u8(&self, pos: usize) -> Result<u8> {
        Ok(self.array_at::<1>(pos)?[0])
    }

    /// Reads an `i8`.
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    read_int!(u16, peek_u16, u16, 2);
    read_int!(i16, peek_i16, i16, 2);
    read_int!(u32, peek_u32, u32, 4);
    read_int!(i32, peek_i32, i32, 4);
    read_int!(u64, peek_u64, u64, 8);

    /// Reads a 24-bit unsigned value.
    pub fn u24(&mut self) -> Result<u32> {
        let b = self.array::<3>()?;
        Ok(match self.endian {
            Endian::Little => u32::from_le_bytes([b[0], b[1], b[2], 0]),
            Endian::Big => u32::from_be_bytes([0, b[0], b[1], b[2]]),
        })
    }

    /// Reads an `f32` in the current byte order.
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    /// Reads a variable-length value: 7 bits per byte, high bit set means more bytes follow.
    pub fn varlen(&mut self) -> Result<u32> {
        let mut v: u32 = 0;
        loop {
            let b = self.u8()?;
            v = (v << 7) | u32::from(b & 0x7f);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
    }

    /// Checks that `count` items of at least `min_size` bytes fit, before allocating from a count field.
    pub fn check_count(&self, count: usize, min_size: usize) -> Result<usize> {
        let max = self.remaining() / min_size.max(1);
        if count > max {
            return Err(self.error(ErrorKind::TooLarge { count, max }));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const DATA: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];

    #[test]
    fn little_endian() {
        let mut r = Reader::new(&DATA, Endian::Little);
        assert_eq!(r.u16().unwrap(), 0x0201);
        assert_eq!(r.u24().unwrap(), 0x050403);
        assert_eq!(r.pos(), 5);
        r.seek(0).unwrap();
        assert_eq!(r.u32().unwrap(), 0x0403_0201);
        assert_eq!(r.i32().unwrap(), 0x0807_0605);
        r.seek(0).unwrap();
        assert_eq!(r.u64().unwrap(), 0x0807_0605_0403_0201);
        assert_eq!(r.peek_u16(6).unwrap(), 0x0807);
    }

    #[test]
    fn big_endian() {
        let mut r = Reader::new(&DATA, Endian::Big);
        assert_eq!(r.u16().unwrap(), 0x0102);
        assert_eq!(r.u24().unwrap(), 0x030405);
        r.seek(0).unwrap();
        assert_eq!(r.u32().unwrap(), 0x0102_0304);
        r.seek(0).unwrap();
        assert_eq!(r.u64().unwrap(), 0x0102_0304_0506_0708);
        assert_eq!(r.peek_u32(4).unwrap(), 0x0506_0708);
    }

    #[test]
    fn endian_switch_mid_stream() {
        let mut r = Reader::new(&DATA, Endian::Little);
        assert_eq!(r.u16().unwrap(), 0x0201);
        r.set_endian(Endian::Big);
        assert_eq!(r.u16().unwrap(), 0x0304);
    }

    #[test]
    fn signed_and_float() {
        let data = [0xff, 0xfe, 0x00, 0x00, 0x80, 0x3f];
        let mut r = Reader::new(&data, Endian::Little);
        assert_eq!(r.i8().unwrap(), -1);
        assert_eq!(r.i8().unwrap(), -2);
        r.seek(2).unwrap();
        assert_eq!(r.f32().unwrap(), 1.0);
        r.seek(0).unwrap();
        assert_eq!(r.i16().unwrap(), -257);
    }

    #[test]
    fn bom() {
        assert_eq!(Endian::from_bom([0xff, 0xfe]), Some(Endian::Little));
        assert_eq!(Endian::from_bom([0xfe, 0xff]), Some(Endian::Big));
        assert_eq!(Endian::from_bom([0, 0]), None);
        for e in [Endian::Little, Endian::Big] {
            assert_eq!(Endian::from_bom(e.bom()), Some(e));
        }
    }

    #[test]
    fn varlen() {
        let data = [0x7f, 0x81, 0x00, 0x83, 0xff, 0x7f];
        let mut r = Reader::new(&data, Endian::Big);
        assert_eq!(r.varlen().unwrap(), 0x7f);
        assert_eq!(r.varlen().unwrap(), 0x80);
        assert_eq!(r.varlen().unwrap(), 0xffff);
        assert!(r.varlen().is_err());
    }

    #[test]
    fn sub_reports_file_offsets() {
        let r = Reader::new(&DATA, Endian::Little);
        let mut s = r.sub(4, 2).unwrap();
        assert_eq!(s.base(), 4);
        assert_eq!(s.u16().unwrap(), 0x0605);
        let err = s.u8().unwrap_err();
        assert_eq!(err.offset(), 6);
        assert_eq!(
            err.kind(),
            &ErrorKind::UnexpectedEof {
                needed: 1,
                available: 0
            }
        );
        let nested = r.sub(2, 6).unwrap().sub(1, 2).unwrap();
        assert_eq!(nested.base(), 3);
        assert!(r.sub(4, 5).is_err());
        assert!(r.sub(usize::MAX, 2).is_err());
    }

    #[test]
    fn seek_skip_align() {
        let mut r = Reader::new(&DATA, Endian::Little);
        r.skip(1).unwrap();
        r.align(4).unwrap();
        assert_eq!(r.pos(), 4);
        r.align(4).unwrap();
        assert_eq!(r.pos(), 4);
        r.seek(8).unwrap();
        assert!(r.u8().is_err());
        assert!(r.seek(9).is_err());
        r.seek(7).unwrap();
        assert!(r.skip(2).is_err());
        assert_eq!(r.pos(), 7);
        assert!(r.align(16).is_err());
    }

    #[test]
    fn magic() {
        let mut r = Reader::new(b"CSARxxxx", Endian::Little);
        r.expect_magic(*b"CSAR").unwrap();
        let err = r.expect_magic(*b"INFO").unwrap_err();
        assert_eq!(err.offset(), 4);
        assert!(matches!(err.kind(), ErrorKind::BadMagic { .. }));
    }

    #[test]
    fn check_count_caps_allocations() {
        let r = Reader::new(&DATA, Endian::Little);
        assert_eq!(r.check_count(2, 4).unwrap(), 2);
        assert!(r.check_count(3, 4).is_err());
        assert!(r.check_count(usize::MAX, 0).is_err());
        assert!(r.at(8).unwrap().check_count(1, 1).is_err());
    }

    #[test]
    fn truncated_reads_fail_without_moving() {
        for len in 0..DATA.len() {
            let data = &DATA[..len];
            for endian in [Endian::Little, Endian::Big] {
                let mut r = Reader::new(data, endian);
                assert_eq!(r.u64().is_err(), len < 8);
                assert_eq!(r.u32().is_err(), len < 4);
                r.seek(0).unwrap();
                assert_eq!(r.u24().is_err(), len < 3);
                r.seek(0).unwrap();
                assert_eq!(r.u16().is_err(), len < 2);
                r.seek(len).unwrap();
                assert!(r.u8().is_err());
                assert!(r.bytes(1).is_err());
                assert_eq!(r.pos(), len);
            }
        }
    }

    // Small fixed LCG so the garbage test is repeatable.
    fn lcg(state: &mut u32) -> u32 {
        *state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        *state >> 8
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x1234_5678;
        for _ in 0..2000 {
            let len = (lcg(&mut seed) % 64) as usize;
            let data: Vec<u8> = (0..len).map(|_| lcg(&mut seed) as u8).collect();
            let endian = if lcg(&mut seed) & 1 == 0 {
                Endian::Little
            } else {
                Endian::Big
            };
            let mut r = Reader::new(&data, endian);
            for _ in 0..32 {
                let arg = lcg(&mut seed) as usize;
                let wide = arg.wrapping_mul(0x9e37_79b9);
                let _ = match lcg(&mut seed) % 16 {
                    0 => r.u8().map(drop),
                    1 => r.u16().map(drop),
                    2 => r.u24().map(drop),
                    3 => r.u32().map(drop),
                    4 => r.u64().map(drop),
                    5 => r.varlen().map(drop),
                    6 => r.bytes(arg % 80).map(drop),
                    7 => r.seek(arg % 80),
                    8 => r.skip(wide),
                    9 => r.align(arg % 33),
                    10 => r.sub(arg % 80, wide % 80).map(drop),
                    11 => r.slice(wide, arg).map(drop),
                    12 => r.peek_u32(wide).map(drop),
                    13 => r.check_count(wide, arg % 9).map(drop),
                    14 => r.expect_magic(*b"CSAR"),
                    _ => r.at(arg % 80).map(drop),
                };
                assert!(r.pos() <= r.len());
            }
        }
    }
}
