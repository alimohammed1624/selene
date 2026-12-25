// SPDX-License-Identifier: MIT
//! virtio-gpu wire format, written from the OASIS virtio specification.
use crate::wire::wire;

pub const F_VIRGL: u32 = 0;
pub const F_EDID: u32 = 1;
pub const F_RESOURCE_UUID: u32 = 2;
pub const F_RESOURCE_BLOB: u32 = 3;
pub const F_CONTEXT_INIT: u32 = 4;

pub const SHM_HOST_VISIBLE: u8 = 1;
pub const CAPSET_VENUS: u32 = 4;

pub const FLAG_FENCE: u32 = 1 << 0;
pub const FLAG_RING_INDEX: u32 = 1 << 1;

pub const BLOB_MEM_GUEST: u32 = 1;
pub const BLOB_MEM_HOST3D: u32 = 2;
pub const BLOB_MEM_HOST3D_GUEST: u32 = 3;
pub const BLOB_MAPPABLE: u32 = 1;
pub const BLOB_SHAREABLE: u32 = 2;
pub const BLOB_CROSS_DEVICE: u32 = 4;

pub const MAP_CACHE_MASK: u32 = 0xf;
pub const MAP_CACHED: u32 = 1;
pub const MAP_UNCACHED: u32 = 2;
pub const MAP_WRITE_COMBINED: u32 = 3;

pub const CMD_RESOURCE_UNREF: u32 = 0x0102;
pub const CMD_GET_CAPSET_INFO: u32 = 0x0108;
pub const CMD_GET_CAPSET: u32 = 0x0109;
pub const CMD_RESOURCE_CREATE_BLOB: u32 = 0x010c;
pub const CMD_CTX_CREATE: u32 = 0x0200;
pub const CMD_CTX_DESTROY: u32 = 0x0201;
pub const CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
pub const CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
pub const CMD_SUBMIT_3D: u32 = 0x0207;
pub const CMD_RESOURCE_MAP_BLOB: u32 = 0x0208;
pub const CMD_RESOURCE_UNMAP_BLOB: u32 = 0x0209;
pub const RESP_OK_NODATA: u32 = 0x1100;
pub const RESP_OK_CAPSET_INFO: u32 = 0x1102;
pub const RESP_OK_CAPSET: u32 = 0x1103;
pub const RESP_OK_MAP_INFO: u32 = 0x1106;
pub const RESP_ERR_FIRST: u32 = 0x1200;

wire! {
    /// Starts every command and response.
    pub struct Header {
        kind: u32,
        flags: u32,
        fence_id: u64,
        context_id: u32,
        ring_index: u8,
        padding: [u8; 3],
    }
    pub struct Config {
        events_read: u32,
        events_clear: u32,
        num_scanouts: u32,
        num_capsets: u32,
    }
    /// RESOURCE_UNREF, CTX_ATTACH/DETACH_RESOURCE and RESOURCE_UNMAP_BLOB.
    pub struct ResourceCommand {
        header: Header,
        resource_id: u32,
        padding: u32,
    }
    pub struct GetCapsetInfo {
        header: Header,
        capset_index: u32,
        padding: u32,
    }
    pub struct CapsetInfo {
        header: Header,
        capset_id: u32,
        max_version: u32,
        max_size: u32,
        padding: u32,
    }
    pub struct GetCapset {
        header: Header,
        capset_id: u32,
        version: u32,
    }
    /// Answers GetCapset. Shorter if the host's capset is.
    pub struct CapsetAnswer {
        header: Header,
        data: [u8; 160],
    }
    pub struct ContextCreate {
        header: Header,
        name_len: u32,
        context_init: u32,
        name: [u8; 64],
    }
    /// Followed by `size` bytes of commands.
    pub struct Submit3d {
        header: Header,
        size: u32,
        padding: u32,
    }
    pub struct CreateBlob {
        header: Header,
        resource_id: u32,
        blob_mem: u32,
        blob_flags: u32,
        nr_entries: u32,
        blob_id: u64,
        size: u64,
    }
    pub struct MapBlob {
        header: Header,
        resource_id: u32,
        padding: u32,
        offset: u64,
    }
    pub struct MapInfo {
        header: Header,
        map_info: u32,
        padding: u32,
    }
}
