//! Office Oxide worker: one document, one operation, one process.
//!
//! The worker is passive by construction: the document arrives as bytes over stdin and is
//! opened from memory, never from a file; it is read and returned as inert data/text. Macros
//! are never executed (only flagged), no link, external reference or embedded object is
//! fetched or opened, and the worker never touches the file system or the network (the
//! launcher also forbids all of that). The upstream crate's own resource limits are set from
//! the registered limits before the document is opened; the gateway, the launcher and this
//! process enforce the rest (size, memory, CPU, wall clock). See `lib.rs` for the protocol.

fn main() {
    office_oxide_worker::main_entry();
}
