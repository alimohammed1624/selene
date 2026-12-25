// SPDX-License-Identifier: MIT
//! Render-only WDDM adapter with a CPU-only test queue. No GPU work yet.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | `ddi` | The callbacks Windows calls: raw arguments in, safe calls out |
//! | `adapter` | One adapter: start, stop, what it can do, live object counts |
//! | `caps` | Answers to Windows' capability queries |
//! | `engine` | Hardware queues, completion and recovery from a timeout |
//! | `os`, `log` | Pool memory, spin locks, timers and log lines |
//! | `ddk` | Generated Windows declarations |
#![no_std]

mod adapter;
mod caps;
mod ddi;
mod ddk;
mod engine;
mod log;
mod os;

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
