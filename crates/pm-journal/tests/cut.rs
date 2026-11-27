//! Exercise recovery, immutable evidence, and restart reporting under the journal lock.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_journal::{self, *};
use std::{fs, path::PathBuf};
mod common;
use common::Dir;
#[path = "common/reopen.rs"]
pub mod reopen_helpers;
use reopen_helpers::*;

struct Torn {
    dir: Dir,
    point: RecordedSync,
    at: u64,
    image: Vec<u8>,
    backup: PathBuf,
}
impl Torn {
    fn new(tag: &str) -> Self {
        Self::from_writer(common::fresh(tag))
    }
    fn from_writer((dir, w): (Dir, Writer)) -> Self {
        let point = w.synced_point().unwrap();
        drop(w);
        let path = dir.0.join(SEG);
        let at = path.metadata().unwrap().len();
        tail(&dir, b"torn");
        let image = fs::read(path).unwrap();
        let backup = dir.0.join("backup").join(format!("{SEG}.cut-{at}.1"));
        Self {
            dir,
            point,
            at,
            image,
            backup,
        }
    }
    fn place(&self, bytes: &[u8]) {
        fs::create_dir(self.dir.0.join("backup")).unwrap();
        fs::write(&self.backup, bytes).unwrap();
    }
    fn open(&self, note: &str) -> Result<(Writer, OpenReport), OpenError> {
        Writer::open_acknowledged(&self.dir.0, 7, OperatorAck::new(note).unwrap())
    }
    fn cut(&self) -> OpenReport {
        self.open("repair").unwrap().1
    }
    fn known(&self) -> OpenReport {
        reopen(&self.dir, self.point).unwrap().1
    }
    fn segment(&self) -> Vec<u8> {
        fs::read(self.dir.0.join(SEG)).unwrap()
    }
}
fn text(bytes: &[u8], note: &str) -> String {
    let hex = pm_codec::sha256(bytes).map(|b| format!("{b:02x}")).concat();
    format!("backup_sha256={hex}\tnote={note}\n")
}
#[test]
fn open_cut_writer_appends_after_cut() {
    let (dir, mut seed) = common::fresh("append-after-cut");
    seed.append(1, 0, 0, b"seed").unwrap();
    seed.commit().unwrap();
    let t = Torn::from_writer((dir, seed));
    let (mut w, report) = t.open("repair").unwrap();
    assert_eq!(report.dropped_torn, None);
    let seq = w.append(1, 0, 0, b"").unwrap();
    assert_eq!((report.last_seq, seq), (Some(2), 3));
    w.commit().unwrap();
    let frame_len = u64::try_from(pm_codec::HEADER_LEN).unwrap();
    assert_eq!(
        t.dir.0.join(SEG).metadata().unwrap().len(),
        t.at.checked_add(frame_len).unwrap()
    );
    let point = w.synced_point().unwrap();
    drop(w);
    let (known, report) = reopen(&t.dir, point).unwrap();
    assert_eq!(report.last_seq, Some(seq));
    assert_eq!(known.synced_point().unwrap(), point);
}
#[test]
fn open_cut_backup_matches_original() {
    let t = Torn::new("matches");
    let (mut w, r) = t.open("repair").unwrap();
    assert_eq!(r.last_seq, Some(1));
    assert_eq!(
        r.cut.unwrap(),
        Cut {
            kind: CutKind::Torn,
            segment: 0,
            at: t.at,
            len: 4,
            backup: t.backup.clone(),
            backup_sha256: pm_codec::sha256(&t.image)
        }
    );
    assert_eq!(fs::read(&t.backup).unwrap(), t.image);
    assert_eq!(t.dir.0.join(SEG).metadata().unwrap().len(), t.at);
    assert_eq!(
        fs::read_to_string(t.backup.with_added_extension("note")).unwrap(),
        text(&t.image, "repair")
    );
    assert_eq!(w.append(1, 0, 0, b"ok").unwrap(), 2);
    assert_eq!(w.commit().unwrap().unwrap().last_seq(), 2);
    drop(w);
    let r = t.known();
    assert_eq!(r.last_seq, Some(2));
    assert_eq!(r.cut, None);
}
fn mismatch(tag: &str) -> (Torn, OpenError) {
    let t = Torn::new(tag);
    let wrong = vec![0; t.image.len()];
    t.place(&wrong);
    let err = t.open("repair").err().unwrap();
    assert_eq!(
        err,
        OpenError::BackupExists {
            path: t.backup.clone()
        }
    );
    assert_eq!(t.segment(), t.image);
    assert_eq!(fs::read(&t.backup).unwrap(), wrong);
    (t, err)
}
#[test]
fn open_cut_backup_verified_before_truncate() {
    let (t, _) = mismatch("verify");
    let mut entries = fs::read_dir(t.dir.0.join("backup")).unwrap();
    assert!(entries.all(|e| !e.unwrap().file_name().as_encoded_bytes().ends_with(b".tmp")));
    assert!(!t.backup.with_added_extension("note").exists());
}
fn reuse(tag: &str) {
    let t = Torn::new(tag);
    t.place(&t.image);
    let before = t.backup.metadata().unwrap().modified().unwrap();
    assert_eq!(t.cut().cut.unwrap().backup, t.backup);
    assert_eq!(t.backup.metadata().unwrap().modified().unwrap(), before);
    assert_eq!(fs::read(&t.backup).unwrap(), t.image);
    assert_eq!(t.dir.0.join(SEG).metadata().unwrap().len(), t.at);
    assert!(t.backup.with_added_extension("note").is_file());
}
#[test]
fn open_cut_backup_link_eexist_verified() {
    reuse("link-same");
    mismatch("link-different");
}
#[test]
fn open_note_mismatch_names_sidecar() {
    let t = Torn::new("note-collision");
    t.place(&t.image);
    let path = t.backup.with_added_extension("note");
    let wrong = format!("backup_sha256={:064}\tnote=repair\n", 0);
    fs::write(&path, &wrong).unwrap();
    let expected = OpenError::BackupExists { path: path.clone() };
    assert_eq!(t.open("repair").err().unwrap(), expected);
    assert!(t.segment() == t.image && fs::read_to_string(&path).unwrap() == wrong);
    let original = text(&t.image, "A");
    fs::write(&path, &original).unwrap();
    let e = t.open("B").err().unwrap();
    assert_eq!(e.to_string(),format!("{}: holds a different note; retry with the original note (the exact text stored there)",path.display()));
    assert_eq!(e, OpenError::BackupExists { path: path.clone() });
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(t.segment(), t.image);
    assert_eq!(t.open("A").unwrap().1.cut.unwrap().backup, t.backup);
}
#[test]
fn open_cut_replaces_stale_publish_tmp() {
    let t = Torn::new("stale-publish");
    fs::create_dir(t.dir.0.join("backup")).unwrap();
    let paths = ["tmp", "note.tmp"].map(|s| t.backup.with_added_extension(s));
    for path in &paths {
        fs::write(path, b"junk").unwrap();
    }
    assert_eq!(t.cut().cut.unwrap().backup, t.backup);
    assert_eq!(t.dir.0.join(SEG).metadata().unwrap().len(), t.at);
    assert_eq!(fs::read(t.backup).unwrap(), t.image);
    assert!(paths.iter().all(|p| !p.exists()));
}

#[test]
fn open_cut_backup_alias_refused() {
    for sidecar in [false, true] {
        for symlink in [false, true] {
            let t = Torn::new("alias");
            let path = if sidecar {
                t.place(&t.image);
                t.backup.with_added_extension("note")
            } else {
                fs::create_dir(t.dir.0.join("backup")).unwrap();
                t.backup.clone()
            };
            let live = t.dir.0.join(SEG);
            if symlink {
                std::os::unix::fs::symlink(live, &path).unwrap();
            } else {
                fs::hard_link(live, &path).unwrap();
            }
            assert_eq!(
                t.open("repair").err().unwrap(),
                OpenError::BackupExists { path }
            );
            assert_eq!(t.segment(), t.image);
        }
    }
}
