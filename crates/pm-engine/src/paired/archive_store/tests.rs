//! Independent cache damage and publication tests; no venue or journal authority.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
use super::*;
use std::{
    os::unix::fs::symlink,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "pm-archive-store-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn store(&self) -> Store {
        Store::new(&self.0)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn key(index: u16, tail: u64) -> Hash {
    let mut key = [0; 32];
    key[..2].copy_from_slice(&(index * 16).to_be_bytes());
    key[24..].copy_from_slice(&tail.to_le_bytes());
    key
}
fn put(store: &mut Store, keys: &[Hash], value: &[u8]) {
    let prepared = store.prepare(keys, value.to_vec()).unwrap();
    store.publish(prepared).unwrap();
}
fn value(store: &mut Store, key: Hash) -> Vec<u8> {
    store.get(key).unwrap().unwrap().as_ref().clone()
}
#[cfg(feature = "auto-strategy")]
#[test]
fn authenticated_versions_require_exact_previous_values_and_keep_namespaces_separate() {
    let home = Home::new();
    let mut paper = home.store();
    put(&mut paper, &[key(0, 1)], b"paper");
    let mut history = Store::authenticated(&home.0);
    put(&mut history, &[key(0, 1), key(1, 1)], b"old");
    assert!(history
        .replace(&[key(0, 1)], sha256(b"wrong"), b"new".to_vec())
        .is_err());
    assert!(history
        .replace(&[key(0, 1), key(1, 2)], sha256(b"old"), b"new".to_vec())
        .is_err());
    let change = history
        .replace(&[key(0, 1), key(1, 1)], sha256(b"old"), b"new".to_vec())
        .unwrap();
    history.publish(change).unwrap();
    assert_eq!(value(&mut history, key(0, 1)), b"new");
    assert_eq!(value(&mut history, key(1, 1)), b"new");
    assert!(history
        .replace(&[key(0, 1)], sha256(b"old"), b"again".to_vec())
        .is_err());
    assert!(paper
        .replace(&[key(0, 1)], sha256(b"paper"), b"changed".to_vec())
        .is_err());
    drop(history);
    assert_eq!(value(&mut paper, key(0, 1)), b"paper");
}
#[test]
fn membership_absence_shard_collisions_and_content_reuse_are_exact() {
    let home = Home::new();
    let mut store = home.store();
    assert!(store.get(key(0, 1)).unwrap().is_none());
    assert!(store.root.is_none());
    put(&mut store, &[key(0, 1), key(0, 2), key(4095, 3)], b"one");
    put(&mut store, &[key(0, 4)], b"two");
    put(&mut store, &[key(4095, 5)], b"one");
    for k in [key(0, 1), key(0, 2), key(4095, 3), key(4095, 5)] {
        assert_eq!(value(&mut store, k), b"one");
    }
    assert_eq!(value(&mut store, key(0, 4)), b"two");
    assert!(store.get(key(0, 99)).unwrap().is_none());
    assert!(store.get(key(1, 1)).unwrap().is_none());
    assert!(store.prepare(&[key(0, 1)], b"changed".to_vec()).is_err());
    assert_eq!(value(&mut store, key(0, 1)), b"one");
    assert_eq!(store.buckets[0].length, 192);
    assert_eq!(store.buckets[4095].length, 128);
}
#[test]
fn missing_truncated_changed_or_reordered_shards_cannot_prove_absence() {
    for damage in 0..4 {
        let home = Home::new();
        let mut store = home.store();
        put(&mut store, &[key(0, 1), key(0, 2)], b"archive");
        let file = bucket_path(store.root.as_ref().unwrap(), 0);
        let mut bytes = fs::read(&file).unwrap();
        match damage {
            0 => fs::remove_file(&file).unwrap(),
            1 => fs::write(&file, &bytes[..63]).unwrap(),
            2 => {
                bytes[63] ^= 1;
                fs::write(&file, &bytes).unwrap();
            }
            _ => {
                bytes.rotate_left(64);
                fs::write(&file, &bytes).unwrap();
            }
        }
        assert!(store.get(key(0, 1)).is_err());
        assert!(store.get(key(0, 99)).is_err());
        assert!(store.prepare(&[key(0, 99)], b"new".to_vec()).is_err());
    }
}
#[test]
fn capsule_hash_and_regular_file_identity_are_checked() {
    for damage in 0..3 {
        let home = Home::new();
        let mut store = home.store();
        put(&mut store, &[key(0, 1)], b"correct");
        store.cache.clear();
        let file = value_path(store.root.as_ref().unwrap(), sha256(b"correct"));
        match damage {
            0 => fs::write(&file, b"changed").unwrap(),
            1 => fs::remove_file(&file).unwrap(),
            _ => {
                let external = home.0.join("outside");
                fs::write(&external, b"correct").unwrap();
                fs::remove_file(&file).unwrap();
                symlink(external, &file).unwrap();
            }
        }
        assert!(store.get(key(0, 1)).is_err());
    }
    let home = Home::new();
    let mut store = home.store();
    put(&mut store, &[key(0, 1)], b"correct");
    let file = bucket_path(store.root.as_ref().unwrap(), 0);
    let external = home.0.join("outside");
    fs::copy(&file, &external).unwrap();
    fs::remove_file(&file).unwrap();
    symlink(&external, &file).unwrap();
    assert!(store.get(key(0, 1)).is_err());
    assert!(store.prepare(&[key(0, 2)], b"new".to_vec()).is_err());
    assert_eq!(fs::metadata(&external).unwrap().len(), 64);
}
#[test]
fn partial_publication_and_stale_preparations_poison_every_future_operation() {
    let home = Home::new();
    let mut store = home.store();
    let prepared = store
        .prepare(&[key(0, 1), key(1, 2)], b"new".to_vec())
        .unwrap();
    let file = bucket_path(store.root.as_ref().unwrap(), 1);
    fs::write(file, b"interference").unwrap();
    assert!(store.publish(prepared).is_err());
    assert_eq!(store.buckets[0].length, 64); // A successful first write is not publication.
    assert!(store.get(key(0, 1)).is_err());
    assert!(store.get(key(2, 99)).is_err());
    assert!(store.prepare(&[key(2, 99)], b"later".to_vec()).is_err());
    drop(store);
    let mut store = home.store();
    let first = store.prepare(&[key(0, 1)], b"one".to_vec()).unwrap();
    let second = store.prepare(&[key(1, 2)], b"two".to_vec()).unwrap();
    store.publish(first).unwrap();
    assert!(store.publish(second).is_err());
    assert!(store.get(key(0, 1)).is_err());
}
#[test]
fn rebuilding_discards_only_flat_derived_caches_and_preserves_other_evidence() {
    let home = Home::new();
    let mut old = home.store();
    put(&mut old, &[key(0, 1)], b"old");
    let stale = old.root.take().unwrap();
    drop(old); // Model lost cleanup; no process-kill claim.
    fs::write(bucket_path(&stale, 0), b"damaged disposable index").unwrap();
    let keep = home.0.join("evidence/independent-evidence");
    fs::write(&keep, b"keep").unwrap();
    let mut rebuilt = home.store();
    put(&mut rebuilt, &[key(0, 1)], b"old");
    assert_eq!(value(&mut rebuilt, key(0, 1)), b"old");
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
    let current = rebuilt.root.take().unwrap();
    drop(rebuilt);
    fs::write(current.join("user-file"), b"preserve").unwrap();
    let mut refused = home.store();
    assert!(refused.prepare(&[key(0, 1)], b"old".to_vec()).is_err());
    assert_eq!(fs::read(current.join("user-file")).unwrap(), b"preserve");
}
#[test]
fn partial_marker_is_disposable_but_cache_and_parent_symlinks_are_not_followed() {
    let home = Home::new();
    fs::create_dir(home.0.join("evidence")).unwrap();
    let stale = home.0.join(format!("evidence/{PREFIX}1-0"));
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("MARKER"), b"derived-").unwrap();
    let mut store = home.store();
    put(&mut store, &[key(0, 1)], b"value");
    assert!(!stale.exists());
    drop(store);
    let outside = home.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("preserve"), b"keep").unwrap();
    symlink(&outside, &stale).unwrap();
    let mut store = home.store();
    assert!(store.prepare(&[key(0, 1)], b"v".to_vec()).is_err());
    assert_eq!(fs::read(outside.join("preserve")).unwrap(), b"keep");
    drop(store);
    fs::remove_file(&stale).unwrap();
    fs::remove_dir(home.0.join("evidence")).unwrap();
    symlink(&outside, home.0.join("evidence")).unwrap();
    let mut store = home.store();
    assert!(store.prepare(&[key(0, 1)], b"v".to_vec()).is_err());
    assert_eq!(fs::read(outside.join("preserve")).unwrap(), b"keep");
}
#[test]
fn input_and_shard_capacity_reject_before_visible_changes() {
    let home = Home::new();
    let mut store = home.store();
    assert!(store.prepare(&[], b"v".to_vec()).is_err());
    assert!(store.prepare(&[key(0, 1)], Vec::new()).is_err());
    assert!(store
        .prepare(&[key(0, 1)], vec![0; VALUE_LIMIT + 1])
        .is_err());
    assert!(store
        .prepare(&[key(0, 1), key(0, 1)], b"v".to_vec())
        .is_err());
    assert!(store.root.is_none());
    store.initialize().unwrap();
    let mut bytes = Vec::new();
    for id in 0..SHARD_LIMIT / 64 {
        bytes.extend_from_slice(&key(0, u64::try_from(id).unwrap()));
        bytes.extend_from_slice(&sha256(b"v"));
    }
    let mut h = Sha256State::default();
    h.update(&bytes).unwrap();
    fs::write(bucket_path(store.root.as_ref().unwrap(), 0), &bytes).unwrap();
    store.buckets[0] = Bucket {
        length: bytes.len(),
        hash: h,
    };
    assert!(store.prepare(&[key(0, u64::MAX)], b"v".to_vec()).is_err());
    assert_eq!(store.buckets[0].length, SHARD_LIMIT);
    assert!(!store.poisoned);
    put(&mut store, &[key(4095, 1)], b"v");
    assert_eq!(value(&mut store, key(4095, 1)), b"v");
}
#[test]
fn every_shard_address_and_cache_eviction_preserve_lookup() {
    let home = Home::new();
    let mut store = home.store();
    let keys: Vec<_> = (0..4096).map(|id| key(id, 1)).collect();
    put(&mut store, &keys, b"many");
    for id in 0..4096 {
        assert_eq!(value(&mut store, key(id, 1)), b"many");
    }
    for id in 2..12 {
        put(&mut store, &[key(0, id)], &id.to_le_bytes());
    }
    assert_eq!(store.cache.len(), 8);
    assert_eq!(value(&mut store, key(4095, 1)), b"many");
    assert_eq!(value(&mut store, key(0, 11)), 11u64.to_le_bytes());
}

#[test]
fn preparations_are_bound_to_one_owner_even_at_the_same_revision() {
    let first = Home::new();
    let second = Home::new();
    let mut a = first.store();
    let mut b = second.store();
    let prepared = a.prepare(&[key(0, 1)], b"one".to_vec()).unwrap();
    let _other = b.prepare(&[key(0, 2)], b"two".to_vec()).unwrap();
    assert!(b.publish(prepared).is_err());
    assert!(b.get(key(0, 1)).is_err());
    assert!(a.get(key(0, 1)).unwrap().is_none());
}

#[cfg(feature = "auto-strategy")]
#[test]
fn checkpoint_preserves_latest_capsule_per_key_across_replacement() {
    let first = Home::new();
    let second = Home::new();
    let mut source = Store::authenticated(&first.0);
    let mut restored = Store::authenticated(&second.0);
    let a = key(0, 1);
    let b = key(1, 2);
    put(&mut source, &[a, b], b"original");
    let change = source
        .replace(&[b], sha256(b"original"), b"updated".to_vec())
        .unwrap();
    source.publish(change).unwrap();
    assert!(source.checkpoint_capsules(1).is_err());
    restored
        .install_capsules(source.checkpoint_capsules(1024).unwrap())
        .unwrap();
    assert_eq!(value(&mut restored, a), b"original");
    assert_eq!(value(&mut restored, b), b"updated");
    assert!(restored.get(key(2, 3)).unwrap().is_none());
}
