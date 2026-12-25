/* SPDX-License-Identifier: MIT
 * Exercise the Windows Venus queue path without a GPU command stream. */
#include <windows.h>
#include <d3dkmthk.h>
#include <stdio.h>
#include "../src/kmd/test-command.h"

#define CHECK(call) do { NTSTATUS s = (call); if (s) { \
    printf("FAIL %s: %#lx\n", #call, (unsigned long)s); return 1; } } while (0)

/* Check both the asynchronous CPU wait and the read-only mapping. A lost
 * interrupt or a device-removed sentinel must never count as completion. */
static int wait_fence(D3DKMT_HANDLE device, D3DKMT_HANDLE fence, UINT64 target,
                      volatile UINT64 *mapping, HANDLE event, UINT64 last_submitted)
{
    D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU w = {.hDevice = device, .ObjectCount = 1,
        .ObjectHandleArray = &fence, .FenceValueArray = &target, .hAsyncEvent = event};
    CHECK(D3DKMTWaitForSynchronizationObjectFromCpu(&w));
    DWORD result = WaitForSingleObject(event, 15000);
    UINT64 value = *mapping;
    if (result != WAIT_OBJECT_0 || value < target || value > last_submitted) {
        printf("FAIL wait=%lu target=%llu mapped=%llu\n", result, target, value);
        return 1;
    }
    return 0;
}

int main(int argc, char **argv)
{
    setbuf(stdout, NULL);
    int loop = argc == 2 && !strcmp(argv[1], "--loop");
    int reject = argc == 2 && !strcmp(argv[1], "--reject");
    int single = argc == 2 && !strcmp(argv[1], "--single");
    if (argc != 1 && !loop && !reject && !single) {
        puts("usage: hwqueue.exe [--loop | --reject | --single]");
        return 2;
    }
    PFND3DKMT_ENUMADAPTERS3 enumerate = (void *)GetProcAddress(LoadLibraryA("gdi32.dll"), "D3DKMTEnumAdapters3");
    if (!enumerate) return 1;
    D3DKMT_ENUMADAPTERS3 e = {0};
    CHECK(enumerate(&e));
    e.pAdapters = calloc(e.NumAdapters, sizeof *e.pAdapters);
    if (!e.pAdapters) return 1;
    CHECK(enumerate(&e));
    D3DKMT_HANDLE adapter = 0;
    for (ULONG i = 0; i < e.NumAdapters; ++i) {
        D3DKMT_QUERY_DEVICE_IDS ids = {0};
        D3DKMT_QUERYADAPTERINFO q = {e.pAdapters[i].hAdapter, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS, &ids, sizeof ids};
        if (!adapter && !D3DKMTQueryAdapterInfo(&q) && ids.DeviceIds.VendorID == 0x1af4 && ids.DeviceIds.DeviceID == 0x1050)
            adapter = q.hAdapter;
        else
            CHECK(D3DKMTCloseAdapter(&(D3DKMT_CLOSEADAPTER){q.hAdapter}));
    }
    free(e.pAdapters);
    if (!adapter) { puts("No 1af4:1050 adapter"); return 1; }
    D3DKMT_WDDM_2_9_CAPS caps = {0};
    D3DKMT_QUERYADAPTERINFO q = {adapter, KMTQAITYPE_WDDM_2_9_CAPS, &caps, sizeof caps};
    CHECK(D3DKMTQueryAdapterInfo(&q));
    printf("1af4:1050 HwSchSupportState=%u HwSchEnabled=%u\n", caps.HwSchSupportState, caps.HwSchEnabled);
    D3DKMT_CREATEDEVICE d = {.hAdapter = adapter};
    CHECK(D3DKMTCreateDevice(&d));
    D3DKMT_CREATECONTEXTVIRTUAL c = {.hDevice = d.hDevice, .Flags.HwQueueSupported = 1, .ClientHint = D3DKMT_CLIENTHINT_VULKAN};
    CHECK(D3DKMTCreateContextVirtual(&c));
    D3DKMT_CREATEHWQUEUE h = {.hHwContext = c.hContext};
    CHECK(D3DKMTCreateHwQueue(&h));
    D3DKMT_CREATEPAGINGQUEUE p = {.hDevice = d.hDevice, .Priority = D3DDDI_PAGINGQUEUE_PRIORITY_NORMAL};
    CHECK(D3DKMTCreatePagingQueue(&p));
    puts("Created hardware and paging queues");
    UINT64 nop = SELENE_TEST_NOP;
    D3DKMT_SUBMITCOMMANDTOHWQUEUE submit = {.hHwQueue = h.hHwQueue, .HwQueueProgressFenceId = 1,
        .CommandLength = sizeof nop, .PrivateDriverDataSize = sizeof nop, .pPrivateDriverData = &nop};
    if (reject) {
        nop ^= 1;
        NTSTATUS status = D3DKMTSubmitCommandToHwQueue(&submit);
        printf("Unknown payload returned %#lx\n", (unsigned long)status);
        if (status != (NTSTATUS)0xc00000e8) return 1;
        goto close_queue;
    }
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!event) return 1;
    volatile UINT64 *progress = h.HwQueueProgressFenceCPUVirtualAddress;
    if (single) {
        CHECK(D3DKMTSubmitCommandToHwQueue(&submit));
        if (wait_fence(d.hDevice, h.hHwQueueProgressFence, 1, progress, event, 1)) return 1;
        CloseHandle(event);
        goto close_queue;
    }
    D3DKMT_CREATESYNCHRONIZATIONOBJECT2 sync = {.hDevice = d.hDevice,
        .Info.Type = D3DDDI_MONITORED_FENCE, .Info.Flags.NoGPUAccess = 1};
    CHECK(D3DKMTCreateSynchronizationObject2(&sync));
    volatile UINT64 *signaled = sync.Info.MonitoredFence.FenceValueCPUVirtualAddress;
    UINT64 id = 0, peak = 0, previous = 0;
    for (unsigned batch = 0; loop || batch < 125; ++batch) {
        for (unsigned i = 0; i < 8; ++i) {
            submit.HwQueueProgressFenceId = ++id;
            CHECK(D3DKMTSubmitCommandToHwQueue(&submit));
            UINT64 done = *progress;
            if (done > id || done < previous) {
                printf("FAIL progress %llu after %llu, submitted %llu\n", done, previous, id);
                return 1;
            }
            previous = done;
            if (id - done > peak) peak = id - done;
        }
        D3DKMT_SUBMITSIGNALSYNCOBJECTSTOHWQUEUE signal = {.BroadcastHwQueueCount = 1,
            .BroadcastHwQueueArray = &h.hHwQueue, .ObjectCount = 1, .ObjectHandleArray = &sync.hSyncObject,
            .FenceValueArray = &id};
        CHECK(D3DKMTSubmitSignalSyncObjectsToHwQueue(&signal));
        if (*signaled == id && *progress < id) {
            puts("FAIL signal overtook progress");
            return 1;
        }
        for (UINT64 target = id - 7; target <= id; ++target)
            if (wait_fence(d.hDevice, h.hHwQueueProgressFence, target, progress, event, id)) return 1;
        if (wait_fence(d.hDevice, sync.hSyncObject, id, signaled, event, id)) return 1;
        previous = id;
        if (!batch) printf("First batch complete, peak pending %llu\n", peak);
    }
    printf("Completed %llu, peak pending %llu\n", id, peak);
    if (peak <= 2) return 1;
    CloseHandle(event);
    CHECK(D3DKMTDestroySynchronizationObject(&(D3DKMT_DESTROYSYNCHRONIZATIONOBJECT){sync.hSyncObject}));

close_queue:
    CHECK(D3DKMTDestroyHwQueue(&(D3DKMT_DESTROYHWQUEUE){h.hHwQueue}));
    CHECK(D3DKMTDestroyContext(&(D3DKMT_DESTROYCONTEXT){c.hContext}));
    CHECK(D3DKMTDestroyPagingQueue(&(D3DDDI_DESTROYPAGINGQUEUE){p.hPagingQueue}));
    CHECK(D3DKMTDestroyDevice(&(D3DKMT_DESTROYDEVICE){d.hDevice}));
    CHECK(D3DKMTCloseAdapter(&(D3DKMT_CLOSEADAPTER){adapter}));
    return 0;
}
