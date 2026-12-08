//! Core abstractions for Sharlayan: region traits, storage media profiling, config, and Proton discovery.
//!
//! Strictly adheres to Sharlayan's non-interventionism principle:
//! no game process memory injection, no plugin loader, and no binary tampering.

pub mod browser;
pub mod config;
pub mod md5;
pub mod patch;
pub mod proton;
pub mod region;
pub mod steam_shortcut;
pub mod storage;
pub mod verify;
