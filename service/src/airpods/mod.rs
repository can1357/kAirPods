//! `AirPods` device management and protocol implementation.
//!
//! This module contains all the AirPods-specific functionality including
//! device management, protocol parsing, and packet handling.

pub mod device;
#[cfg(feature = "hd-mic")]
mod hd_mic;
pub mod parser;
pub mod protocol;
pub mod recognition;
