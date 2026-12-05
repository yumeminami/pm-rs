//! Isolate the disk schema from the no-I/O core. Unsupported data fails at the
//! program boundary. Rejected: adding serialization dependencies to core.
pub mod event;
pub mod evidence;
pub mod record;
