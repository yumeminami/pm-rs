//! Shared reopen and Known-open test helpers for the pm-journal tests.
use super::common::Dir;
use pm_journal::{LiveBound::Known, OpenError, OpenReport, RecordedSync, Writer};
use std::{collections::BTreeMap, fs, io::Write, path::PathBuf, time::SystemTime};
pub const SEG: &str = "seg-00000000000000000001.pmj";
pub const TWO: &str = "seg-00000000000000000002.pmj";
pub const TMP: &str = "seg-00000000000000000001.pmj.tmp";
pub fn snapshot(dir: &Dir) -> BTreeMap<PathBuf, (Option<Vec<u8>>, u64, SystemTime)> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(&dir.0).unwrap() {
        let path = entry.unwrap().path();
        let metadata = path.metadata().unwrap();
        if metadata.is_dir() {
            assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        }
        let bytes = (!metadata.is_dir()).then(|| fs::read(&path).unwrap());
        entries.insert(path, (bytes, metadata.len(), metadata.modified().unwrap()));
    }
    entries
}
pub fn reopen(d: &Dir, p: RecordedSync) -> Result<(Writer, OpenReport), OpenError> {
    Writer::open_live(&d.0, 7, Known(p))
}
pub fn recorded(tag: &str) -> (Dir, RecordedSync) {
    let (d, w) = super::common::fresh(tag);
    (d, w.synced_point().unwrap())
}
pub fn refused(d: &Dir, p: RecordedSync, error: OpenError) {
    let before = snapshot(d);
    assert_eq!(reopen(d, p).err(), Some(error));
    assert_eq!(snapshot(d), before);
}
pub fn tail(d: &Dir, bytes: &[u8]) {
    fs::File::options()
        .append(true)
        .open(d.0.join(SEG))
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

pub fn commit(w: &mut Writer) -> (u64, u64) {
    let p = w.commit().unwrap().unwrap();
    (p.first_seq(), p.last_seq())
}
