//! Gateway, management API and control plane. The binary (`main.rs`) is a thin wrapper
//! so the same code can be driven in-process by the Rust integration tests.

pub mod access;
pub mod activation;
pub mod admin_handoff;
pub mod api;
pub mod backup;
pub mod bootstrap;
pub mod config;
pub mod cron;
pub mod crypto;
pub mod dashboard;
pub mod db;
pub mod delegated;
pub mod docs;
pub mod egress;
pub mod error;
pub mod events;
pub mod extensions;
pub mod fdtree;
pub mod healthcheck;
pub mod isolation;
pub mod keys;
pub mod lifecycle;
pub mod logs;
pub mod naming;
pub mod native_logs;
pub mod notify;
pub mod platform;
mod portability;
pub mod proxy;
pub mod release;
pub mod resources;
pub mod runtime;
pub mod server;
pub mod sessions;
pub mod startup;
pub mod validate;
