/* SPDX-License-Identifier: MIT
 * Private interface between the probe driver and its test. Not a stable ABI. */
#pragma once
#include <stdint.h>
/* {6C0B5E0E-6B1C-4C0E-9A55-53454C4E0001} */
DEFINE_GUID(GUID_SELENE_PROBE, 0x6c0b5e0e, 0x6b1c, 0x4c0e, 0x9a, 0x55, 0x53, 0x45, 0x4c, 0x4e, 0x00, 0x01);

#define PROBE_IOCTL(n) CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800 + (n), METHOD_BUFFERED, FILE_READ_DATA | FILE_WRITE_DATA)
#define IOCTL_PROBE_INFO        PROBE_IOCTL(0)  /* out: probe_info */
#define IOCTL_PROBE_CONTEXT     PROBE_IOCTL(1)  /* creates the one Venus context of this handle */
#define IOCTL_PROBE_BLOB        PROBE_IOCTL(2)  /* in: uint32_t size; out: probe_blob */
#define IOCTL_PROBE_SUBMIT      PROBE_IOCTL(3)  /* in: Venus commands */

#define PROBE_MAX_SUBMIT 4096u
#define PROBE_MAX_BLOB   (16u << 20)

typedef struct {
    uint64_t features, aperture_size;
    uint32_t num_capsets, venus_version, venus_size, reserved;
    uint8_t capset[160];
} probe_info;
typedef struct { uint64_t address; uint32_t resource_id, map_info; } probe_blob;
