// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Messages for the log of the host, or stderr without one. A message above
//! the level of the host is not even formatted.

use abi_stable::std_types::RStr;
use bridge_api::{BridgeHostLogSink, RLogLevel};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// The function of the host as an address, 0 while there is none.
static SINK: AtomicUsize = AtomicUsize::new(0);
/// The most verbose level passed on; 0 passes nothing.
static LEVEL: AtomicU8 = AtomicU8::new(RLogLevel::Info as u8);

pub(crate) extern "C" fn set_sink(sink: usize) {
    SINK.store(sink, Ordering::Release);
}

/// The configuration key `log_level`. `false` if the name is unknown.
pub(crate) fn set_level(name: &str) -> bool {
    let level = match name.trim().to_ascii_lowercase().as_str() {
        "off" => 0,
        "error" => RLogLevel::Error as u8,
        "warn" => RLogLevel::Warn as u8,
        "info" => RLogLevel::Info as u8,
        "debug" => RLogLevel::Debug as u8,
        "trace" => RLogLevel::Trace as u8,
        _ => return false,
    };
    LEVEL.store(level, Ordering::Relaxed);
    true
}

pub(crate) fn log(level: RLogLevel, message: std::fmt::Arguments) {
    if level as u8 > LEVEL.load(Ordering::Relaxed) {
        return;
    }
    let message = message.to_string();
    match SINK.load(Ordering::Acquire) {
        0 => eprintln!("opy-bridge: {message}"),
        sink => {
            // SAFETY: a value other than 0 was given to `set_sink` by the host,
            // which passes a `BridgeHostLogSink` as a `usize`.
            let sink = unsafe { std::mem::transmute::<usize, BridgeHostLogSink>(sink) };
            sink(level, RStr::from("opy-bridge"), RStr::from(message.as_str()));
        }
    }
}

macro_rules! warning {
    ($($argument:tt)+) => {
        $crate::logging::log(bridge_api::RLogLevel::Warn, format_args!($($argument)+))
    };
}
macro_rules! info {
    ($($argument:tt)+) => {
        $crate::logging::log(bridge_api::RLogLevel::Info, format_args!($($argument)+))
    };
}
pub(crate) use {info, warning};
