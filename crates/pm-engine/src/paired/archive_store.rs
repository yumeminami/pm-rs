//! Journal-derived bounded shards. A cached checksum is never its own authority.
//! Expected lengths/hashes live only in the exclusive owner and rebuild on replay.
use crate::{require, Error, Result};
use pm_codec::{sha256, Sha256State};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const SHARDS: usize = 4096;
pub(super) const SHARD_LIMIT: usize = 4 * 1024 * 1024;
pub(super) const VALUE_LIMIT: usize = 4 * 1024 * 1024;
const KEY_LIMIT: usize = 4102;
#[cfg(any(feature = "paired-paper", test))]
const PREFIX: &str = "paired-cache-v1-";
#[cfg(any(feature = "paired-paper", test))]
const MARKER: &[u8] = b"derived-paired-archive-v1\n";
#[derive(Clone, Copy)]
enum Namespace {
    #[cfg(any(feature = "paired-paper", test))]
    Paired,
    #[cfg(feature = "auto-strategy")]
    Authenticated,
}
impl Namespace {
    fn prefix(self) -> &'static str {
        match self {
            #[cfg(any(feature = "paired-paper", test))]
            Self::Paired => PREFIX,
            #[cfg(feature = "auto-strategy")]
            Self::Authenticated => "authenticated-history-v1-",
        }
    }
    fn marker(self) -> &'static [u8] {
        match self {
            #[cfg(any(feature = "paired-paper", test))]
            Self::Paired => MARKER,
            #[cfg(feature = "auto-strategy")]
            Self::Authenticated => b"derived-authenticated-history-v1\n",
        }
    }
    fn replaceable(self) -> bool {
        match self {
            #[cfg(any(feature = "paired-paper", test))]
            Self::Paired => false,
            #[cfg(feature = "auto-strategy")]
            Self::Authenticated => true,
        }
    }
}
type Hash = [u8; 32];

#[derive(Clone, Default)]
struct Bucket {
    length: usize,
    hash: Sha256State,
}
struct Patch {
    index: usize,
    previous: usize,
    bytes: Vec<u8>,
    next: Bucket,
}
pub(super) struct Prepared {
    owner: Arc<()>,
    revision: u64,
    hash: Hash,
    value: Arc<Vec<u8>>,
    patches: Vec<Patch>,
}
impl Prepared {
    #[cfg(feature = "auto-strategy")]
    pub fn value(&self) -> (Arc<Vec<u8>>, Hash) {
        (self.value.clone(), self.hash)
    }
}
pub(super) struct Store {
    namespace: Namespace,
    identity: Arc<()>,
    journal: PathBuf,
    root: Option<PathBuf>,
    buckets: Vec<Bucket>,
    cache: VecDeque<(Hash, Arc<Vec<u8>>)>,
    revision: u64,
    poisoned: bool,
}
fn shard(key: Hash) -> usize {
    let [a, b, ..] = key;
    usize::from(u16::from_be_bytes([a, b]) / 16)
}
fn bucket_path(root: &Path, index: usize) -> PathBuf {
    root.join(format!("b-{index:03x}"))
}
fn value_path(root: &Path, hash: Hash) -> PathBuf {
    root.join(format!("v-{}", hex::encode(hash)))
}
fn regular(path: &Path, append: bool) -> Result<File> {
    let before = fs::symlink_metadata(path)?;
    require(before.file_type().is_file(), "paired cache regular file")?;
    let file = File::options().read(true).append(append).open(path)?;
    let actual = file.metadata()?;
    require(
        actual.file_type().is_file()
            && actual.dev() == before.dev()
            && actual.ino() == before.ino(),
        "paired cache file replaced",
    )?;
    Ok(file)
}
fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut file = regular(path, false)?;
    let length =
        usize::try_from(file.metadata()?.len()).map_err(|_| Error::Invalid("paired cache size"))?;
    require(length <= limit, "paired cache size")?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    let mut extra = [0; 1];
    require(file.read(&mut extra)? == 0, "paired cache grew during read")?;
    Ok(bytes)
}
fn hex_name(value: &str, prefix: &str, digits: usize) -> bool {
    value.strip_prefix(prefix).is_some_and(|tail| {
        tail.len() == digits
            && tail
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    })
}
fn cache_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|tail| {
        tail.split_once('-').is_some_and(|(pid, attempt)| {
            !pid.is_empty()
                && !attempt.is_empty()
                && pid.bytes().all(|c| c.is_ascii_digit())
                && attempt.bytes().all(|c| c.is_ascii_digit())
        })
    })
}
fn remove_cache(root: &Path, namespace: Namespace) -> Result<()> {
    require(
        fs::symlink_metadata(root)?.file_type().is_dir(),
        "paired cache directory",
    )?;
    // The marker can be missing/partially written after interruption. Even then,
    // only this exact flat cache namespace is removable; no symlink is followed.
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or(Error::Invalid("paired cache entry name"))?;
        require(
            entry.file_type()?.is_file(),
            "paired cache unexpected entry type",
        )?;
        if name == "MARKER" {
            require(
                namespace
                    .marker()
                    .starts_with(&read(&entry.path(), namespace.marker().len())?),
                "paired cache marker",
            )?;
        } else {
            require(
                hex_name(name, "b-", 3) || hex_name(name, "v-", 64),
                "paired cache unexpected entry",
            )?;
        }
    }
    for entry in fs::read_dir(root)? {
        fs::remove_file(entry?.path())?;
    }
    fs::remove_dir(root)?;
    Ok(())
}
impl Store {
    #[cfg(any(feature = "paired-paper", test))]
    pub fn new(journal: &Path) -> Self {
        Self::with_namespace(journal, Namespace::Paired)
    }
    #[cfg(feature = "auto-strategy")]
    pub fn authenticated(journal: &Path) -> Self {
        Self::with_namespace(journal, Namespace::Authenticated)
    }
    fn with_namespace(journal: &Path, namespace: Namespace) -> Self {
        Self {
            namespace,
            identity: Arc::new(()),
            journal: journal.into(),
            root: None,
            buckets: Vec::new(),
            cache: VecDeque::new(),
            revision: 0,
            poisoned: false,
        }
    }
    pub fn check(&self) -> Result<()> {
        require(!self.poisoned, "paired archive cache poisoned")
    }
    fn initialize(&mut self) -> Result<()> {
        if self.root.is_some() {
            return Ok(());
        }
        let parent = self.journal.join("evidence");
        match fs::DirBuilder::new().mode(0o700).create(&parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                require(
                    fs::symlink_metadata(&parent)?.file_type().is_dir(),
                    "paired evidence directory",
                )?;
            }
            Err(e) => return Err(e.into()),
        }
        for entry in fs::read_dir(&parent)? {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str() {
                if name.starts_with(self.namespace.prefix()) {
                    require(
                        cache_name(name, self.namespace.prefix()),
                        "paired cache directory name",
                    )?;
                    remove_cache(&entry.path(), self.namespace)?;
                }
            }
        }
        for attempt in 0..128 {
            let root = parent.join(format!(
                "{}{}-{attempt}",
                self.namespace.prefix(),
                std::process::id()
            ));
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    self.root = Some(root.clone());
                    File::create_new(root.join("MARKER"))?.write_all(self.namespace.marker())?;
                    self.buckets = vec![Bucket::default(); SHARDS];
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::Invalid("paired cache directory capacity"))
    }
    fn bucket(&self, index: usize) -> Result<Vec<u8>> {
        let Some(bucket) = self.buckets.get(index) else {
            require(self.buckets.is_empty(), "paired cache shard index")?;
            return Ok(Vec::new());
        };
        if bucket.length == 0 {
            return Ok(Vec::new());
        }
        let root = self
            .root
            .as_ref()
            .ok_or(Error::Invalid("paired cache root"))?;
        let bytes = read(&bucket_path(root, index), SHARD_LIMIT)?;
        require(
            bytes.len() == bucket.length && sha256(&bytes) == bucket.hash.digest(),
            "paired cache shard changed",
        )?;
        Ok(bytes)
    }
    pub fn get(&mut self, key: Hash) -> Result<Option<Arc<Vec<u8>>>> {
        self.check()?;
        let result = self.lookup(key);
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
    fn lookup(&mut self, key: Hash) -> Result<Option<Arc<Vec<u8>>>> {
        let bytes = self.bucket(shard(key))?;
        let mut value = None;
        let mut chunks = bytes.chunks_exact(64);
        for entry in &mut chunks {
            if entry.get(..32) == Some(key.as_slice()) {
                require(
                    value.is_none() || self.namespace.replaceable(),
                    "paired cache duplicate key",
                )?;
                value = Some(
                    <Hash>::try_from(
                        entry
                            .get(32..)
                            .ok_or(Error::Invalid("paired cache entry"))?,
                    )
                    .map_err(|_| Error::Invalid("paired cache hash"))?,
                );
            }
        }
        require(chunks.remainder().is_empty(), "paired cache entry length")?;
        let Some(hash) = value else {
            return Ok(None);
        };
        if let Some((_, bytes)) = self.cache.iter().find(|(h, _)| *h == hash) {
            return Ok(Some(bytes.clone()));
        }
        let root = self
            .root
            .as_ref()
            .ok_or(Error::Invalid("paired cache root"))?;
        let bytes = Arc::new(read(&value_path(root, hash), VALUE_LIMIT)?);
        require(sha256(&bytes) == hash, "paired cache capsule changed")?;
        self.remember(hash, bytes.clone());
        Ok(Some(bytes))
    }
    fn remember(&mut self, hash: Hash, bytes: Arc<Vec<u8>>) {
        self.cache.retain(|(old, _)| *old != hash);
        self.cache.push_back((hash, bytes));
        if self.cache.len() > 8 {
            self.cache.pop_front();
        }
    }
    pub fn prepare(&mut self, keys: &[Hash], value: Vec<u8>) -> Result<Prepared> {
        self.prepare_version(keys, value, None)
    }
    #[cfg(feature = "auto-strategy")]
    pub fn check_append_capacity(&self, keys: &[Hash], revisions: u64) -> Result<()> {
        self.check()?;
        self.revision
            .checked_add(revisions)
            .ok_or(Error::Invalid("archive revision capacity"))?;
        let mut additions: BTreeMap<usize, usize> = BTreeMap::new();
        for key in keys {
            let index = shard(*key);
            let count = additions.entry(index).or_default();
            *count = count
                .checked_add(64)
                .ok_or(Error::Invalid("archive batch size"))?;
        }
        for (index, bytes) in additions {
            let length = self.buckets.get(index).map_or(0, |b| b.length);
            require(
                length.checked_add(bytes).is_some_and(|n| n <= SHARD_LIMIT),
                "archive shard capacity",
            )?;
        }
        Ok(())
    }
    #[cfg(feature = "auto-strategy")]
    pub fn replace(&mut self, keys: &[Hash], previous: Hash, value: Vec<u8>) -> Result<Prepared> {
        require(self.namespace.replaceable(), "immutable archive namespace")?;
        self.prepare_version(keys, value, Some(previous))
    }
    fn prepare_version(
        &mut self,
        keys: &[Hash],
        value: Vec<u8>,
        previous: Option<Hash>,
    ) -> Result<Prepared> {
        self.check()?;
        require(
            !keys.is_empty()
                && keys.len() <= KEY_LIMIT
                && !value.is_empty()
                && value.len() <= VALUE_LIMIT,
            "paired archive cache bounds",
        )?;
        let distinct: BTreeSet<_> = keys.iter().copied().collect();
        require(distinct.len() == keys.len(), "paired archive repeated key")?;
        self.initialize().inspect_err(|_| self.poisoned = true)?;
        let hash = sha256(&value);
        let mut groups: BTreeMap<usize, BTreeSet<Hash>> = BTreeMap::new();
        for key in keys {
            groups.entry(shard(*key)).or_default().insert(*key);
        }
        let mut patches = Vec::new();
        for (index, keys) in groups {
            let old = self.bucket(index).inspect_err(|_| self.poisoned = true)?;
            let mut chunks = old.chunks_exact(64);
            let mut latest = BTreeMap::new();
            for entry in &mut chunks {
                let key = <Hash>::try_from(
                    entry
                        .get(..32)
                        .ok_or(Error::Invalid("paired cache entry"))?,
                )
                .map_err(|_| Error::Invalid("paired cache key"))?;
                if keys.contains(&key) {
                    let hash = <Hash>::try_from(
                        entry
                            .get(32..)
                            .ok_or(Error::Invalid("archive cache entry"))?,
                    )
                    .map_err(|_| Error::Invalid("archive cache hash"))?;
                    require(
                        latest.insert(key, hash).is_none() || self.namespace.replaceable(),
                        "archive cache duplicate key",
                    )?;
                }
            }
            require(chunks.remainder().is_empty(), "paired cache entry length")?;
            for key in &keys {
                require(
                    latest.get(key).copied() == previous,
                    "archive identity reused or revision differs",
                )?;
            }
            let mut delta = Vec::new();
            for key in keys {
                delta.extend_from_slice(&key);
                delta.extend_from_slice(&hash);
            }
            let mut next = self
                .buckets
                .get(index)
                .ok_or(Error::Invalid("paired cache shard index"))?
                .clone();
            let previous = next.length;
            next.length = next
                .length
                .checked_add(delta.len())
                .ok_or(Error::Invalid("paired cache length overflow"))?;
            require(next.length <= SHARD_LIMIT, "paired cache shard capacity")?;
            next.hash
                .update(&delta)
                .map_err(|_| Error::Invalid("paired cache hash length"))?;
            patches.push(Patch {
                index,
                previous,
                bytes: delta,
                next,
            });
        }
        Ok(Prepared {
            owner: self.identity.clone(),
            revision: self.revision,
            hash,
            value: Arc::new(value),
            patches,
        })
    }
    pub fn publish(&mut self, prepared: Prepared) -> Result<()> {
        self.check()?;
        self.poisoned = true;
        require(
            Arc::ptr_eq(&prepared.owner, &self.identity) && prepared.revision == self.revision,
            "paired stale cache preparation",
        )?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("paired cache revision overflow"))?;
        let root = self
            .root
            .as_ref()
            .ok_or(Error::Invalid("paired cache root"))?;
        let value_file = value_path(root, prepared.hash);
        match File::create_new(&value_file) {
            Ok(mut file) => file.write_all(&prepared.value)?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                require(
                    read(&value_file, VALUE_LIMIT)?.as_slice() == prepared.value.as_slice(),
                    "paired cache capsule collision",
                )?;
            }
            Err(e) => return Err(e.into()),
        }
        for patch in prepared.patches {
            let path = bucket_path(root, patch.index);
            let mut file = if patch.previous == 0 {
                File::create_new(path)?
            } else {
                regular(&path, true)?
            };
            require(
                usize::try_from(file.metadata()?.len()).ok() == Some(patch.previous),
                "paired cache shard length changed",
            )?;
            file.write_all(&patch.bytes)?;
            *self
                .buckets
                .get_mut(patch.index)
                .ok_or(Error::Invalid("paired cache shard index"))? = patch.next;
        }
        self.remember(prepared.hash, prepared.value);
        self.revision = revision;
        self.poisoned = false;
        Ok(())
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        if let Some(root) = &self.root {
            let _ = remove_cache(root, self.namespace);
        }
    }
}

#[cfg(test)]
#[path = "archive_store/tests.rs"]
mod tests;

#[cfg(feature = "auto-strategy")]
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CheckpointCapsule {
    keys: Vec<Hash>,
    value: Vec<u8>,
}
#[cfg(feature = "auto-strategy")]
impl Store {
    pub(crate) fn checkpoint_capsules(&self, limit: usize) -> Result<Vec<CheckpointCapsule>> {
        self.check()?;
        let mut by_value: BTreeMap<Hash, Vec<Hash>> = BTreeMap::new();
        let mut size = 0usize;
        for index in 0..self.buckets.len() {
            let bucket = self.bucket(index)?;
            let mut latest = BTreeMap::new();
            for entry in bucket.chunks_exact(64) {
                let key: Hash = entry[..32]
                    .try_into()
                    .map_err(|_| Error::Invalid("archive checkpoint key"))?;
                let value: Hash = entry[32..]
                    .try_into()
                    .map_err(|_| Error::Invalid("archive checkpoint value"))?;
                latest.insert(key, value);
            }
            for (key, hash) in latest {
                size = size.saturating_add(32);
                require(size <= limit, "archive checkpoint limit")?;
                by_value.entry(hash).or_default().push(key);
            }
        }
        by_value
            .into_iter()
            .map(|(hash, keys)| {
                let root = self
                    .root
                    .as_ref()
                    .ok_or(Error::Invalid("archive checkpoint root"))?;
                let value = read(&value_path(root, hash), VALUE_LIMIT)?;
                size = size.saturating_add(value.len());
                require(
                    size <= limit && sha256(&value) == hash,
                    "archive checkpoint capsule integrity",
                )?;
                Ok(CheckpointCapsule { keys, value })
            })
            .collect()
    }
    pub(crate) fn install_capsules(&mut self, capsules: Vec<CheckpointCapsule>) -> Result<()> {
        for capsule in capsules {
            for keys in capsule.keys.chunks(KEY_LIMIT) {
                let prepared = self.prepare(keys, capsule.value.clone())?;
                self.publish(prepared)?;
            }
        }
        Ok(())
    }
}
