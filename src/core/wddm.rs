// SPDX-License-Identifier: MIT
//! Rust view of `include/selene_wddm.h`, the private data shared with Mesa.
//! The C header is the source of truth and documents each field;
//! `tests/layout.rs` compares every value, size and offset with it.
use crate::wire::wire;

pub const ABI_VERSION: u32 = 1;

/// "SELN" followed by four characters naming the structure.
const fn tag(name: &[u8; 4]) -> u64 {
    0x5345_4c4e_0000_0000 | u32::from_be_bytes(*name) as u64
}
pub const ADAPTER_INFO_TAG: u64 = tag(b"INFO");
pub const CAPSET_TAG: u64 = tag(b"CAPS");
pub const CONTEXT_INIT_TAG: u64 = tag(b"CTXI");
pub const BLOB_MAP_TAG: u64 = tag(b"BMAP");
pub const CREATE_RESOURCE_TAG: u64 = tag(b"RSRC");
pub const ALLOCATE_BLOB_TAG: u64 = tag(b"BLOB");
pub const SUBMIT_COMMAND_TAG: u64 = tag(b"SUBM");

pub const CAPSET_MASK_VENUS: u64 = 1 << crate::virtio_gpu::CAPSET_VENUS;
pub const BLOB_MAP_UNMAP: u32 = 1;
pub const COMMAND_ID_SUBMIT: u32 = 0x5355;
pub const COMMAND_FLAG_RING_INDEX: u32 = 1;

wire! {
    pub struct NodeRange {
        start: u32,
        count: u32,
    }
    pub struct AdapterInfo {
        tag: u64,
        abi_version: u32,
        struct_size: u32,
        capset_mask: u64,
        graphics: NodeRange,
        reserved: [u64; 4],
    }
    pub struct Capset {
        tag: u64,
        capset_id: u32,
        version: u32,
    }
    pub struct ContextInit {
        tag: u64,
        capset_id: u32,
        num_rings: u32,
        debug_name: [u8; 64],
    }
    pub struct BlobMap {
        tag: u64,
        handle: u32,
        flags: u32,
        /// A user-mode address. Never dereference it as a kernel pointer.
        address: u64,
    }
    pub struct CommandHeader {
        id: u32,
        flags: u32,
        ring: u32,
        size: u32,
    }
    pub struct CreateResource {
        tag: u64,
    }
    pub struct Blob {
        tag: u64,
        id: u64,
        mem: u32,
        flags: u32,
        size: u64,
    }
    pub struct CreateAllocation {
        blob: Blob,
        modifier: u64,
        resource_id: u32,
        reserved: u32,
    }
    pub struct SubmitCommand {
        tag: u64,
    }
}
