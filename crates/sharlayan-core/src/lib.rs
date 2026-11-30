//! Core abstractions for Sharlayan: region traits, storage media profiling, and Proton discovery.
//!
//! Strictly adheres to Sharlayan's non-interventionism principle:
//! no game process memory injection, no plugin loader, and no binary tampering.

pub mod proton;
pub mod region;
pub mod storage;
