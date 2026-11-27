//! Venue-owned snapshot. Replace through a synced temporary file and sync the parent directory.
//! The Keccak trailer is a checksum, not a MAC. Truncation and stale-trailer bit flips
//! fail validation. A deliberately recomputed trailer can admit a consistent forgery.
use crate::{
    hash::{digest, Word},
    Domain, Error, Order, Result,
};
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
    /// Awaiting explicit application by the restart harness.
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
    /// Order type from the POST envelope (empty for older snapshots).
    pub order_type: String,
    /// Envelope market or fixed mock condition ID for new orders.
    pub market: String,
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
    /// All POST /order attempts, including rejected requests.
    pub posts: u64,
    /// Includes both live and terminal orders.
    pub orders: BTreeMap<Word, StoredOrder>,
}

use crate::{
    json,
    numbers::{bytes, decimal, fixed, hex, price},
};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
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

// Order row layout is UTF-8 TSV: digest, signed fields in ABI order, expiration, owner,
// status and matched word. Fixed-width bytes use hex; arbitrary strings use JSON quoting.
const HEADER: &str = "pm-mock-exchange-v2";
impl State {
    fn empty(path: &Path) -> Self {
        Self {
            path: path.into(),
            posts: 0,
            orders: BTreeMap::new(),
        }
    }
    pub fn init(path: &Path, domain: &Domain) -> Result<Self> {
        match Self::open(path, domain) {
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut marker = path.as_os_str().to_owned();
                marker.push(".initialized");
                File::create_new(marker)?.sync_all()?;
                let state = Self::empty(path);
                state.persist()?;
                Ok(state)
            }
            result => result,
        }
    }
    pub fn open(path: &Path, domain: &Domain) -> Result<Self> {
        let mut state = Self::empty(path);
        state.reload(domain)?;
        Ok(state)
    }
    pub fn record_post(&mut self) -> Result<()> {
        let previous = self.posts;
        self.posts = previous.checked_add(1).ok_or(Error::BadRequest)?;
        if let Err(e) = self.persist() {
            self.posts = previous;
            return Err(e);
        }
        Ok(())
    }
    /// Price and size use six decimal places. A collision can raise a false duplicate
    /// alarm, but each visible economic order still increments the count for its key.
    fn book(orders: &BTreeMap<Word, StoredOrder>) -> Result<BTreeMap<String, u64>> {
        let mut book = BTreeMap::new();
        for stored in orders
            .values()
            .filter(|s| !matches!(s.status, Status::Pending | Status::Invalid))
        {
            let o = &stored.order;
            let (side, cost, size) = if o.side == 0 {
                ("BUY", o.maker_amount, o.taker_amount)
            } else {
                ("SELL", o.taker_amount, o.maker_amount)
            };
            let key = format!(
                "{}\t{side}\t{}\t{}",
                decimal(o.token_id),
                price(cost, size)?,
                fixed(&decimal(size))
            );
            let count = book.entry(key).or_insert(0u64);
            *count = count.checked_add(1).ok_or(Error::BadRequest)?;
        }
        Ok(book)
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
        let mut data = Vec::new();
        writeln!(data, "{HEADER}\nposts\t{}", self.posts)?;
        for (id, s) in &self.orders {
            let o = &s.order;
            writeln!(
                data,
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
                    hex(&s.size_matched),
                    s.accepted_at.map(|t| t.to_string()).unwrap_or_default(),
                    json::quote(&s.order_type),
                    json::quote(&s.market),
                ]
                .join("\t")
            )?;
        }
        for (key, count) in Self::book(&self.orders)? {
            writeln!(data, "book\t{key}\t{count}")?;
        }
        let checksum = checksum(&data);
        writeln!(data, "end\t{}\t{checksum}", self.orders.len())?;
        file.write_all(&data)?;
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
    pub fn reload(&mut self, domain: &Domain) -> Result<()> {
        let data = fs::read_to_string(&self.path)?;
        let (payload, trailer) = data
            .strip_suffix('\n')
            .and_then(|s| s.rsplit_once("end\t"))
            .ok_or(Error::BadRequest)?;
        let (count, sum) = trailer.split_once('\t').ok_or(Error::BadRequest)?;
        if !payload.ends_with('\n') || sum != checksum(payload.as_bytes()) {
            return Err(Error::BadRequest);
        }
        let mut lines = payload.lines();
        if lines.next() != Some(HEADER) {
            return Err(Error::BadRequest);
        }
        let posts: u64 = lines
            .next()
            .and_then(|s| s.strip_prefix("posts\t"))
            .and_then(|s| s.parse().ok())
            .ok_or(Error::BadRequest)?;
        let mut orders = BTreeMap::new();
        let mut book = BTreeMap::new();
        for line in lines {
            if let Some(row) = line.strip_prefix("book\t") {
                let (key, count) = row.rsplit_once('\t').ok_or(Error::BadRequest)?;
                if book
                    .insert(
                        key.to_owned(),
                        count.parse::<u64>().map_err(|_| Error::BadRequest)?,
                    )
                    .is_some()
                {
                    return Err(Error::BadRequest);
                }
                continue;
            }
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
            let id = bytes(id)?;
            if digest(domain, &order)? != id {
                return Err(Error::BadRequest);
            }
            let (accepted_at, order_type, market) = match rest {
                [] => (None, String::new(), String::new()),
                [time] => (Some(*time), String::new(), String::new()),
                [time, kind, market] => (
                    (!time.is_empty()).then_some(*time),
                    json::parse(kind.as_bytes())?.string()?.into(),
                    json::parse(market.as_bytes())?.string()?.into(),
                ),
                _ => return Err(Error::BadRequest),
            };
            let stored = StoredOrder {
                order,
                status,
                expiration: json::parse(expiration.as_bytes())?.string()?.into(),
                owner: json::parse(owner.as_bytes())?.string()?.into(),
                order_type,
                market,
                accepted_at: accepted_at
                    .map(str::parse)
                    .transpose()
                    .map_err(|_| Error::BadRequest)?,
                size_matched: bytes(matched)?,
            };
            if orders.insert(id, stored).is_some() {
                return Err(Error::BadRequest);
            }
        }
        if count != orders.len().to_string()
            || posts < u64::try_from(orders.len()).map_err(|_| Error::BadRequest)?
            || book != Self::book(&orders)?
        {
            return Err(Error::BadRequest);
        }
        self.posts = posts;
        self.orders = orders;
        Ok(())
    }
}

fn checksum(data: &[u8]) -> String {
    use sha3::{Digest, Keccak256};
    hex(&Keccak256::digest(data))
}
