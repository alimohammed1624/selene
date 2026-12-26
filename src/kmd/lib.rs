// SPDX-License-Identifier: MIT
//! Render-only WDDM adapter that passes Venus commands to the host.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | `ddi` | The callbacks Windows calls: raw arguments in, safe calls out |
//! | `adapter` | One adapter: start, stop, calls to the host, live object counts |
//! | `virtio` | The PCI device: finding and starting it |
//! | `transport` | What all virtio devices have in common, shared with `src/memory` |
//! | `host` | Requests to the host and their answers |
//! | `engine` | Hardware queues, completion and recovery from a timeout |
//! | `device` | A program's processes, devices and contexts |
//! | `blob` | Allocations and their mappings into programs |
//! | `caps` | Answers to Windows' capability queries |
//! | `os`, `log`, `panic` | Memory, locks, registers, log lines and the last resort, shared with `src/memory` |
//! | `ddk` | Generated Windows declarations |
//!
//! Locks, in the order they may be taken: `Device::host`, `Adapter::hardware`,
//! the blob mappings, `Adapter::aperture`, `Adapter::engine`. Only the last is a
//! spin lock; the others may be held while waiting for the host.
#![no_std]

mod adapter;
mod blob;
mod caps;
mod ddi;
mod ddk;
mod device;
mod engine;
mod host;
mod log;
mod os;
mod panic;
mod transport;
mod virtio;
