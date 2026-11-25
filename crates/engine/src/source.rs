//! Files stored outside the archive, read through the host.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use sarkit_format::SoundArchive;

/// Why a file could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileError {
    /// The file does not exist.
    Missing,
    /// The data is not ready yet; ask again later.
    NotReady,
    /// The file exists but reading failed.
    Failed,
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FileError::Missing => "missing external file",
            FileError::NotReady => "external file not ready",
            FileError::Failed => "external file could not be read",
        })
    }
}

/// Serves files that an archive names by path, such as streams kept next to it.
pub trait FileSource: Send {
    /// Size of the file at `path` in bytes.
    fn size(&mut self, path: &str) -> Result<u64, FileError>;

    /// Copies bytes of `path` from `offset` into `out` without blocking; returns the count, which is short only at the end of the file.
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, FileError>;
}

/// Files held in memory by path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemorySource {
    files: BTreeMap<String, Vec<u8>>,
}

impl MemorySource {
    /// An empty source.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces the file at `path`.
    pub fn insert(&mut self, path: impl Into<String>, data: Vec<u8>) {
        self.files.insert(path.into(), data);
    }
}

impl FileSource for MemorySource {
    fn size(&mut self, path: &str) -> Result<u64, FileError> {
        let data = self.files.get(path).ok_or(FileError::Missing)?;
        Ok(data.len() as u64)
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, FileError> {
        let data = self.files.get(path).ok_or(FileError::Missing)?;
        let start = usize::try_from(offset).map_or(data.len(), |o| o.min(data.len()));
        let n = out.len().min(data.len() - start);
        out[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }
}

impl<T: FileSource + ?Sized> FileSource for Box<T> {
    fn size(&mut self, path: &str) -> Result<u64, FileError> {
        (**self).size(path)
    }

    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, FileError> {
        (**self).read_at(path, offset, out)
    }
}

/// Why the data of a file table entry could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The entry has no data, or its data is in the archive but broken.
    Format(sarkit_format::Error),
    /// The entry names a separate file that could not be read.
    External {
        /// Path as written in the archive.
        path: String,
        /// What went wrong.
        error: FileError,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Format(e) => write!(f, "{e}"),
            LoadError::External { path, error } => write!(f, "{error}: {path}"),
        }
    }
}

impl core::error::Error for LoadError {}

/// The whole of `path` from `source`.
pub fn read_file(source: &mut dyn FileSource, path: &str) -> Result<Vec<u8>, FileError> {
    let size = usize::try_from(source.size(path)?).map_err(|_| FileError::Failed)?;
    let mut data = vec![0; size];
    let mut pos = 0;
    while pos < size {
        let n = source.read_at(path, pos as u64, &mut data[pos..])?;
        if n == 0 {
            return Err(FileError::Failed);
        }
        pos += n;
    }
    Ok(data)
}

/// The data of file `file_id`, borrowed from the archive or read from `files` when the entry is external.
pub fn load_file<'a>(
    archive: &'a SoundArchive,
    files: Option<&mut dyn FileSource>,
    file_id: u32,
) -> Result<Cow<'a, [u8]>, LoadError> {
    let path = archive
        .file(file_id)
        .and_then(|f| f.location.external_path())
        .map(|p| String::from_utf8_lossy(p).into_owned());
    let Some(path) = path else {
        return archive
            .file_data(file_id)
            .map(Cow::Borrowed)
            .map_err(LoadError::Format);
    };
    let Some(files) = files else {
        let error = FileError::Missing;
        return Err(LoadError::External { path, error });
    };
    match read_file(files, &path) {
        Ok(data) => Ok(Cow::Owned(data)),
        Err(error) => Err(LoadError::External { path, error }),
    }
}

/// A shorter borrow of an optional source, for passing it on more than once.
pub(crate) fn reborrow<'s>(
    files: &'s mut Option<&mut dyn FileSource>,
) -> Option<&'s mut dyn FileSource> {
    match files {
        Some(f) => Some(&mut **f),
        None => None,
    }
}
