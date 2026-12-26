// SPDX-License-Identifier: MIT
//! Microsoft's kernel and driver framework declarations, generated from the WDK
//! by `scripts/bindings.sh`. Structure sizes are checked against clang-cl.
#![allow(dead_code, unused_imports, non_camel_case_types, non_snake_case, non_upper_case_globals)]
#![allow(unsafe_op_in_unsafe_fn, clippy::all, clippy::restriction)]

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/bindings/wdf.rs"));
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/bindings/wdf_sizes.rs"));

/// The headers' own value is an unsigned macro.
pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const FALSE: BOOLEAN = 0;
pub const TRUE: BOOLEAN = 1;
