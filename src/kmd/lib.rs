// SPDX-License-Identifier: MIT
//! Render-only WDDM adapter that passes Venus commands to the host.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | `ddi` | The callbacks Windows calls: raw arguments in, safe calls out |
//! | `adapter` | One adapter: start, stop, calls to the host, live object counts |
//! | `virtio` | The PCI device: finding, starting and resetting it |
//! | `host` | Requests to the host and their answers |
//! | `engine` | Hardware queues, completion and recovery from a timeout |
//! | `device` | A program's processes, devices and contexts |
//! | `blob` | Allocations and their mappings into programs |
//! | `caps` | Answers to Windows' capability queries |
//! | `os`, `log` | Memory, locks, registers and log lines |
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
mod virtio;

use ddk::*;

/// Bugcheck code for a Rust panic: "SELN". The parameters are the line, the
/// column and the last 16 bytes of the file name; `scripts/triage-dump.py`
/// decodes them.
const PANIC_BUGCHECK: u32 = 0x5345_4c4e;

/// Stopping is the only safe answer: a panic means our own state is wrong, and
/// spinning here would hang Windows without leaving a crash dump.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    log::log!("{info}");
    let (line, column, file) = info.location().map_or((0, 0, ""), |l| (l.line(), l.column(), l.file()));
    let mut tail = [0; 16];
    for (to, from) in tail.iter_mut().rev().zip(file.bytes().rev()) {
        *to = from;
    }
    let name = u128::from_be_bytes(tail);
    // SAFETY: callable at any IRQL; it never returns.
    unsafe { KeBugCheckEx(PANIC_BUGCHECK, line.into(), column.into(), (name >> 64) as u64, name as u64) }
}
