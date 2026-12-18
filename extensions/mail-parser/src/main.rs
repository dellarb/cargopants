//! Mail Parser worker: one email message, one operation, one process.
//!
//! The worker is passive by construction: the message arrives as bytes over stdin and is
//! parsed from memory, never from a file; it is read and returned as inert data. HTML is
//! returned as untrusted text: nothing is rendered, no script is run and no link, image or
//! external resource is ever fetched. Signatures are never verified and senders are never
//! authenticated or classified. Nothing is written to disk and no socket is opened (the
//! launcher also forbids all of that). See `lib.rs` for the protocol.

fn main() {
    mail_parser_worker::main_entry();
}
