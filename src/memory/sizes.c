/* SPDX-License-Identifier: MIT
 * Never linked. As src/kmd/sizes.c, for the memory driver. */
#include "ddk.h"
#define SIZE(type) char size_of_##type[sizeof(type)];
SIZE(BUS_INTERFACE_STANDARD)
SIZE(CM_PARTIAL_RESOURCE_DESCRIPTOR)
SIZE(KEVENT)
SIZE(MDL)
SIZE(PHYSICAL_MEMORY_RANGE)
SIZE(WDF_DRIVER_CONFIG)
SIZE(WDF_PNPPOWER_EVENT_CALLBACKS)
