//! Hash and copy complete backup evidence without retaining its prefix in RAM.
use std::io::{self, ErrorKind, Read, Seek, Write};

pub(crate) fn transfer(
    source: &mut (impl Read + Seek),
    target: &mut impl Write,
) -> io::Result<(u64, [u8; 32])> {
    source.rewind()?;
    let mut scratch = [0; 64 * 1024];
    let mut hash = pm_codec::Sha256State::default();
    let mut bytes = 0u64;
    loop {
        let n = match source.read(&mut scratch) {
            Ok(0) => return Ok((bytes, hash.digest())),
            Ok(n) => n,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let chunk = scratch.get(..n).ok_or(ErrorKind::InvalidData)?;
        hash.update(chunk).map_err(|_| ErrorKind::InvalidData)?;
        target.write_all(chunk)?;
        bytes = bytes
            .checked_add(u64::try_from(n).map_err(|_| ErrorKind::InvalidData)?)
            .ok_or(ErrorKind::InvalidData)?;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::disallowed_macros)]
    use super::*;
    use std::io::Cursor;
    #[test]
    fn multi_chunk_hash_and_copy_match_whole_file() {
        let bytes = vec![b'P'; 131_095];
        let mut source = Cursor::new(&bytes);
        source.set_position(111);
        let mut copied = Vec::new();
        assert_eq!(
            transfer(&mut source, &mut copied).unwrap(),
            (131_095, pm_codec::sha256(&bytes))
        );
        assert_eq!(copied, bytes);
    }
    #[test]
    fn failed_or_zero_write_never_completes_the_copy() {
        struct Target(bool);
        impl Write for Target {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                if self.0 {
                    Ok(0)
                } else {
                    Err(ErrorKind::Other.into())
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        for zero in [false, true] {
            assert_eq!(
                transfer(&mut Cursor::new(b"evidence"), &mut Target(zero))
                    .unwrap_err()
                    .kind(),
                if zero {
                    ErrorKind::WriteZero
                } else {
                    ErrorKind::Other
                }
            );
        }
    }
    #[test]
    fn source_changed_during_copy_never_publishes_or_truncates() {
        use crate::open::GENESIS;
        use std::{fs, io::SeekFrom};
        struct Changing {
            cursor: Cursor<Vec<u8>>,
            rewinds: u64,
        }
        impl Read for Changing {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                self.cursor.read(out)
            }
        }
        impl Seek for Changing {
            fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
                if position == SeekFrom::Start(0) {
                    self.rewinds = self.rewinds.saturating_add(1);
                    if self.rewinds == 2 {
                        *self.cursor.get_mut().last_mut().unwrap() ^= 1;
                    }
                }
                self.cursor.seek(position)
            }
        }
        let (dir, writer) = crate::common::fresh("stream-changing-source");
        drop(writer);
        let mut bytes = fs::read(dir.0.join(GENESIS)).unwrap();
        let at = u64::try_from(bytes.len()).unwrap();
        bytes.extend(b"PMJ1");
        fs::write(dir.0.join(GENESIS), &bytes).unwrap();
        let mut source = Changing {
            cursor: Cursor::new(bytes.clone()),
            rewinds: 0,
        };
        let result = crate::backup::cut_from(
            &dir.0,
            0,
            &mut source,
            crate::CutKind::Torn,
            at,
            4,
            "auto:\ttest changed source",
        );
        assert_eq!(
            result.err(),
            Some(crate::OpenError::BackupFailed(ErrorKind::InvalidData))
        );
        assert_eq!(fs::read(dir.0.join(GENESIS)).unwrap(), bytes);
        let backup = dir.0.join("backup").join(format!("{GENESIS}.cut-{at}.1"));
        assert!(!backup.exists());
        assert!(!backup.with_added_extension("note").exists());
    }
}
