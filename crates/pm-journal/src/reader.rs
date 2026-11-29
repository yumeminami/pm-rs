//! One bounded frame at a time. Framing errors poison the cursor; recovery must
//! explicitly classify the suffix instead of skipping to another record.
use pm_codec::{decode_at, header_len_at, DecodeError, RecordView, HEADER_LEN, MAGIC};
use std::{
    fs::File,
    io::{self, ErrorKind, Read, Seek, SeekFrom},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameReadError {
    Io(ErrorKind),
    Frame(DecodeError),
    Failed,
}
impl From<io::Error> for FrameReadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}
impl From<DecodeError> for FrameReadError {
    fn from(error: DecodeError) -> Self {
        Self::Frame(error)
    }
}
impl std::fmt::Display for FrameReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for FrameReadError {}

/// Reads and checks PMJ1 frames with at most MAX_PAYLOAD + HEADER_LEN bytes of
/// reusable frame storage. Does not acquire a lock, validate sequence continuity
/// or grant send authority. The caller owns journal stability and any I/O buffer.
pub struct FrameReader<R> {
    input: R,
    bytes: Vec<u8>,
    offset: u64,
    failed: bool,
}
impl<R: Read> FrameReader<R> {
    pub fn new(input: R) -> Self {
        Self {
            input,
            bytes: Vec::new(),
            offset: 0,
            failed: false,
        }
    }
    /// Exclusive end of the verified prefix; unchanged by EOF or an error.
    pub fn offset(&self) -> u64 {
        self.offset
    }
    /// The underlying input may have read ahead. Seek explicitly before repair.
    pub(crate) fn into_inner(self) -> R {
        self.input
    }
    /// Internal chain scanner hashes this only after a successful frame read.
    pub(crate) fn frame_bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// EOF is clean only at a frame boundary. After an error, all calls refuse.
    pub fn next_record(&mut self) -> Result<Option<RecordView<'_>>, FrameReadError> {
        if self.failed {
            return Err(FrameReadError::Failed);
        }
        self.failed = true;
        self.bytes.clear();
        self.bytes.reserve_exact(HEADER_LEN);
        self.bytes.resize(HEADER_LEN, 0);
        match fill(&mut self.input, &mut self.bytes)? {
            0 => {
                self.failed = false;
                return Ok(None);
            }
            HEADER_LEN => {}
            _ => return Err(DecodeError::Short.into()),
        }
        if self.bytes.get(..MAGIC.len()) != Some(MAGIC.as_slice()) {
            return Err(DecodeError::BadMagic.into());
        }
        let len = header_len_at(&self.bytes, 0).ok_or(DecodeError::LenTooBig)?;
        let len = usize::try_from(len).map_err(|_| DecodeError::LenTooBig)?;
        let end = HEADER_LEN.checked_add(len).ok_or(DecodeError::LenTooBig)?;
        self.bytes.reserve_exact(len);
        self.bytes.resize(end, 0);
        let payload = self.bytes.get_mut(HEADER_LEN..).ok_or(DecodeError::Short)?;
        if fill(&mut self.input, payload)? != len {
            return Err(DecodeError::Short.into());
        }
        let record = decode_at(&self.bytes, 0)?;
        self.offset = self
            .offset
            .checked_add(u64::try_from(end).map_err(|_| DecodeError::LenTooBig)?)
            .ok_or(FrameReadError::Io(ErrorKind::InvalidData))?;
        self.failed = false;
        Ok(Some(record))
    }
}
fn fill(input: &mut impl Read, mut bytes: &mut [u8]) -> io::Result<usize> {
    let wanted = bytes.len();
    while !bytes.is_empty() {
        let read = match input.read(bytes) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        bytes = bytes.get_mut(read..).ok_or(ErrorKind::InvalidData)?;
    }
    Ok(wanted.saturating_sub(bytes.len()))
}

/// Eligible auto-cut suffixes fit one buffered round. Read exactly that bounded
/// suffix, refusing changed length instead of extending an allocation to EOF.
pub(crate) fn suffix(file: &mut File, at: u64) -> io::Result<Vec<u8>> {
    let len = file
        .metadata()?
        .len()
        .checked_sub(at)
        .filter(|&len| len <= pm_codec::MAX_ROUND_BYTES)
        .ok_or(ErrorKind::InvalidData)?;
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = vec![0; usize::try_from(len).map_err(|_| ErrorKind::InvalidData)?];
    file.read_exact(&mut bytes)?;
    if fill(file, &mut [0; 1])? != 0 {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "reader_tests.rs"]
mod tests;
