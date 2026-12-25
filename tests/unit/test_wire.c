/* SPDX-License-Identifier: MIT
 * Compile-time check of our wire structs against the Linux UAPI header. */
#include <stddef.h>
#include <stdio.h>
#include <linux/virtio_gpu.h>
#include "virtio_gpu.h"
#define SAME(a, b) _Static_assert(sizeof(a) == sizeof(struct b), #a)
#define VAL(a, b) _Static_assert((int)(a) == (int)(b), #a)
#define OFF(a, f, b, g) _Static_assert(offsetof(a, f) == offsetof(struct b, g), #a "." #f)
SAME(svg_hdr, virtio_gpu_ctrl_hdr); OFF(svg_hdr, ring_idx, virtio_gpu_ctrl_hdr, ring_idx);
SAME(svg_config, virtio_gpu_config);
SAME(svg_resource_cmd, virtio_gpu_resource_unref); SAME(svg_resource_cmd, virtio_gpu_ctx_resource);
SAME(svg_resource_cmd, virtio_gpu_resource_unmap_blob);
SAME(svg_get_capset_info, virtio_gpu_get_capset_info); SAME(svg_resp_capset_info, virtio_gpu_resp_capset_info);
SAME(svg_get_capset, virtio_gpu_get_capset);
SAME(svg_ctx_create, virtio_gpu_ctx_create); OFF(svg_ctx_create, context_init, virtio_gpu_ctx_create, context_init);
SAME(svg_submit_3d, virtio_gpu_cmd_submit);
SAME(svg_create_blob, virtio_gpu_resource_create_blob); OFF(svg_create_blob, blob_id, virtio_gpu_resource_create_blob, blob_id);
SAME(svg_map_blob, virtio_gpu_resource_map_blob); OFF(svg_map_blob, offset, virtio_gpu_resource_map_blob, offset);
SAME(svg_resp_map_info, virtio_gpu_resp_map_info);
VAL(SVG_F_VIRGL, VIRTIO_GPU_F_VIRGL); VAL(SVG_F_RESOURCE_BLOB, VIRTIO_GPU_F_RESOURCE_BLOB); VAL(SVG_F_CONTEXT_INIT, VIRTIO_GPU_F_CONTEXT_INIT);
VAL(SVG_FLAG_RING_IDX, VIRTIO_GPU_FLAG_INFO_RING_IDX); VAL(SVG_BLOB_MEM_HOST3D, VIRTIO_GPU_BLOB_MEM_HOST3D);
VAL(SVG_CMD_RESOURCE_UNREF, VIRTIO_GPU_CMD_RESOURCE_UNREF); VAL(SVG_CMD_GET_CAPSET_INFO, VIRTIO_GPU_CMD_GET_CAPSET_INFO);
VAL(SVG_CMD_GET_CAPSET, VIRTIO_GPU_CMD_GET_CAPSET); VAL(SVG_CMD_RESOURCE_CREATE_BLOB, VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB);
VAL(SVG_CMD_CTX_CREATE, VIRTIO_GPU_CMD_CTX_CREATE); VAL(SVG_CMD_CTX_DESTROY, VIRTIO_GPU_CMD_CTX_DESTROY);
VAL(SVG_CMD_CTX_ATTACH_RESOURCE, VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE); VAL(SVG_CMD_CTX_DETACH_RESOURCE, VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE);
VAL(SVG_CMD_SUBMIT_3D, VIRTIO_GPU_CMD_SUBMIT_3D); VAL(SVG_CMD_RESOURCE_MAP_BLOB, VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB);
VAL(SVG_CMD_RESOURCE_UNMAP_BLOB, VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB); VAL(SVG_RESP_OK_NODATA, VIRTIO_GPU_RESP_OK_NODATA);
VAL(SVG_RESP_OK_CAPSET_INFO, VIRTIO_GPU_RESP_OK_CAPSET_INFO); VAL(SVG_RESP_OK_CAPSET, VIRTIO_GPU_RESP_OK_CAPSET);
VAL(SVG_RESP_OK_MAP_INFO, VIRTIO_GPU_RESP_OK_MAP_INFO); VAL(SVG_RESP_ERR_FIRST, VIRTIO_GPU_RESP_ERR_UNSPEC);
int main(void) { puts("wire: ok"); }
