//! Venue-owned snapshot. Replace through a synced temporary file and sync the parent directory.
use crate::{hash::Word, Error, Order, Result};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Lifecycle status returned by the single-order endpoint.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Open and visible in the list.
    Live,
    /// Canceled by its owner.
    Canceled,
    /// Fully matched.
    Matched,
    /// Awaiting application after disconnect.
    Pending,
    /// Invalid order.
    Invalid,
}

/// Persistent fields needed to reconstruct an OpenOrder.
pub struct StoredOrder {
    /// Signed integer amounts and identity.
    pub order: Order,
    /// Unsigned expiration as a decimal string.
    pub expiration: String,
    /// Owner supplied with the order.
    pub owner: String,
    /// Current lifecycle status.
    pub status: Status,
    /// Unix nanoseconds, absent once list visibility is unconditional.
    pub accepted_at: Option<u128>,
    /// Matched quantity in integer base units.
    pub size_matched: Word,
}

/// Snapshot keyed by the order digest.
pub struct State {
    /// Destination for durable replacements.
    pub path: PathBuf,
    /// Includes both live and terminal orders.
    pub orders: BTreeMap<Word, StoredOrder>,
}

use crate::{
    json,
    numbers::{bytes, hex},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
};

impl Status {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Live => "LIVE",
            Self::Canceled => "CANCELED",
            Self::Matched => "MATCHED",
            Self::Invalid => "INVALID",
        }
    }
}

// Snapshot v1 is UTF-8 TSV: digest, signed fields in ABI order, expiration, owner,
// status and matched word. Fixed-width bytes use hex; arbitrary strings use JSON quoting.
const HEADER: &str = "pm-mock-exchange-v1";
impl State {
    pub fn open(path: &Path) -> Result<Self> {
        let mut state = Self {
            path: path.into(),
            orders: BTreeMap::new(),
        };
        match state.reload() {
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => state.persist()?,
            result => result?,
        }
        Ok(state)
    }
    pub fn persist(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut name = self.path.file_name().ok_or(Error::BadRequest)?.to_owned();
        name.push(format!(".{}.tmp", std::process::id()));
        let temp = parent.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        writeln!(file, "{HEADER}")?;
        for (id, s) in &self.orders {
            let o = &s.order;
            write!(
                file,
                "{}",
                [
                    hex(id),
                    hex(&o.salt),
                    hex(&o.maker),
                    hex(&o.signer),
                    hex(&o.token_id),
                    hex(&o.maker_amount),
                    hex(&o.taker_amount),
                    o.side.to_string(),
                    o.signature_type.to_string(),
                    hex(&o.timestamp),
                    hex(&o.metadata),
                    hex(&o.builder),
                    json::quote(&s.expiration),
                    json::quote(&s.owner),
                    s.status.text().into(),
                    hex(&s.size_matched)
                ]
                .join("\t")
            )?;
            if let Some(time) = s.accepted_at {
                write!(file, "\t{time}")?;
            }
            writeln!(file)?;
        }
        file.sync_all()?;
        fs::rename(temp, &self.path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }
    pub fn apply_pending(&mut self) -> Result<()> {
        self.update_visibility(|order| {
            if order.status != Status::Pending {
                return false;
            }
            order.status = Status::Live;
            true
        })
    }
    pub(crate) fn catch_up(&mut self) -> Result<()> {
        self.update_visibility(|order| order.accepted_at.take().is_some())
    }
    fn update_visibility(&mut self, change: impl Fn(&mut StoredOrder) -> bool) -> Result<()> {
        let mut changed = Vec::new();
        for (id, order) in &mut self.orders {
            let previous = (*id, order.status, order.accepted_at);
            if change(order) {
                changed.push(previous);
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        if let Err(e) = self.persist() {
            for (id, status, time) in changed {
                if let Some(order) = self.orders.get_mut(&id) {
                    order.status = status;
                    order.accepted_at = time;
                }
            }
            return Err(e);
        }
        Ok(())
    }
    pub fn reload(&mut self) -> Result<()> {
        let mut lines = BufReader::new(File::open(&self.path)?).lines();
        if lines.next().transpose()?.as_deref() != Some(HEADER) {
            return Err(Error::BadRequest);
        }
        let mut orders = BTreeMap::new();
        for line in lines {
            let line = line?;
            let fields: Vec<_> = line.split('\t').collect();
            let [id, salt, maker, signer, token, maker_amount, taker_amount, side, signature_type, timestamp, metadata, builder, expiration, owner, status, matched, rest @ ..] =
                fields.as_slice()
            else {
                return Err(Error::BadRequest);
            };
            let order = Order {
                salt: bytes(salt)?,
                maker: bytes(maker)?,
                signer: bytes(signer)?,
                token_id: bytes(token)?,
                maker_amount: bytes(maker_amount)?,
                taker_amount: bytes(taker_amount)?,
                side: side.parse().map_err(|_| Error::BadRequest)?,
                signature_type: signature_type.parse().map_err(|_| Error::BadRequest)?,
                timestamp: bytes(timestamp)?,
                metadata: bytes(metadata)?,
                builder: bytes(builder)?,
            };
            let status = match *status {
                "PENDING" => Status::Pending,
                "LIVE" => Status::Live,
                "CANCELED" => Status::Canceled,
                "MATCHED" => Status::Matched,
                "INVALID" => Status::Invalid,
                _ => return Err(Error::BadRequest),
            };
            let stored = StoredOrder {
                order,
                status,
                expiration: json::parse(expiration.as_bytes())?.string()?.into(),
                owner: json::parse(owner.as_bytes())?.string()?.into(),
                accepted_at: match rest {
                    [] => None,
                    [time] => Some(time.parse().map_err(|_| Error::BadRequest)?),
                    _ => return Err(Error::BadRequest),
                },
                size_matched: bytes(matched)?,
            };
            if orders.insert(bytes(id)?, stored).is_some() {
                return Err(Error::BadRequest);
            }
        }
        self.orders = orders;
        Ok(())
    }
}
