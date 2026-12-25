// SPDX-License-Identifier: MIT
//! Log lines go to the kernel debugger and to QEMU's debug console port, which
//! the test VM saves as `driver.log`. Safe at any IRQL and never allocates.
//! It takes no lock, so lines from two processors at once can mix.
use crate::ddk::*;
use core::fmt::{self, Write};

macro_rules! log {
    ($($format:tt)*) => { $crate::log::write(format_args!($($format)*)) };
}
pub(crate) use log;
pub use selene_core::hex::{Hex, Status};

/// One line, cut short if it does not fit. The last two bytes stay free for
/// the newline and terminator.
struct Line {
    text: [u8; 256],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self.text.len().saturating_sub(2).saturating_sub(self.len);
        for (to, from) in self.text.iter_mut().skip(self.len).zip(s.bytes().take(room)) {
            *to = from;
        }
        self.len = self.len.saturating_add(s.len().min(room));
        Ok(())
    }
}

pub fn write(message: fmt::Arguments) {
    let mut line = Line { text: [0; 256], len: 0 };
    // Line never fails; a truncated message is still worth sending.
    let _ = write!(line, "selene: {message}");
    for (to, from) in line.text.iter_mut().skip(line.len).zip(*b"\n\0") {
        *to = from;
    }
    // SAFETY: text is NUL-terminated and "%s" makes sure it is not itself
    // taken as a format. DbgPrintEx is callable at any IRQL up to DIRQL.
    unsafe { DbgPrintEx(DPFLTR_IHVVIDEO_ID as u32, DPFLTR_ERROR_LEVEL, c"%s".as_ptr(), line.text.as_ptr()) };
    // SAFETY: the instruction reads len + 1 bytes, which are inside text, and
    // only writes to port 0xe9. Nothing listens there outside our test VM.
    unsafe {
        core::arch::asm!("rep outsb", inout("rcx") line.len.saturating_add(1) => _, inout("rsi") line.text.as_ptr() => _,
            in("dx") 0xe9u16, options(nostack, preserves_flags, readonly));
    }
}
