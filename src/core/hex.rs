// SPDX-License-Identifier: MIT
//! Numbers as C's `%#x` prints them, which the test scripts expect.
use core::fmt;

pub struct Hex(pub u32);
impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // Zero has no prefix.
        if self.0 == 0 { f.write_str("0") } else { write!(f, "{:#x}", self.0) }
    }
}

/// An NTSTATUS, which is signed but always read as hexadecimal.
pub struct Status(pub i32);
impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Hex(self.0.cast_unsigned()).fmt(f)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    #[test]
    fn matches_c() {
        assert_eq!((Hex(0).to_string(), Hex(0x15).to_string()), ("0".into(), "0x15".into()));
        assert_eq!(Status(-0x3fff_ffff).to_string(), "0xc0000001");
    }
}
