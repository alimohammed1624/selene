/* SPDX-License-Identifier: MIT
 * MmMapLockedPagesSpecifyCache reports a failed user mapping by raising an
 * exception, which Rust cannot catch. */
#include <ntddk.h>

/* Map a locked MDL into the current process, never executable. NULL on failure. */
void *selene_map_user(PMDL mdl, MEMORY_CACHING_TYPE cache)
{
    __try {
        return MmMapLockedPagesSpecifyCache(mdl, UserMode, cache, NULL, FALSE, NormalPagePriority | MdlMappingNoExecute);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return NULL;
    }
}
