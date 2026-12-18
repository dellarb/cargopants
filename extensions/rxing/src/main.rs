//! rxing worker: one image, one operation, one process.
//!
//! The worker is passive by construction: the image arrives as bytes over stdin and is decoded
//! from memory, never from a file; every barcode payload is returned as inert data and nothing
//! in it is opened, fetched, executed or logged. Nothing is written to disk and no socket is
//! opened (the launcher also forbids all of that). See `lib.rs` for the protocol.

fn main() {
    rxing_worker::main_entry();
}
