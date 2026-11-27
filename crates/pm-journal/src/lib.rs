//! The std I/O layer owns the writer, sequence allocation and durable commit range.
//! Only a successful write and sync can produce Committed.
//! A short write or sync failure poisons the writer because retrying cannot establish durability.
//! In the slice B design, generic append rejects Prepared and Cancel. Only append_prepared
//! and append_cancel write those kinds. They take owned inputs and return the new seq.
//! One Prepared per `IntentId` holds across unsynced appends and reopen. Replay decodes
//! both payloads into owned values. Pending, SendPermit and Outbox follow in P10.
//! Use std::fs for storage. Never open network connections or start worker threads.
//! A background writer would separate sequence assignment from the commit decision.
//!
//! The Writer holds LOCK for its life.
//! Live open cannot express an unknown bound or a fabricated durable point L.
//! KnownOnDisk walks the sole genesis segment and drops a short nonzero EOF suffix
//! with no later valid frame. It refuses zero tails, missing segments and corruption.
//! Operator cuts require a durable and verified whole-segment backup.
//! Until the chain check, open refuses multiple segments or a non-genesis segment.
//! A poisoned writer issues no further I/O.

#![forbid(unsafe_code)]

mod backup;
mod kinds;
mod open;
mod records;
mod writer;
pub use records::{decode_cancel, decode_prepared, Cancel, Prepared, Target};

#[cfg(test)]
use crate as pm_journal;
pub use open::{Cut, CutKind, DroppedTorn, LiveBound, OpenError, OpenReport, OperatorAck};
pub use writer::{Committed, JournalError, RecordedSync, Writer, WriterId};
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;
