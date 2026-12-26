//! Hardware independent mining logic of esp-miner-rs.
//!
//! Everything here is `no_std` and runs under `cargo test` on the host, so the parts of the
//! firmware that don't touch peripherals can be checked without a board.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod activity;
pub mod address;
pub mod autotune;
pub mod bap;
pub mod ble_setup;
pub mod carousel;
pub mod coinbase;
pub mod core_diag;
pub mod core_tune;
pub mod coredump;
pub mod datum;
pub mod debug;
pub mod failover;
pub mod hashrate;
pub mod header;
pub mod http;
pub mod job;
pub mod json;
pub mod json_diff;
pub mod json_read;
mod json_text;
pub mod line_errors;
pub mod mdns;
pub mod midstate;
pub mod nerdos;
pub mod nonce_probe;
pub mod pem;
pub mod pool_config;
pub mod regdump;
pub mod scoreboard;
pub mod self_test;
pub mod share;
pub mod sntp;
pub mod spiffs;
pub mod stats;
pub mod stratum_line;
pub mod stratum_local;
pub mod sv2;
pub mod thermal;
pub mod timing;
pub mod ui;
pub mod units;
pub mod vcore;
pub mod web;
pub mod x509;
