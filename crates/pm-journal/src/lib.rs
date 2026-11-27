//! The std I/O layer owns the writer, sequence allocation and durable commit range.
//! Only a successful write and sync can produce Committed. Outbox releases each
//! covered request once with an operation-specific SendPermit. A short write or
//! sync failure poisons the writer because retrying cannot establish durability.
//! Use std::fs for storage. Never open network connections or start worker threads.
//! A background writer would separate sequence assignment from the commit decision.
//!
//! P9a adds the writer core. P9b adds open recovery. P9c adds fault injection.
//! P9d verifies the segment chain. P9e adds typed request appends.
//! See DESIGN.md, "Journal writer in pm-journal (P9)".

#![forbid(unsafe_code)]
