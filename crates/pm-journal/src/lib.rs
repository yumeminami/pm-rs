//! The std I/O layer owns the writer, sequence allocation and durable commit range.
//! Only a successful write and sync can produce Committed. Outbox releases each
//! covered request once with an operation-specific SendPermit. A short write or
//! sync failure poisons the writer because retrying cannot establish durability.
//! Use std::fs for storage. Never open network connections or start worker threads.
//! A background writer would separate sequence assignment from the commit decision.
//!
//! M0 skeleton: implementation arrives in the PRs listed in DESIGN.md / LOG_FORMAT.md

#![forbid(unsafe_code)]
