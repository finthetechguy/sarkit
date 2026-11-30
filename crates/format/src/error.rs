//! Errors with a file offset and a structure path.

use alloc::vec::Vec;
use core::fmt;

/// Result type used by the format crate.
pub type Result<T, E = Error> = core::result::Result<T, E>;

/// One step in a structure path, like `INFO` or `SoundInfo[12]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PathSeg {
    /// A named field or block.
    Field(&'static str),
    /// An entry in a table.
    Item(&'static str, usize),
}

impl fmt::Display for PathSeg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathSeg::Field(name) => f.write_str(name),
            PathSeg::Item(name, index) => write!(f, "{name}[{index}]"),
        }
    }
}

impl From<&'static str> for PathSeg {
    fn from(name: &'static str) -> Self {
        PathSeg::Field(name)
    }
}

impl From<(&'static str, usize)> for PathSeg {
    fn from((name, index): (&'static str, usize)) -> Self {
        PathSeg::Item(name, index)
    }
}

/// What went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A read went past the end of the data.
    UnexpectedEof {
        /// Bytes the read needed.
        needed: usize,
        /// Bytes left at that position.
        available: usize,
    },
    /// An offset or range points outside the data.
    OutOfBounds {
        /// Start of the range.
        start: usize,
        /// Length of the range.
        len: usize,
    },
    /// A block or file starts with the wrong magic.
    BadMagic {
        /// The magic that was expected.
        expected: [u8; 4],
        /// The magic that was found.
        found: [u8; 4],
    },
    /// A count field asks for more items than the data can hold.
    TooLarge {
        /// The count that was read.
        count: usize,
        /// The most items that can fit.
        max: usize,
    },
    /// A value is not allowed here.
    Invalid(&'static str),
    /// A file has no data inside the archive.
    MissingFile {
        /// The file ID.
        file_id: u32,
        /// Why the data is missing.
        reason: &'static str,
    },
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::UnexpectedEof { needed, available } => {
                write!(
                    f,
                    "unexpected end of data (needed {needed}, have {available})"
                )
            }
            ErrorKind::OutOfBounds { start, len } => {
                write!(f, "range 0x{start:x}+0x{len:x} out of bounds")
            }
            ErrorKind::BadMagic { expected, found } => write!(
                f,
                "bad magic (expected {}, found {})",
                Magic(expected),
                Magic(found)
            ),
            ErrorKind::TooLarge { count, max } => {
                write!(f, "count {count} too large (at most {max} fit)")
            }
            ErrorKind::Invalid(what) => f.write_str(what),
            ErrorKind::MissingFile { file_id, reason } => {
                write!(f, "file {file_id} has no data in the archive ({reason})")
            }
        }
    }
}

struct Magic<'a>(&'a [u8; 4]);

impl fmt::Display for Magic<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for &b in self.0 {
            if b.is_ascii_graphic() || b == b' ' {
                write!(f, "{}", b as char)?;
            } else {
                write!(f, "\\x{b:02x}")?;
            }
        }
        Ok(())
    }
}

/// A parse error with the file offset and the structure path where it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    offset: usize,
    path: Vec<PathSeg>,
}

impl Error {
    /// Creates an error at a file offset with an empty path.
    pub fn new(kind: ErrorKind, offset: usize) -> Self {
        Error {
            kind,
            offset,
            path: Vec::new(),
        }
    }

    /// The kind of error.
    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    /// The file offset of the error.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// The structure path, outermost first.
    pub fn path(&self) -> &[PathSeg] {
        &self.path
    }

    /// Adds an outer step to the path.
    pub fn context(mut self, seg: impl Into<PathSeg>) -> Self {
        self.path.insert(0, seg.into());
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, seg) in self.path.iter().enumerate() {
            if i > 0 {
                f.write_str("/")?;
            }
            write!(f, "{seg}")?;
        }
        if !self.path.is_empty() {
            f.write_str(": ")?;
        }
        write!(f, "{} at offset 0x{:x}", self.kind, self.offset)
    }
}

impl core::error::Error for Error {}

/// Adds structure path steps to a `Result`.
pub trait Context<T> {
    /// Adds an outer step to the error path.
    fn context(self, seg: impl Into<PathSeg>) -> Result<T>;
}

impl<T> Context<T> for Result<T> {
    fn context(self, seg: impl Into<PathSeg>) -> Result<T> {
        self.map_err(|e| e.context(seg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn display_with_path() {
        let err: Result<()> = Err(Error::new(
            ErrorKind::Invalid("reference out of bounds"),
            0x1c,
        ));
        let err = err
            .context("ext")
            .context(("SoundInfo", 12))
            .context("INFO")
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "INFO/SoundInfo[12]/ext: reference out of bounds at offset 0x1c"
        );
    }

    #[test]
    fn display_bad_magic() {
        let err = Error::new(
            ErrorKind::BadMagic {
                expected: *b"CSAR",
                found: [b'C', 0, 0xff, b'R'],
            },
            0,
        );
        assert_eq!(
            err.to_string(),
            "bad magic (expected CSAR, found C\\x00\\xffR) at offset 0x0"
        );
    }
}
