/* SPDX-License-Identifier: MIT
 * Render-only WDDM adapter with a CPU-only test queue. No GPU work yet. */
#include <ntddk.h>
#include <stdarg.h>
#include <stdio.h>
#include <dispmprt.h>
#include "test-command.h"

/* Kernel debugger, plus QEMU's debug console port. */
static void Log(const char *format, ...)
{
    char text[256];
    va_list args;
    va_start(args, format);
    _vsnprintf(text, sizeof text - 1, format, args);
    va_end(args);
    text[sizeof text - 1] = 0;
    DbgPrintEx(DPFLTR_IHVVIDEO_ID, DPFLTR_ERROR_LEVEL, "%s", text);
    for (const char *c = text; *c; c++) __asm__ volatile("outb %%al, %%dx" : : "d"((unsigned short)0xe9), "a"((unsigned char)*c));
}
#define LOG(...) Log("selene: " __VA_ARGS__)

enum { VA_BITS = 39, VA_LEVELS = 3, PAGING_BUFFER = 64 * 1024 };
#define SEGMENT_SIZE (1ull << 30)

enum { PROCESS, DEVICE, CONTEXT_HANDLE, QUEUE, KIND_COUNT };
enum { MAX_PENDING = 64 };
static KDEFERRED_ROUTINE Complete;

typedef struct {
    volatile LONG live[KIND_COUNT];
    KSPIN_LOCK lock;
    LIST_ENTRY pending;
    KTIMER timer;
    KDPC complete;
    BOOLEAN armed, resetting;
    struct hw_queue *stuck;
#ifdef SELENE_STALL_ONCE
    BOOLEAN injected;
#endif
    LONG dpcLogged;
    PDEVICE_OBJECT pdo;
    DXGKRNL_INTERFACE dxgk;
    KIRQL completeIrql, interruptIrql;
} adapter;

static NTSTATUS AddDevice(CONST PDEVICE_OBJECT pdo, PVOID *context)
{
    adapter *a = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof *a, 'eleS');
    LOG("AddDevice\n");
    if (!a) return STATUS_INSUFFICIENT_RESOURCES;
    KeInitializeSpinLock(&a->lock);
    InitializeListHead(&a->pending);
    KeInitializeTimer(&a->timer);
    KeInitializeDpc(&a->complete, Complete, a);
    a->pdo = pdo;
    *context = a;
    return STATUS_SUCCESS;
}
static NTSTATUS StartDevice(CONST PVOID context, PDXGK_START_INFO info, PDXGKRNL_INTERFACE dxgk, PULONG sources, PULONG children)
{
    adapter *a = context;
    a->dxgk = *dxgk;
    /* This adapter has no software submission path. Let Dxgkrnl decide
     * whether it can enable context scheduling before advertising it. */
    DXGKARGCB_QUERYFEATURESUPPORT f = {
        .DeviceHandle = dxgk->DeviceHandle,
        .FeatureId = DXGK_FEATURE_HWSCH,
        .DriverSupportState = DXGK_FEATURE_SUPPORT_ALWAYS_ON
    };
    NTSTATUS s = dxgk->DxgkCbQueryFeatureSupport(&f);

    LOG("HWSCH state %u status %#x enabled %u\n", f.DriverSupportState, s, f.Enabled);
    if (!NT_SUCCESS(s)) return s;
    if (!f.Enabled) return STATUS_NOT_SUPPORTED;
    *sources = 0;                       /* render only: no display outputs */
    *children = 0;
    LOG("StartDevice: Windows interface version %#x, size %u\n", dxgk->Version, dxgk->Size);
    UNREFERENCED_PARAMETER(info);
    return STATUS_SUCCESS;
}
static NTSTATUS StopDevice(PVOID context)
{
    adapter *a = context;
    KeCancelTimer(&a->timer);
    KeFlushQueuedDpcs();
    a->armed = FALSE;
    LOG("StopDevice\n");
    return STATUS_SUCCESS;
}
static NTSTATUS RemoveDevice(CONST PVOID context) { LOG("RemoveDevice\n"); ExFreePool(context); return STATUS_SUCCESS; }
static VOID ResetDevice(CONST PVOID context) { UNREFERENCED_PARAMETER(context); }
static VOID Unload(VOID) { LOG("Unload\n"); }
static BOOLEAN InterruptRoutine(CONST PVOID context, ULONG message) { UNREFERENCED_PARAMETER(context); UNREFERENCED_PARAMETER(message); return FALSE; }
static VOID DpcRoutine(PVOID context)
{
    adapter *a = context;
    a->dxgk.DxgkCbNotifyDpc(a->dxgk.DeviceHandle);
    if (!InterlockedExchange(&a->dpcLogged, 1))
        LOG("IRQL completion %u interrupt %u NotifyDpc %u\n", a->completeIrql, a->interruptIrql, KeGetCurrentIrql());
}
static NTSTATUS SetPowerState(CONST PVOID context, ULONG uid, DEVICE_POWER_STATE state, POWER_ACTION action)
{
    UNREFERENCED_PARAMETER(context); UNREFERENCED_PARAMETER(action);
    LOG("SetPowerState: component %#x to D%d\n", uid, state - 1);
    return STATUS_SUCCESS;
}

static NTSTATUS QueryAdapterInfo(CONST HANDLE context, CONST DXGKARG_QUERYADAPTERINFO *q)
{
    adapter *a = context;
    NTSTATUS status = STATUS_SUCCESS;
#define REPLY(type, name) type *name = q->pOutputData; if (q->OutputDataSize < sizeof *name) { status = STATUS_BUFFER_TOO_SMALL; break; }
    switch (q->Type) {
    case DXGKQAITYPE_DRIVERCAPS: {
        REPLY(DXGK_DRIVERCAPS, c)
        RtlZeroMemory(c, sizeof *c);
        c->HighestAcceptableAddress.QuadPart = -1;
        /* Required by Dxgkrnl for WDDM 2.x even with zero VidPN sources. */
        c->FlipCaps.FlipOnVSyncMmIo = 1;
        c->SchedulingCaps.MultiEngineAware = 1;
        c->SchedulingCaps.PreemptionAware = 1;
        c->SchedulingCaps.CancelCommandAware = 1;
        c->MemoryManagementCaps.VirtualAddressingSupported = 1;
        c->MemoryManagementCaps.GpuMmuSupported = 1;
        c->GpuEngineTopology.NbAsymetricProcessingNodes = 1;
        c->WDDMVersion = DXGKDDI_WDDMv2_9;
        c->PreemptionCaps.GraphicsPreemptionGranularity = D3DKMDT_GRAPHICS_PREEMPTION_DMA_BUFFER_BOUNDARY;
        c->PreemptionCaps.ComputePreemptionGranularity = D3DKMDT_COMPUTE_PREEMPTION_DMA_BUFFER_BOUNDARY;
        c->SupportNonVGA = TRUE;
        c->SupportPerEngineTDR = TRUE;
        break;
    }
    case DXGKQAITYPE_WDDMDEVICECAPS: {
        REPLY(DXGK_WDDMDEVICECAPS, c)
        c->WDDMVersion = DXGKDDI_WDDMv2_9;
        break;
    }
    case DXGKQAITYPE_PHYSICALADAPTERCAPS: {
        REPLY(DXGK_PHYSICALADAPTERCAPS, c)
        RtlZeroMemory(c, sizeof *c);
        c->NumExecutionNodes = 1;
        c->DxgkPhysicalAdapterHandle = a->dxgk.DeviceHandle;
        c->Flags.GpuMmuSupported = 1;
        break;
    }
    case DXGKQAITYPE_GPUMMUCAPS: {
        REPLY(DXGK_GPUMMUCAPS, c)
        RtlZeroMemory(c, sizeof *c);
        c->ReadOnlyMemorySupported = 1;
        c->ZeroInPteSupported = 1;
        c->CacheCoherentMemorySupported = 1;
        c->PageTableUpdateMode = DXGK_PAGETABLEUPDATE_CPU_VIRTUAL;
        c->VirtualAddressBitCount = VA_BITS;
        c->PageTableLevelCount = VA_LEVELS;
        break;
    }
    case DXGKQAITYPE_PAGETABLELEVELDESC: {
        REPLY(DXGK_PAGE_TABLE_LEVEL_DESC, c)
        RtlZeroMemory(c, sizeof *c);
        c->PageTableIndexBitCount = 9;
        c->PageTableSegmentId = 1;
        c->PagingProcessPageTableSegmentId = 1;
        c->PageTableSizeInBytes = PAGE_SIZE;
        break;
    }
    case DXGKQAITYPE_QUERYSEGMENT4: {
        REPLY(DXGK_QUERYSEGMENTOUT4, c)
        if (c->pSegmentDescriptor) {
            DXGK_SEGMENTDESCRIPTOR4 *s = (DXGK_SEGMENTDESCRIPTOR4 *)c->pSegmentDescriptor;
            RtlZeroMemory(s, sizeof *s);
            s->Flags.Aperture = 1;
            s->Flags.CpuVisible = 1;
            s->Flags.CacheCoherent = 1;
            s->BaseAddress.QuadPart = PAGE_SIZE;
            s->Size = s->CommitLimit = SEGMENT_SIZE;
        }
        c->NbSegment = 1;
        c->PagingBufferSegmentId = 0;
        c->PagingBufferSize = PAGING_BUFFER;
        c->PagingBufferPrivateDataSize = 0;
        c->SegmentDescriptorStride = sizeof(DXGK_SEGMENTDESCRIPTOR4);
        break;
    }
    case DXGKQAITYPE_PHYSICAL_MEMORY_CAPS: {
        REPLY(DXGK_PHYSICAL_MEMORY_CAPS, c)
        c->HighestVisibleAddress.QuadPart = -1;
        break;
    }
    case DXGKQAITYPE_NUMPOWERCOMPONENTS: {
        REPLY(UINT, c)
        *c = 0;
        break;
    }
    default:
        status = STATUS_INVALID_PARAMETER;
    }
    if (q->Type != DXGKQAITYPE_NODEPERFDATA && q->Type != DXGKQAITYPE_ADAPTERPERFDATA)
        LOG("QueryAdapterInfo type %d (in %u, out %u bytes): %#x\n", q->Type, q->InputDataSize, q->OutputDataSize, status);
    return status;
}

static NTSTATUS GetNodeMetadata(CONST HANDLE context, UINT node, DXGKARG_GETNODEMETADATA *m)
{
    UNREFERENCED_PARAMETER(context);
    LOG("GetNodeMetadata: node %u\n", node);
    if ((node & 0xffff) != 0) return STATUS_INVALID_PARAMETER;
    RtlZeroMemory(m, sizeof *m);
    m->EngineType = DXGK_ENGINE_TYPE_3D;
    m->GpuMmuSupported = TRUE;
    m->Flags.ContextSchedulingSupported = 1;
    m->Flags.RingBufferFenceRelease = 1;
    m->Flags.MaxInFlightHwQueueBuffers = MAX_PENDING;
    return STATUS_SUCCESS;
}

/* No clock or power controls on this virtual device. */
static VOID SetStablePowerState(CONST HANDLE context, CONST DXGKARG_SETSTABLEPOWERSTATE *args)
{
    UNREFERENCED_PARAMETER(context);
    LOG("SetStablePowerState: %d\n", args->Enabled);
}

/* Count live handles, including the scheduler's startup objects. */
typedef struct {
    adapter *a;
    HANDLE dxgkHandle;
} kmd_object;

static NTSTATUS CreateObject(adapter *a, HANDLE dxgkHandle, HANDLE *out, unsigned kind)
{
    kmd_object *o = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof *o, 'eleS');
    if (!o) return STATUS_INSUFFICIENT_RESOURCES;
    o->dxgkHandle = dxgkHandle;
    o->a = a;
    InterlockedIncrement(&a->live[kind]);
    *out = o;
    return STATUS_SUCCESS;
}

static NTSTATUS DestroyObject(kmd_object *o, unsigned kind)
{
    adapter *a = o->a;
    ExFreePool(o);
    InterlockedDecrement(&a->live[kind]);
    if (kind == PROCESS)
        LOG("live process/device/context/queue %ld/%ld/%ld/%ld\n",
            a->live[PROCESS], a->live[DEVICE], a->live[CONTEXT_HANDLE], a->live[QUEUE]);
    return STATUS_SUCCESS;
}

static NTSTATUS CreateProcess(HANDLE a, DXGKARG_CREATEPROCESS *args)
{
    return CreateObject(a, args->hDxgkProcess, &args->hKmdProcess, PROCESS);
}

static NTSTATUS DestroyProcess(HANDLE a, HANDLE p)
{
    UNREFERENCED_PARAMETER(a);
    return DestroyObject(p, PROCESS);
}

static NTSTATUS CreateDevice(HANDLE a, DXGKARG_CREATEDEVICE *args)
{
    return CreateObject(a, args->hDevice, &args->hDevice, DEVICE);
}

static NTSTATUS DestroyDevice(HANDLE device)
{
    return DestroyObject(device, DEVICE);
}

static NTSTATUS CreateContext(HANDLE device, DXGKARG_CREATECONTEXT *args)
{
    kmd_object *d = device;
    LOG("CreateContext: node %u, flags %#x\n", args->NodeOrdinal, args->Flags.Value);
    if (args->NodeOrdinal || args->PrivateDriverDataSize || !args->Flags.VirtualAddressing ||
        (!args->Flags.SystemContext && !args->Flags.HwQueueSupported)) return STATUS_NOT_SUPPORTED;
    RtlZeroMemory(&args->ContextInfo, sizeof args->ContextInfo);
    args->ContextInfo.DmaBufferSize = PAGING_BUFFER;
    args->ContextInfo.DmaBufferPrivateDataSize = sizeof(UINT64);
    args->ContextInfo.DmaBufferSegmentSet = 1;
    args->ContextInfo.AllocationListSize = DXGK_ALLOCATION_LIST_SIZE_GDICONTEXT;
    args->ContextInfo.PatchLocationListSize = 256;
    return CreateObject(d->a, args->hContext, &args->hContext, CONTEXT_HANDLE);
}

static NTSTATUS DestroyContext(HANDLE context)
{
    return DestroyObject(context, CONTEXT_HANDLE);
}

typedef struct hw_queue {
    kmd_object *context;
    LIST_ENTRY link;
    volatile LONG64 *fence;
    UINT64 submitted, completed, peak;
    BOOLEAN stalled;
} hw_queue;

static NTSTATUS CreateHwQueue(HANDLE context, DXGKARG_CREATEHWQUEUE *args)
{
    kmd_object *c = context;
    if (args->PrivateDriverDataSize || args->Flags.Value) return STATUS_INVALID_PARAMETER;
    hw_queue *q = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof *q, 'eleS');
    if (!q) return STATUS_INSUFFICIENT_RESOURCES;
    q->context = c;
    InterlockedIncrement(&c->a->live[QUEUE]);
    args->hHwQueue = q;
    return STATUS_SUCCESS;
}

static NTSTATUS DestroyHwQueue(HANDLE queue)
{
    hw_queue *q = queue;
    adapter *a = q->context->a;
    KIRQL old;
    KeAcquireSpinLock(&a->lock, &old);
    /* Complete holds this lock across every write to the queue fence. */
    if (a->stuck == q) a->stuck = NULL;
    if (!q->stalled && q->submitted != q->completed) RemoveEntryList(&q->link);
    KeReleaseSpinLock(&a->lock, old);
    LOG("DestroyHwQueue: submitted %llu completed %llu peak %llu\n", q->submitted, q->completed, q->peak);
    InterlockedDecrement(&a->live[QUEUE]);
    ExFreePool(q);
    return STATUS_SUCCESS;
}

/* No command on this test engine can access a GPU VA. There is no
 * translation cache, hardware page table or aperture to program. */
static NTSTATUS BuildPagingBuffer(HANDLE adapterHandle, DXGKARG_BUILDPAGINGBUFFER *args)
{
    UNREFERENCED_PARAMETER(adapterHandle);

    switch (args->Operation) {
    case DXGK_OPERATION_UPDATE_PAGE_TABLE:
    case DXGK_OPERATION_FLUSH_TLB:
        return STATUS_SUCCESS;
    default:
        return STATUS_NOT_SUPPORTED;
    }
}

static SIZE_T GetRootPageTableSize(HANDLE a, DXGKARG_GETROOTPAGETABLESIZE *args)
{
    UNREFERENCED_PARAMETER(a);
    LOG("GetRootPageTableSize: %u\n", args->NumberOfPte);
    args->NumberOfPte = 512;
    return PAGE_SIZE;
}

static VOID SetRootPageTable(HANDLE a, const DXGKARG_SETROOTPAGETABLE *args)
{
    UNREFERENCED_PARAMETER(a);
    LOG("SetRootPageTable: %u\n", args->NumEntries);
}

static BOOLEAN Notify(PVOID context)
{
    adapter *a = context;
    DXGKARGCB_NOTIFY_INTERRUPT_DATA n = {.InterruptType = DXGK_INTERRUPT_MONITORED_FENCE_SIGNALED};
    a->interruptIrql = KeGetCurrentIrql();
    a->dxgk.DxgkCbNotifyInterrupt(a->dxgk.DeviceHandle, &n);
    a->dxgk.DxgkCbQueueDpc(a->dxgk.DeviceHandle);
    return TRUE;
}

static BOOLEAN IsNop(UINT64 address, UINT length, const VOID *data, UINT size)
{
    return !address && length == sizeof(UINT64) && size == sizeof(UINT64) &&
           data && *(const UNALIGNED UINT64 *)data == SELENE_TEST_NOP;
}

/* A failure from SubmitCommandToHwQueue can arrive too late for the
 * submitting process to see it. Reject bad private data before queuing. */
static NTSTATUS ValidateSubmitCommand(HANDLE handle, DXGKARG_VALIDATESUBMITCOMMAND *s)
{
    UNREFERENCED_PARAMETER(handle);
    if (s->HwQueueProgressFenceId == 1)
        LOG("Validate IRQL %u flags %u size %u umd %u length %u\n", KeGetCurrentIrql(), s->Flags.Value,
            s->PrivateDriverDataSize, s->UmdPrivateDataSize, s->CommandLength);
    if (!s->Flags.HardwareQueueSubmission || s->PrivateDriverDataSize < s->UmdPrivateDataSize ||
        !IsNop(s->Commands, s->CommandLength, s->pPrivateDriverData, s->UmdPrivateDataSize))
        return STATUS_INVALID_USER_BUFFER;
    return STATUS_SUCCESS;
}

/* The only legal command is a fixed NOP with consecutive IDs. The range
 * (completed, submitted] is therefore a complete FIFO representation.
 * Retain no pointer to a submission's private data. */
static NTSTATUS SubmitCommandToHwQueue(HANDLE handle, const DXGKARG_SUBMITCOMMANDTOHWQUEUE *s)
{
    adapter *a = handle;
    hw_queue *q = s->hHwQueue;
    if (s->Flags.Value || !s->HwQueueProgressFenceCpuVa ||
        !IsNop(s->DmaBufferVirtualAddress, s->DmaBufferSize, s->pDmaBufferPrivateData, s->DmaBufferPrivateDataSize))
        return STATUS_INVALID_PARAMETER;

    KIRQL old;
    KeAcquireSpinLock(&a->lock, &old);
    if (a->resetting || q->stalled || s->HwQueueProgressFenceId != q->submitted + 1 || !s->HwQueueProgressFenceId ||
        q->submitted - q->completed >= MAX_PENDING ||
        (q->fence && q->fence != s->HwQueueProgressFenceCpuVa)) {
        KeReleaseSpinLock(&a->lock, old);
        return STATUS_INVALID_PARAMETER;
    }
    BOOLEAN first = !q->submitted;
    if (q->submitted == q->completed) {
        q->fence = s->HwQueueProgressFenceCpuVa;
        InsertTailList(&a->pending, &q->link);
    }
    ++q->submitted;
    if (q->submitted - q->completed > q->peak) q->peak = q->submitted - q->completed;
    if (!a->armed) {
        LARGE_INTEGER delay = {.QuadPart = -10000}; /* 1 ms, allow multiple outstanding submissions */
        a->armed = TRUE;
        KeSetTimer(&a->timer, delay, &a->complete);
    }
    KeReleaseSpinLock(&a->lock, old);
    if (first) LOG("SubmitCommandToHwQueue IRQL %u\n", old);
    return STATUS_SUCCESS;
}

static VOID Complete(KDPC *dpc, PVOID context, PVOID arg1, PVOID arg2)
{
    UNREFERENCED_PARAMETER(dpc);
    UNREFERENCED_PARAMETER(arg1);
    UNREFERENCED_PARAMETER(arg2);
    adapter *a = context;
    BOOLEAN notify = FALSE;
    KeAcquireSpinLockAtDpcLevel(&a->lock);
    a->armed = FALSE;
    while (!a->resetting && !IsListEmpty(&a->pending)) {
        hw_queue *q = CONTAINING_RECORD(RemoveHeadList(&a->pending), hw_queue, link);
#ifdef SELENE_STALL_ONCE
        if (!a->injected) {
            a->injected = TRUE;
            q->stalled = TRUE;
            a->stuck = q;
            LOG("deliberately stalled at %llu\n", q->completed);
            continue;
        }
#endif
        /* Nothing to execute for a NOP. Publish each value in FIFO order
         * before the single coalesced interrupt. */
        while (q->completed < q->submitted)
            InterlockedExchange64(q->fence, ++q->completed);
        notify = TRUE;
    }
    KeReleaseSpinLockFromDpcLevel(&a->lock);
    if (notify) {
        a->completeIrql = KeGetCurrentIrql();
        BOOLEAN ok = FALSE;
        NTSTATUS status = a->dxgk.DxgkCbSynchronizeExecution(a->dxgk.DeviceHandle, Notify, a, 0, &ok);
        if (!NT_SUCCESS(status) || !ok) LOG("Notify failed %#x\n", status);
    }
}

/* The test engine uses the CPU performance counter for both timelines. */
static NTSTATUS CalibrateGpuClock(HANDLE a, UINT node, UINT engine, DXGKARG_CALIBRATEGPUCLOCK *clock)
{
    UNREFERENCED_PARAMETER(a);
    if (node || engine) return STATUS_INVALID_PARAMETER;
    LARGE_INTEGER frequency;
    clock->GpuClockCounter = clock->CpuClockCounter = KeQueryPerformanceCounter(&frequency).QuadPart;
    clock->GpuFrequency = frequency.QuadPart;
    clock->Flags.Value = 0;
    return STATUS_SUCCESS;
}

static NTSTATUS QueryDependentEngineGroup(HANDLE handle, DXGKARG_QUERYDEPENDENTENGINEGROUP *args)
{
    UNREFERENCED_PARAMETER(handle);
    LOG("QueryDependentEngineGroup %u\n", args->NodeOrdinal);
    args->DependentNodeOrdinalMask = 1;
    return STATUS_SUCCESS;
}

static NTSTATUS ResetHwEngine(HANDLE handle, DXGKARG_RESETHWENGINE *args)
{
    adapter *a = handle;
    LOG("ResetHwEngine %u IRQL %u\n", args->NodeOrdinal, KeGetCurrentIrql());
    KIRQL old;
    KeAcquireSpinLock(&a->lock, &old);
    a->resetting = TRUE;
    HANDLE guilty = a->stuck ? a->stuck->context->dxgkHandle : NULL;
    a->stuck = NULL;
    KeReleaseSpinLock(&a->lock, old);
    /* Only the deliberately wedged queue has lost its state. Invalidate
     * the OS context, leaving the unexecuted fence untouched. */
    if (!guilty) return STATUS_SUCCESS;
    DXGKARGCB_INVALIDATEHWCONTEXT invalid = {.hAdapter = a->dxgk.DeviceHandle, .hHwContext = guilty};
    NTSTATUS status = a->dxgk.DxgkCbInvalidateHwContext(&invalid);
    LOG("InvalidateHwContext %#x\n", status);
    return status;
}

static NTSTATUS ResumeHwEngine(HANDLE handle, DXGKARG_RESUMEHWENGINE *args)
{
    adapter *a = handle;
    UNREFERENCED_PARAMETER(args);
    KIRQL old;
    KeAcquireSpinLock(&a->lock, &old);
    a->resetting = FALSE;
    if (!a->armed && !IsListEmpty(&a->pending)) KeInsertQueueDpc(&a->complete, NULL, NULL);
    KeReleaseSpinLock(&a->lock, old);
    return STATUS_SUCCESS;
}

static NTSTATUS ResetFromTimeout(HANDLE handle)
{
    adapter *a = handle;
    LOG("ResetFromTimeout\n");
    KIRQL old;
    KeAcquireSpinLock(&a->lock, &old);
    a->resetting = TRUE;
    a->stuck = NULL;
    while (!IsListEmpty(&a->pending)) {
        hw_queue *q = CONTAINING_RECORD(RemoveHeadList(&a->pending), hw_queue, link);
        q->stalled = TRUE;
    }
    KeReleaseSpinLock(&a->lock, old);
    return STATUS_SUCCESS;
}

static NTSTATUS RestartFromTimeout(HANDLE handle)
{
    LOG("RestartFromTimeout\n");
    DXGKARG_RESUMEHWENGINE args = {0};
    return ResumeHwEngine(handle, &args);
}

/* Everything else logs its name and declines. All arguments arrive in
 * registers or caller-owned stack on x64, so one shape fits every callback. */
#define DECLINED(X) \
    X(DispatchIoRequest) X(QueryChildRelations) X(QueryChildStatus) X(QueryDeviceDescriptor) X(QueryInterface) \
    X(CreateAllocation) X(DestroyAllocation) X(DescribeAllocation) \
    X(GetStandardAllocationDriverData) X(OpenAllocation) X(CloseAllocation) X(Patch) X(SubmitCommand) X(PreemptCommand) \
    X(Escape) X(CollectDbgInfo) X(QueryCurrentFence) \
    X(Render) X(Present) X(QueryEngineStatus) \
    X(ResetEngine) X(CancelCommand) X(FormatHistoryBuffer) X(SubmitCommandVirtual) \
    X(ControlInterrupt)
#define X(name) static NTSTATUS No##name(VOID) { LOG(#name ": not implemented\n"); return STATUS_NOT_SUPPORTED; }
DECLINED(X)
#undef X

NTSTATUS DriverEntry(PDRIVER_OBJECT object, PUNICODE_STRING path)
{
    DRIVER_INITIALIZATION_DATA d = { .Version = DXGKDDI_INTERFACE_VERSION };
#define X(name) d.DxgkDdi##name = (void *)No##name;
    DECLINED(X)
#undef X
    d.DxgkDdiCalibrateGpuClock = CalibrateGpuClock;
    d.DxgkDdiResetFromTimeout = ResetFromTimeout;
    d.DxgkDdiRestartFromTimeout = RestartFromTimeout;
    d.DxgkDdiResetHwEngine = ResetHwEngine;
    d.DxgkDdiResumeHwEngine = ResumeHwEngine;
    d.DxgkDdiQueryDependentEngineGroup = QueryDependentEngineGroup;
    d.DxgkDdiAddDevice = AddDevice;
    d.DxgkDdiStartDevice = StartDevice;
    d.DxgkDdiStopDevice = StopDevice;
    d.DxgkDdiRemoveDevice = RemoveDevice;
    d.DxgkDdiResetDevice = ResetDevice;
    d.DxgkDdiUnload = Unload;
    d.DxgkDdiInterruptRoutine = InterruptRoutine;
    d.DxgkDdiDpcRoutine = DpcRoutine;
    d.DxgkDdiSetPowerState = SetPowerState;
    d.DxgkDdiSetStablePowerState = SetStablePowerState;
    d.DxgkDdiQueryAdapterInfo = QueryAdapterInfo;
    d.DxgkDdiGetNodeMetadata = GetNodeMetadata;
    d.DxgkDdiCreateProcess = CreateProcess;
    d.DxgkDdiDestroyProcess = DestroyProcess;
    d.DxgkDdiCreateDevice = CreateDevice;
    d.DxgkDdiDestroyDevice = DestroyDevice;
    d.DxgkDdiCreateContext = CreateContext;
    d.DxgkDdiDestroyContext = DestroyContext;
    d.DxgkDdiCreateHwQueue = CreateHwQueue;
    d.DxgkDdiDestroyHwQueue = DestroyHwQueue;
    d.DxgkDdiBuildPagingBuffer = BuildPagingBuffer;
    d.DxgkDdiGetRootPageTableSize = GetRootPageTableSize;
    d.DxgkDdiSetRootPageTable = SetRootPageTable;
    d.DxgkDdiValidateSubmitCommand = ValidateSubmitCommand;
    d.DxgkDdiSubmitCommandToHwQueue = SubmitCommandToHwQueue;
    NTSTATUS status = DxgkInitialize(object, path, &d);
    LOG("DxgkInitialize, interface %#x: %#x\n", d.Version, status);
    return status;
}
