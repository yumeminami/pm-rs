//! The std I/O layer owns the writer, sequence allocation and durable commit range.
//! Only a successful write and sync can produce Committed.
//! A short write or sync failure poisons the writer because retrying cannot establish durability.
//! In the slice B design, generic append rejects Prepared and Cancel. Only append_prepared
//! and append_cancel write those kinds. They take owned inputs and return a typed Pending.
//! One Prepared per `IntentId` holds across unsynced appends and reopen. Replay decodes
//! both payloads into owned values. Replay never sends. In slice D2 / P10, Outbox consumes Pending and releases
//! a SendPermit only for a matching Committed. A failed commit cannot mint a permit.
//! Use std::fs for storage. Never open network connections or start worker threads.
//! A background writer would separate sequence assignment from the commit decision.
//!
//! The Writer holds LOCK for its life.
//! Live open cannot express an unknown bound or a fabricated durable point L.
//! KnownOnDisk backs up eligible short or zero EOF suffixes before cutting.
//! An auto-cut holds placements until a durable operator release.
//! The original open_live API refuses multiple segments or a non-genesis segment.
//! open_segmented_live opts typed order logging into a separately verified chain.
//! SegmentedWriter is an opt-in fact-only log; it cannot issue send permits.
//! A poisoned writer issues no further I/O.

#![forbid(unsafe_code)]

mod backup;
mod envelope;
mod held;
pub use backup::{query_placement_hold, release_placement_hold};
pub use held::{reconcile_held_orders, ReconcileAnswer, VenueReconcile};
mod kinds;
mod open;
mod outbox;
pub use outbox::{Claim, Digest, Outbox, Pending, QueueError, ReleaseError, SendPermit};
mod private_prepared;
mod reader;
mod records;
pub use reader::{FrameReadError, FrameReader};
#[cfg(unix)]
mod stop;
pub use private_prepared::{decode_prepared_receipt, PreparedReceipt, PrivatePrepared};
#[cfg(unix)]
pub use stop::{StopDirectory, StopError, StopFence, StopGuard, StopRecord};
mod writer;
pub use records::{decode_cancel, decode_prepared, Cancel, Prepared, Target};

#[cfg(test)]
use crate as pm_journal;
pub use open::{
    Cut, CutKind, DroppedTorn, LiveBound, OpenError, OpenReport, OperatorAck, PlacementHold,
};
pub use writer::{
    BackgroundCommit, Committed, DurableRound, FactArchive, JournalError, OrderRead, RecordedSync,
    SegmentError, SegmentedWriter, Writer, WriterId,
};
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;
