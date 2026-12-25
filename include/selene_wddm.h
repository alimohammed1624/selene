/* SPDX-License-Identifier: MIT
 * Private data shared by Selene's kernel driver and its Venus Vulkan driver.
 *
 * Original layout. The VIRTIO_WDDM_* names are the ones used by Mesa's
 * MIT-licensed Windows renderer (merge request !47356), so that renderer needs
 * little patching. The layout is NOT compatible with drivers or ICDs built
 * from that merge request's own header.
 *
 * Both sides must be built from the same SELENE_WDDM_ABI_VERSION. Bump it for
 * any change to a layout or a value below. All fields are little-endian. The
 * kernel must treat everything marked "in" as untrusted: reject wrong tags,
 * short buffers, unknown flags and non-zero reserved fields. */
#ifndef SELENE_WDDM_H
#define SELENE_WDDM_H

#include <stddef.h>
#include <stdint.h>

#define SELENE_WDDM_ABI_VERSION 1u

/* "SELN" followed by four characters naming the structure. */
#define SELENE_WDDM_TAG(a, b, c, d) \
   (0x53454c4e00000000ull | (uint64_t)(a) << 24 | (uint64_t)(b) << 16 | (uint64_t)(c) << 8 | (uint64_t)(d))
#define SELENE_WDDM_ADAPTER_INFO_TAG           SELENE_WDDM_TAG('I', 'N', 'F', 'O')
#define VIRTIO_WDDM_ESCAPE_CAPSET_TAG          SELENE_WDDM_TAG('C', 'A', 'P', 'S')
#define VIRTIO_WDDM_ESCAPE_CONTEXT_INIT_TAG    SELENE_WDDM_TAG('C', 'T', 'X', 'I')
#define VIRTIO_WDDM_ESCAPE_BLOB_MAP_TAG        SELENE_WDDM_TAG('B', 'M', 'A', 'P')
#define VIRTIO_WDDM_CREATE_RESOURCE_TAG        SELENE_WDDM_TAG('R', 'S', 'R', 'C')
#define VIRTIO_WDDM_ALLOCATE_BLOB_TAG          SELENE_WDDM_TAG('B', 'L', 'O', 'B')
#define VIRTIO_WDDM_SUBMIT_COMMAND_VIRTUAL_TAG SELENE_WDDM_TAG('S', 'U', 'B', 'M')

/* Values defined by the virtio-gpu specification. */
#define VIRTIO_WDDM_CAPSET_ID_VENUS     4u
#define VIRTIO_WDDM_BLOB_MEM_HOST3D     2u
#define VIRTIO_WDDM_BLOB_FLAG_MAPPABLE  1u
#define VIRTIO_WDDM_BLOB_FLAG_SHAREABLE 2u

#define VIRTIO_WDDM_CAPSET_MASK_VENUS (1ull << VIRTIO_WDDM_CAPSET_ID_VENUS)

typedef uint32_t VIRTIO_WDDM_BlobFlag;

/* D3DKMTQueryAdapterInfo(KMTQAITYPE_UMDRIVERPRIVATE). Everything is out; the
 * caller zeroes the buffer. Check tag and abi_version before anything else:
 * other drivers can bind to the same PCI ID. */
typedef struct {
   uint64_t tag;                 /* SELENE_WDDM_ADAPTER_INFO_TAG */
   uint32_t abi_version;         /* SELENE_WDDM_ABI_VERSION */
   uint32_t struct_size;         /* bytes written by the kernel */
   uint64_t capset_mask;         /* bit N: host offers capset N */
   struct {
      uint32_t start, count;     /* WDDM node ordinals */
   } graphics;
   uint64_t reserved[4];
} VIRTIO_WDDM_AdapterInfo;

/* Escape: read a capset. The capset bytes follow the structure (out); the
 * kernel zeroes whatever the host does not fill. */
typedef struct {
   uint64_t tag;
   uint32_t capset_id;
   uint32_t version;
} VIRTIO_WDDM_Capset;

/* Escape: create the device's virtio-gpu context. It lives until the D3DKMT
 * device is destroyed. */
typedef struct {
   uint64_t tag;
   uint32_t capset_id;
   uint32_t num_rings;
   uint8_t debug_name[64];       /* NUL-terminated */
} VIRTIO_WDDM_ContextInit;

/* Escape: map or unmap a blob in the calling process. */
#define VIRTIO_WDDM_BLOB_MAP_FLAGS_UNMAP 1u
typedef struct {
   uint64_t tag;
   uint32_t handle;              /* D3DKMT allocation handle */
   uint32_t flags;               /* 0 to map */
   union {
      void *ptr;
      uint64_t u64;
   } ptr;                        /* out for map, in for unmap */
} VIRTIO_WDDM_BlobMap;

/* A command batch: this header, then size bytes of Venus commands. */
#define VIRTIO_WDDM_COMMAND_ID_SUBMIT     0x5355u
#define VIRTIO_WDDM_COMMAND_FLAG_RING_IDX 1u   /* ring is valid */
typedef struct {
   uint32_t id;
   uint32_t flags;
   uint32_t ring;
   uint32_t size;
} VIRTIO_WDDM_CommandHeader;

/* CreateAllocation, resource level. May be followed by one command batch,
 * which must reach the host before the blob is created. The buffer can be
 * longer than the batch; use the batch header's size. */
typedef struct {
   uint64_t tag;
} VIRTIO_WDDM_CreateResource;

/* CreateAllocation, allocation level. */
typedef struct {
   union {
      struct {
         uint64_t tag;
         uint64_t id;            /* Venus memory object, 0 for shared memory */
         uint32_t mem;
         uint32_t flags;
         uint64_t size;          /* in: requested, out: actual */
      } blob;
   } base;
   uint64_t modifier;            /* DRM format modifier */
   uint32_t res_id;              /* out: virtio-gpu resource, never 0 */
   uint32_t reserved;
} VIRTIO_WDDM_CreateAllocation;

/* SubmitCommandToHwQueue: this structure, then one command batch. */
typedef struct {
   uint64_t tag;
} VIRTIO_WDDM_SubmitCommand;

#ifdef __cplusplus
#define SELENE_WDDM_CHECK(condition) static_assert(condition, #condition)
#else
#define SELENE_WDDM_CHECK(condition) _Static_assert(condition, #condition)
#endif
#define SELENE_WDDM_SIZE(type, size) SELENE_WDDM_CHECK(sizeof(type) == (size))
#define SELENE_WDDM_AT(type, field, offset) SELENE_WDDM_CHECK(offsetof(type, field) == (offset))

SELENE_WDDM_SIZE(VIRTIO_WDDM_AdapterInfo, 64);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, tag, 0);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, abi_version, 8);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, struct_size, 12);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, capset_mask, 16);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, graphics.start, 24);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, graphics.count, 28);
SELENE_WDDM_AT(VIRTIO_WDDM_AdapterInfo, reserved, 32);

SELENE_WDDM_SIZE(VIRTIO_WDDM_Capset, 16);
SELENE_WDDM_AT(VIRTIO_WDDM_Capset, tag, 0);
SELENE_WDDM_AT(VIRTIO_WDDM_Capset, capset_id, 8);
SELENE_WDDM_AT(VIRTIO_WDDM_Capset, version, 12);

SELENE_WDDM_SIZE(VIRTIO_WDDM_ContextInit, 80);
SELENE_WDDM_AT(VIRTIO_WDDM_ContextInit, tag, 0);
SELENE_WDDM_AT(VIRTIO_WDDM_ContextInit, capset_id, 8);
SELENE_WDDM_AT(VIRTIO_WDDM_ContextInit, num_rings, 12);
SELENE_WDDM_AT(VIRTIO_WDDM_ContextInit, debug_name, 16);

SELENE_WDDM_SIZE(VIRTIO_WDDM_BlobMap, 24);
SELENE_WDDM_AT(VIRTIO_WDDM_BlobMap, tag, 0);
SELENE_WDDM_AT(VIRTIO_WDDM_BlobMap, handle, 8);
SELENE_WDDM_AT(VIRTIO_WDDM_BlobMap, flags, 12);
SELENE_WDDM_AT(VIRTIO_WDDM_BlobMap, ptr, 16);

SELENE_WDDM_SIZE(VIRTIO_WDDM_CommandHeader, 16);
SELENE_WDDM_AT(VIRTIO_WDDM_CommandHeader, id, 0);
SELENE_WDDM_AT(VIRTIO_WDDM_CommandHeader, flags, 4);
SELENE_WDDM_AT(VIRTIO_WDDM_CommandHeader, ring, 8);
SELENE_WDDM_AT(VIRTIO_WDDM_CommandHeader, size, 12);

SELENE_WDDM_SIZE(VIRTIO_WDDM_CreateResource, 8);

SELENE_WDDM_SIZE(VIRTIO_WDDM_CreateAllocation, 48);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, base.blob.tag, 0);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, base.blob.id, 8);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, base.blob.mem, 16);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, base.blob.flags, 20);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, base.blob.size, 24);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, modifier, 32);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, res_id, 40);
SELENE_WDDM_AT(VIRTIO_WDDM_CreateAllocation, reserved, 44);

SELENE_WDDM_SIZE(VIRTIO_WDDM_SubmitCommand, 8);

#endif
