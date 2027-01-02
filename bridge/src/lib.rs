// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Omniphony decoder bridge for the OPY format, version 1.
//!
//! - [`framing`]: bytes cut anywhere, to blocks;
//! - [`stream`]: the payloads of the blocks, whatever carried them;
//! - [`choice`]: which presentation to play;
//! - `carrier`: bursts of IEC 61937, to the sound of their slots;
//! - `player`: a unit, to frames;
//! - `told`: what a host knows of the objects, to tell it again;
//! - `scene`: its motion, to the events of the interface;
//! - `bridge`: what the host calls.

#![allow(non_local_definitions)] // of `#[export_root_module]`

mod bridge;
mod carrier;
pub mod choice;
pub mod control;
pub mod fault;
pub mod framing;
mod logging;
mod player;
mod probe;
mod scene;
pub mod stream;
mod sums;
mod told;

use abi_stable::std_types::{RSlice, RString, RVec};
use abi_stable::{
    export_root_module, prefix_type::PrefixTypeTrait, sabi_trait::prelude::TD_Opaque,
};
use bridge_api::{
    BridgeLib, BridgeLibRef, FormatBridgeBox, FormatBridge_TO, RInputTransport, RProbe,
    RSourceFamily,
};

pub use bridge::{INPUT_CODEC, SLICES_PER_SECOND};
pub use scene::{ARC_STEP, CLOSEST_CUTS, MAX_EVENTS, MAX_HELD, MAX_TOLD, SILENT};

#[export_root_module]
fn get_library() -> BridgeLibRef {
    library()
}

/// The root module, for a caller that links this crate.
pub fn library() -> BridgeLibRef {
    BridgeLib { new_bridge, set_host_log_sink, source_families, probe, input_codecs }
        .leak_into_prefix()
}

/// A bridge, as a host creates it.
pub extern "C" fn new_bridge(strict: bool) -> FormatBridgeBox {
    FormatBridge_TO::from_value(bridge::Bridge::new(strict), TD_Opaque)
}

extern "C" fn set_host_log_sink(sink: usize) {
    logging::set_sink(sink);
}

/// None: the format has no placement of its own.
extern "C" fn source_families() -> RVec<RSourceFamily> {
    RVec::new()
}

/// Where a stream starts in `data`.
pub extern "C" fn probe(data: RSlice<'_, u8>, transport: RInputTransport, data_type: u8) -> RProbe {
    match transport {
        RInputTransport::Raw => probe::raw(data.as_slice()),
        // The host asks once for a type of burst, with a payload that may be
        // damaged, and keeps the answer.
        RInputTransport::Iec61937 if data_type == opy_carrier::DATA_TYPE => RProbe::claim(0),
        RInputTransport::Iec61937 => RProbe::none(0),
    }
}

extern "C" fn input_codecs() -> RVec<RString> {
    [INPUT_CODEC.into()].into_iter().collect()
}
