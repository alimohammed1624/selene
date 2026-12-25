// SPDX-License-Identifier: MIT
//! Compile-time check of our structures against the C headers: Linux's
//! virtio-gpu UAPI and `include/selene_wddm.h`. `scripts/test-unit.sh`
//! generates the C side.
#[allow(
    dead_code,
    unsafe_op_in_unsafe_fn,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::all,
    clippy::restriction
)]
mod c {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/bindings/linux.rs"));
}
#[allow(
    dead_code,
    unsafe_op_in_unsafe_fn,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::all,
    clippy::restriction
)]
mod h {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/bindings/wddm.rs"));
}
use selene_core::{virtio_gpu as v, wddm as w};
use std::mem::offset_of;

macro_rules! same {
    ($ours:ty, $theirs:ty $(, $a:ident $(. $a2:ident)* = $b:ident $(. $b2:ident)*)*) => {
        const _: () = assert!(size_of::<$ours>() == size_of::<$theirs>());
        const _: () = assert!(align_of::<$ours>() == align_of::<$theirs>());
        $(const _: () = assert!(offset_of!($ours, $a $(. $a2)*) == offset_of!($theirs, $b $(. $b2)*));)*
    };
}
macro_rules! value {
    ($($ours:expr, $theirs:expr;)*) => { $(const _: () = assert!($ours as u64 == $theirs as u64);)* };
}

same!(
    v::Header,
    c::virtio_gpu_ctrl_hdr,
    kind = type_,
    flags = flags,
    fence_id = fence_id,
    context_id = ctx_id,
    ring_index = ring_idx
);
same!(v::Config, c::virtio_gpu_config, num_scanouts = num_scanouts, num_capsets = num_capsets);
same!(v::ResourceCommand, c::virtio_gpu_resource_unref, resource_id = resource_id);
same!(v::ResourceCommand, c::virtio_gpu_ctx_resource, resource_id = resource_id);
same!(v::ResourceCommand, c::virtio_gpu_resource_unmap_blob, resource_id = resource_id);
same!(v::GetCapsetInfo, c::virtio_gpu_get_capset_info, capset_index = capset_index);
same!(
    v::CapsetInfo,
    c::virtio_gpu_resp_capset_info,
    capset_id = capset_id,
    max_version = capset_max_version,
    max_size = capset_max_size
);
same!(v::GetCapset, c::virtio_gpu_get_capset, capset_id = capset_id, version = capset_version);
same!(v::ContextCreate, c::virtio_gpu_ctx_create, name_len = nlen, context_init = context_init, name = debug_name);
same!(v::Submit3d, c::virtio_gpu_cmd_submit, size = size);
same!(
    v::CreateBlob,
    c::virtio_gpu_resource_create_blob,
    resource_id = resource_id,
    blob_mem = blob_mem,
    blob_flags = blob_flags,
    nr_entries = nr_entries,
    blob_id = blob_id,
    size = size
);
same!(v::MapBlob, c::virtio_gpu_resource_map_blob, resource_id = resource_id, offset = offset);
same!(v::MapInfo, c::virtio_gpu_resp_map_info, map_info = map_info);
value! {
    v::F_VIRGL, c::VIRTIO_GPU_F_VIRGL; v::F_EDID, c::VIRTIO_GPU_F_EDID; v::F_RESOURCE_UUID, c::VIRTIO_GPU_F_RESOURCE_UUID;
    v::F_RESOURCE_BLOB, c::VIRTIO_GPU_F_RESOURCE_BLOB; v::F_CONTEXT_INIT, c::VIRTIO_GPU_F_CONTEXT_INIT;
    v::SHM_HOST_VISIBLE, c::VIRTIO_GPU_SHM_ID_HOST_VISIBLE; v::CAPSET_VENUS, c::VIRTIO_GPU_CAPSET_VENUS;
    v::FLAG_FENCE, c::VIRTIO_GPU_FLAG_FENCE; v::FLAG_RING_INDEX, c::VIRTIO_GPU_FLAG_INFO_RING_IDX;
    v::BLOB_MEM_GUEST, c::VIRTIO_GPU_BLOB_MEM_GUEST; v::BLOB_MEM_HOST3D, c::VIRTIO_GPU_BLOB_MEM_HOST3D;
    v::BLOB_MEM_HOST3D_GUEST, c::VIRTIO_GPU_BLOB_MEM_HOST3D_GUEST; v::BLOB_MAPPABLE, c::VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE;
    v::BLOB_SHAREABLE, c::VIRTIO_GPU_BLOB_FLAG_USE_SHAREABLE; v::BLOB_CROSS_DEVICE, c::VIRTIO_GPU_BLOB_FLAG_USE_CROSS_DEVICE;
    v::MAP_CACHE_MASK, c::VIRTIO_GPU_MAP_CACHE_MASK; v::MAP_CACHED, c::VIRTIO_GPU_MAP_CACHE_CACHED;
    v::MAP_UNCACHED, c::VIRTIO_GPU_MAP_CACHE_UNCACHED; v::MAP_WRITE_COMBINED, c::VIRTIO_GPU_MAP_CACHE_WC;
    v::CMD_RESOURCE_UNREF, c::VIRTIO_GPU_CMD_RESOURCE_UNREF; v::CMD_GET_CAPSET_INFO, c::VIRTIO_GPU_CMD_GET_CAPSET_INFO;
    v::CMD_GET_CAPSET, c::VIRTIO_GPU_CMD_GET_CAPSET; v::CMD_RESOURCE_CREATE_BLOB, c::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB;
    v::CMD_CTX_CREATE, c::VIRTIO_GPU_CMD_CTX_CREATE; v::CMD_CTX_DESTROY, c::VIRTIO_GPU_CMD_CTX_DESTROY;
    v::CMD_CTX_ATTACH_RESOURCE, c::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE; v::CMD_CTX_DETACH_RESOURCE, c::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE;
    v::CMD_SUBMIT_3D, c::VIRTIO_GPU_CMD_SUBMIT_3D; v::CMD_RESOURCE_MAP_BLOB, c::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB;
    v::CMD_RESOURCE_UNMAP_BLOB, c::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB; v::RESP_OK_NODATA, c::VIRTIO_GPU_RESP_OK_NODATA;
    v::RESP_OK_CAPSET_INFO, c::VIRTIO_GPU_RESP_OK_CAPSET_INFO; v::RESP_OK_CAPSET, c::VIRTIO_GPU_RESP_OK_CAPSET;
    v::RESP_OK_MAP_INFO, c::VIRTIO_GPU_RESP_OK_MAP_INFO; v::RESP_ERR_FIRST, c::VIRTIO_GPU_RESP_ERR_UNSPEC;
}

same!(
    w::AdapterInfo,
    h::VIRTIO_WDDM_AdapterInfo,
    tag = tag,
    abi_version = abi_version,
    struct_size = struct_size,
    capset_mask = capset_mask,
    graphics.start = graphics.start,
    graphics.count = graphics.count,
    reserved = reserved
);
same!(w::Capset, h::VIRTIO_WDDM_Capset, tag = tag, capset_id = capset_id, version = version);
same!(
    w::ContextInit,
    h::VIRTIO_WDDM_ContextInit,
    tag = tag,
    capset_id = capset_id,
    num_rings = num_rings,
    debug_name = debug_name
);
same!(w::BlobMap, h::VIRTIO_WDDM_BlobMap, tag = tag, handle = handle, flags = flags, address = ptr);
same!(w::CommandHeader, h::VIRTIO_WDDM_CommandHeader, id = id, flags = flags, ring = ring, size = size);
same!(w::CreateResource, h::VIRTIO_WDDM_CreateResource, tag = tag);
same!(
    w::CreateAllocation,
    h::VIRTIO_WDDM_CreateAllocation,
    blob.tag = base.blob.tag,
    blob.id = base.blob.id,
    blob.mem = base.blob.mem,
    blob.flags = base.blob.flags,
    blob.size = base.blob.size,
    modifier = modifier,
    resource_id = res_id,
    reserved = reserved
);
same!(w::SubmitCommand, h::VIRTIO_WDDM_SubmitCommand, tag = tag);
value! {
    w::ABI_VERSION, h::SELENE_WDDM_ABI_VERSION; w::ADAPTER_INFO_TAG, h::SELENE_WDDM_ADAPTER_INFO_TAG;
    w::CAPSET_TAG, h::VIRTIO_WDDM_ESCAPE_CAPSET_TAG; w::CONTEXT_INIT_TAG, h::VIRTIO_WDDM_ESCAPE_CONTEXT_INIT_TAG;
    w::BLOB_MAP_TAG, h::VIRTIO_WDDM_ESCAPE_BLOB_MAP_TAG; w::CREATE_RESOURCE_TAG, h::VIRTIO_WDDM_CREATE_RESOURCE_TAG;
    w::ALLOCATE_BLOB_TAG, h::VIRTIO_WDDM_ALLOCATE_BLOB_TAG; w::SUBMIT_COMMAND_TAG, h::VIRTIO_WDDM_SUBMIT_COMMAND_VIRTUAL_TAG;
    w::CAPSET_MASK_VENUS, h::VIRTIO_WDDM_CAPSET_MASK_VENUS; w::BLOB_MAP_UNMAP, h::VIRTIO_WDDM_BLOB_MAP_FLAGS_UNMAP;
    w::COMMAND_ID_SUBMIT, h::VIRTIO_WDDM_COMMAND_ID_SUBMIT; w::COMMAND_FLAG_RING_INDEX, h::VIRTIO_WDDM_COMMAND_FLAG_RING_IDX;
    v::CAPSET_VENUS, h::VIRTIO_WDDM_CAPSET_ID_VENUS; v::BLOB_MEM_HOST3D, h::VIRTIO_WDDM_BLOB_MEM_HOST3D;
    v::BLOB_MAPPABLE, h::VIRTIO_WDDM_BLOB_FLAG_MAPPABLE; v::BLOB_SHAREABLE, h::VIRTIO_WDDM_BLOB_FLAG_SHAREABLE;
}

#[test]
fn layouts_match_the_c_headers() {} // The assertions above already ran.
