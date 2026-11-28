//! Durable operator latch and shared write fence; see docs/CONTROL_RUNTIME.md.
//! Caller supplies time. Never load credentials, send requests or spawn threads.
use std::{
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub enum StopError {
    Io(io::Error),
    Invalid(&'static str),
    Latched,
    GenerationChanged,
    Busy,
}
impl From<io::Error> for StopError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl std::fmt::Display for StopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for StopError {}
type Result<T> = std::result::Result<T, StopError>;
fn require(ok: bool, why: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(StopError::Invalid(why))
    }
}
fn ident(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
}
fn reason(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}
fn number(value: &str) -> Result<u64> {
    let n = value
        .parse::<u64>()
        .map_err(|_| StopError::Invalid("stop number"))?;
    require(n > 0 && n.to_string() == value, "stop number")?;
    Ok(n)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopRecord {
    id: String,
    at: u64,
    reason: String,
}
impl StopRecord {
    pub fn new(id: &str, at: u64, text: &str) -> Result<Self> {
        require(ident(id) && at > 0 && reason(text), "stop record")?;
        Ok(Self {
            id: id.into(),
            at,
            reason: text.into(),
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn at(&self) -> u64 {
        self.at
    }
    pub fn reason(&self) -> &str {
        &self.reason
    }
    fn encode(&self) -> String {
        format!("stop=1\t{}\t{}\t{}", self.id, self.at, self.reason)
    }
    fn parse(bytes: &str) -> Result<Self> {
        let mut f = bytes.split('\t');
        require(f.next() == Some("stop=1"), "stop version")?;
        let id = f.next().ok_or(StopError::Invalid("stop id"))?;
        let at = number(f.next().ok_or(StopError::Invalid("stop time"))?)?;
        let reason = f.next().ok_or(StopError::Invalid("stop reason"))?;
        require(f.next().is_none(), "stop fields")?;
        Self::new(id, at, reason)
    }
}

#[derive(Clone, Debug)]
pub struct StopDirectory {
    root: PathBuf,
    device: u64,
    inode: u64,
}
pub struct StopGuard {
    _lock: File,
}
#[derive(Clone, Debug)]
pub struct StopFence {
    directory: StopDirectory,
    generation: u64,
}
impl StopDirectory {
    pub fn new(root: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(root)?;
        require(meta.is_dir(), "stop root must be a real directory")?;
        Ok(Self {
            root: root.canonicalize()?,
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
    pub fn for_journal(journal: &Path) -> Result<Self> {
        let root = journal
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let directory = Self::new(root)?;
        match fs::symlink_metadata(journal) {
            Ok(m) => require(
                m.is_dir() && m.dev() == directory.device,
                "journal/stop filesystem",
            )?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(directory)
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn check_root(&self) -> Result<()> {
        let m = fs::symlink_metadata(&self.root)?;
        require(
            m.is_dir() && m.dev() == self.device && m.ino() == self.inode,
            "stop root changed",
        )
    }
    fn regular(&self, name: &str) -> Result<Option<Metadata>> {
        match fs::symlink_metadata(self.root.join(name)) {
            Ok(m) => {
                require(
                    m.is_file() && m.permissions().mode() & 0o077 == 0,
                    "unsafe stop file",
                )?;
                Ok(Some(m))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn lock(&self, exclusive: bool) -> Result<StopGuard> {
        self.check_root()?;
        self.regular("STOP.lock")?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.root.join("STOP.lock"))?;
        let result = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        result.map_err(|e| match e {
            TryLockError::WouldBlock => StopError::Busy,
            TryLockError::Error(e) => StopError::Io(e),
        })?;
        self.check_root()?;
        Ok(StopGuard { _lock: file })
    }
    fn read(&self, name: &str) -> Result<Option<String>> {
        let Some(m) = self.regular(name)? else {
            return Ok(None);
        };
        require(m.len() <= 4096, "stop file bound")?;
        let mut text = String::new();
        File::open(self.root.join(name))?
            .take(4097)
            .read_to_string(&mut text)?;
        require(text.len() <= 4096, "stop file bound")?;
        Ok(Some(text))
    }
    fn generation(&self) -> Result<u64> {
        let Some(text) = self.read("STOP.cleared")? else {
            return Ok(0);
        };
        let mut f = text.split('\t');
        require(f.next() == Some("clear=1"), "clear version")?;
        let generation = number(f.next().ok_or(StopError::Invalid("clear generation"))?)?;
        require(f.next().is_some_and(ident), "clear id")?;
        number(f.next().ok_or(StopError::Invalid("clear time"))?)?;
        require(
            f.next().is_some_and(ident) && f.next().is_none(),
            "clear approval/fields",
        )?;
        Ok(generation)
    }
    fn absent(&self) -> Result<()> {
        match fs::symlink_metadata(self.root.join("STOP")) {
            Ok(_) => Err(StopError::Latched),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn fence(&self) -> Result<StopFence> {
        let _lock = self.lock(false)?;
        self.absent()?;
        Ok(StopFence {
            directory: self.clone(),
            generation: self.generation()?,
        })
    }
    pub fn status(&self) -> Result<Option<StopRecord>> {
        let _lock = self.lock(false)?;
        self.generation()?;
        self.read("STOP")?
            .map(|s| StopRecord::parse(&s))
            .transpose()
    }
    fn atomic(&self, name: &str, text: &str) -> Result<()> {
        self.regular(name)?;
        let temp = format!("{name}.tmp");
        self.regular(&temp)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.root.join(&temp))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(self.root.join(temp), self.root.join(name))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
    fn audit(&self, entry: &str) -> Result<()> {
        if let Some(m) = self.regular("stop.log")? {
            require(m.len() < 16_777_216, "stop audit full")?;
        }
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.root.join("stop.log"))?;
        file.write_all(entry.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
    pub fn publish(&self, record: &StopRecord) -> Result<()> {
        let _lock = self.lock(true)?;
        // An audit failure must not prevent an otherwise writable STOP latch.
        self.atomic("STOP", &record.encode())?;
        self.audit(&record.encode())?;
        Ok(())
    }
    pub fn clear_approved(&self, id: &str, approval: &str, at: u64) -> Result<()> {
        require(
            ident(id) && ident(approval) && at > 0,
            "clear requires id and approval",
        )?;
        let _lock = self.lock(true)?;
        let current = StopRecord::parse(
            &self
                .read("STOP")?
                .ok_or(StopError::Invalid("no stop latch"))?,
        )?;
        require(current.id() == id, "stale stop id")?;
        let next = self
            .generation()?
            .checked_add(1)
            .ok_or(StopError::Invalid("clear generation exhausted"))?;
        let entry = format!("clear=1\t{next}\t{id}\t{at}\t{approval}");
        self.audit(&entry)?;
        self.atomic("STOP.cleared", &entry)?;
        fs::remove_file(self.root.join("STOP"))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}
impl StopFence {
    /// Hold through a nonblocking socket poll, never through an await.
    pub fn guard(&self) -> Result<StopGuard> {
        let lock = self.directory.lock(false)?;
        self.directory.absent()?;
        if self.directory.generation()? != self.generation {
            return Err(StopError::GenerationChanged);
        }
        Ok(lock)
    }
    pub fn check(&self) -> Result<()> {
        let _guard = self.guard()?;
        Ok(())
    }
}
