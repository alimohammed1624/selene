/* SPDX-License-Identifier: MIT
 * virtio-gpu wire format, written from the OASIS virtio specification.
 * All fields are little-endian; Selene targets x86-64 only. */
#pragma once
#include <stdint.h>

enum {
    SVG_F_VIRGL = 0, SVG_F_EDID = 1, SVG_F_RESOURCE_UUID = 2,
    SVG_F_RESOURCE_BLOB = 3, SVG_F_CONTEXT_INIT = 4,
};
enum { SVG_SHM_HOST_VISIBLE = 1 };
enum { SVG_CAPSET_VENUS = 4 };
enum { SVG_FLAG_FENCE = 1u << 0, SVG_FLAG_RING_IDX = 1u << 1 };
enum { SVG_BLOB_MEM_GUEST = 1, SVG_BLOB_MEM_HOST3D = 2, SVG_BLOB_MEM_HOST3D_GUEST = 3 };
enum { SVG_BLOB_MAPPABLE = 1, SVG_BLOB_SHAREABLE = 2, SVG_BLOB_CROSS_DEVICE = 4 };
enum { SVG_MAP_CACHE_MASK = 0xf, SVG_MAP_CACHED = 1, SVG_MAP_UNCACHED = 2, SVG_MAP_WC = 3 };

enum {
    SVG_CMD_RESOURCE_UNREF = 0x0102,
    SVG_CMD_GET_CAPSET_INFO = 0x0108,
    SVG_CMD_GET_CAPSET = 0x0109,
    SVG_CMD_RESOURCE_CREATE_BLOB = 0x010c,
    SVG_CMD_CTX_CREATE = 0x0200,
    SVG_CMD_CTX_DESTROY = 0x0201,
    SVG_CMD_CTX_ATTACH_RESOURCE = 0x0202,
    SVG_CMD_CTX_DETACH_RESOURCE = 0x0203,
    SVG_CMD_SUBMIT_3D = 0x0207,
    SVG_CMD_RESOURCE_MAP_BLOB = 0x0208,
    SVG_CMD_RESOURCE_UNMAP_BLOB = 0x0209,
    SVG_RESP_OK_NODATA = 0x1100,
    SVG_RESP_OK_CAPSET_INFO = 0x1102,
    SVG_RESP_OK_CAPSET = 0x1103,
    SVG_RESP_OK_MAP_INFO = 0x1106,
    SVG_RESP_ERR_FIRST = 0x1200,
};

typedef struct {
    uint32_t type, flags;
    uint64_t fence_id;
    uint32_t ctx_id;
    uint8_t ring_idx, padding[3];
} svg_hdr;

typedef struct { uint32_t events_read, events_clear, num_scanouts, num_capsets; } svg_config;
/* Used by RESOURCE_UNREF, CTX_ATTACH/DETACH_RESOURCE and RESOURCE_UNMAP_BLOB. */
typedef struct { svg_hdr hdr; uint32_t resource_id, padding; } svg_resource_cmd;
typedef struct { svg_hdr hdr; uint32_t capset_index, padding; } svg_get_capset_info;
typedef struct { svg_hdr hdr; uint32_t capset_id, max_version, max_size, padding; } svg_resp_capset_info;
typedef struct { svg_hdr hdr; uint32_t capset_id, version; } svg_get_capset;
typedef struct { svg_hdr hdr; uint32_t name_len, context_init; char name[64]; } svg_ctx_create;
typedef struct { svg_hdr hdr; uint32_t size, padding; } svg_submit_3d;
typedef struct {
    svg_hdr hdr;
    uint32_t resource_id, blob_mem, blob_flags, nr_entries;
    uint64_t blob_id, size;
} svg_create_blob;
typedef struct { svg_hdr hdr; uint32_t resource_id, padding; uint64_t offset; } svg_map_blob;
typedef struct { svg_hdr hdr; uint32_t map_info, padding; } svg_resp_map_info;
