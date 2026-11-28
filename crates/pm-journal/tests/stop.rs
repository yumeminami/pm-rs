//! Persistent latch, process-visible locking and clear generation boundaries.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_journal::{StopDirectory, StopError, StopRecord};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "pm-stop-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn directory(&self) -> StopDirectory {
        StopDirectory::new(&self.0).unwrap()
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn record() -> StopRecord {
    StopRecord::new("incident-1", 10, "operator stop").unwrap()
}
#[test]
fn latch_survives_reopen_and_clear_invalidates_every_old_fence() {
    let root = Root::new();
    let directory = root.directory();
    let first = directory.fence().unwrap();
    let second = root.directory().fence().unwrap();
    directory.publish(&record()).unwrap();
    assert!(matches!(first.check(), Err(StopError::Latched)));
    assert!(matches!(root.directory().fence(), Err(StopError::Latched)));
    assert_eq!(root.directory().status().unwrap(), Some(record()));
    assert!(directory
        .clear_approved("old-id", "approval-1", 11)
        .is_err());
    assert!(directory.clear_approved("incident-1", "", 11).is_err());
    assert!(first.check().is_err());
    directory
        .clear_approved("incident-1", "approval-1", 11)
        .unwrap();
    assert!(matches!(first.check(), Err(StopError::GenerationChanged)));
    assert!(matches!(second.check(), Err(StopError::GenerationChanged)));
    root.directory().fence().unwrap().check().unwrap();
    let audit = fs::read_to_string(root.0.join("stop.log")).unwrap();
    assert!(audit.contains("incident-1") && audit.contains("approval-1"));
    assert_eq!(
        fs::metadata(root.0.join("STOP.cleared"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}
#[test]
fn actual_write_guard_excludes_publication_and_releases_on_drop() {
    let root = Root::new();
    let directory = root.directory();
    let fence = directory.fence().unwrap();
    let writing = fence.guard().unwrap();
    assert!(matches!(directory.publish(&record()), Err(StopError::Busy)));
    drop(writing);
    directory.publish(&record()).unwrap();
    assert!(fence.guard().is_err());
}
#[test]
fn corrupted_files_and_replaced_roots_fail_closed() {
    let root = Root::new();
    let directory = root.directory();
    let fence = directory.fence().unwrap();
    fs::write(root.0.join("STOP"), "malformed").unwrap();
    assert!(fence.check().is_err());
    assert!(directory.status().is_err());
    assert!(directory
        .clear_approved("incident-1", "approval-1", 11)
        .is_err());
    fs::remove_file(root.0.join("STOP")).unwrap();
    symlink("missing", root.0.join("STOP")).unwrap();
    assert!(fence.check().is_err());
    fs::remove_file(root.0.join("STOP")).unwrap();
    fs::write(root.0.join("STOP.cleared"), "broken").unwrap();
    fs::set_permissions(
        root.0.join("STOP.cleared"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(fence.check().is_err());
    assert!(directory.status().is_err());
    fs::remove_file(root.0.join("STOP.cleared")).unwrap();
    let moved = root.0.join("old");
    // Retaining the original root's inode in a child defeats inode-reuse flukes.
    let replacement = root.0.with_extension("moved");
    fs::rename(&root.0, &replacement).unwrap();
    fs::create_dir(&root.0).unwrap();
    fs::rename(&replacement, moved).unwrap();
    assert!(fence.check().is_err());
}
#[test]
fn failed_audit_cannot_prevent_stop_or_allow_clear() {
    let root = Root::new();
    let directory = root.directory();
    let fence = directory.fence().unwrap();
    let path = root.0.join("stop.log");
    let file = fs::File::create(&path).unwrap();
    file.set_len(16_777_216).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(directory.publish(&record()).is_err());
    assert!(matches!(fence.check(), Err(StopError::Latched)));
    assert!(directory
        .clear_approved("incident-1", "approval-1", 11)
        .is_err());
    assert!(matches!(fence.check(), Err(StopError::Latched)));
}
#[test]
fn clear_generation_written_before_unlink_is_safe_after_interruption() {
    let root = Root::new();
    let directory = root.directory();
    let old = directory.fence().unwrap();
    directory.publish(&record()).unwrap();
    let path = root.0.join("STOP.cleared");
    fs::write(&path, "clear=1\t1\tincident-1\t11\tapproval-1").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(old.check().is_err());
    directory
        .clear_approved("incident-1", "approval-1", 12)
        .unwrap();
    assert!(matches!(old.check(), Err(StopError::GenerationChanged)));
    directory.fence().unwrap().check().unwrap();
}
