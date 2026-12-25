/* SPDX-License-Identifier: MIT
 * Selene display miniport, stage 1: a render-only WDDM adapter that starts,
 * reports capabilities and logs every request. It does no GPU work yet. */
#include <ntddk.h>
#include <stdarg.h>
#include <stdio.h>
#include <dispmprt.h>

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

typedef struct {
    PDEVICE_OBJECT pdo;
    DXGKRNL_INTERFACE dxgk;
} adapter;

static NTSTATUS AddDevice(CONST PDEVICE_OBJECT pdo, PVOID *context)
{
    adapter *a = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof *a, 'eleS');
    LOG("AddDevice\n");
    if (!a) return STATUS_INSUFFICIENT_RESOURCES;
    a->pdo = pdo;
    *context = a;
    return STATUS_SUCCESS;
}
static NTSTATUS StartDevice(CONST PVOID context, PDXGK_START_INFO info, PDXGKRNL_INTERFACE dxgk, PULONG sources, PULONG children)
{
    adapter *a = context;
    a->dxgk = *dxgk;
    *sources = 0;                       /* render only: no display outputs */
    *children = 0;
    LOG("StartDevice: Windows interface version %#x, size %u\n", dxgk->Version, dxgk->Size);
    UNREFERENCED_PARAMETER(info);
    return STATUS_SUCCESS;
}
static NTSTATUS StopDevice(CONST PVOID context) { UNREFERENCED_PARAMETER(context); LOG("StopDevice\n"); return STATUS_SUCCESS; }
static NTSTATUS RemoveDevice(CONST PVOID context) { LOG("RemoveDevice\n"); ExFreePool(context); return STATUS_SUCCESS; }
static VOID ResetDevice(CONST PVOID context) { UNREFERENCED_PARAMETER(context); }
static VOID Unload(VOID) { LOG("Unload\n"); }
static BOOLEAN InterruptRoutine(CONST PVOID context, ULONG message) { UNREFERENCED_PARAMETER(context); UNREFERENCED_PARAMETER(message); return FALSE; }
static VOID DpcRoutine(CONST PVOID context) { adapter *a = context; a->dxgk.DxgkCbNotifyDpc(a->dxgk.DeviceHandle); }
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
    return STATUS_SUCCESS;
}

/* No clock or power controls on this virtual device. */
static VOID SetStablePowerState(CONST HANDLE context, CONST DXGKARG_SETSTABLEPOWERSTATE *args)
{
    UNREFERENCED_PARAMETER(context);
    LOG("SetStablePowerState: %d\n", args->Enabled);
}

/* Only the system objects needed by the scheduler at startup. Give each
 * a distinct KMD handle and retain the OS handle for callbacks. */
typedef struct {
    HANDLE dxgkHandle;
} kmd_object;

static NTSTATUS CreateObject(HANDLE dxgkHandle, HANDLE *out)
{
    kmd_object *o = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof *o, 'eleS');
    if (!o) return STATUS_INSUFFICIENT_RESOURCES;
    o->dxgkHandle = dxgkHandle;
    *out = o;
    return STATUS_SUCCESS;
}

static NTSTATUS CreateProcess(CONST HANDLE context, DXGKARG_CREATEPROCESS *args)
{
    UNREFERENCED_PARAMETER(context);
    LOG("CreateProcess: flags %#x\n", args->Flags.Value);
    if (!args->Flags.SystemProcess) return STATUS_NOT_SUPPORTED;
    return CreateObject(args->hDxgkProcess, &args->hKmdProcess);
}

static NTSTATUS DestroyProcess(CONST HANDLE context, CONST HANDLE p)
{
    UNREFERENCED_PARAMETER(context);
    LOG("DestroyProcess\n");
    ExFreePool(p);
    return STATUS_SUCCESS;
}

static NTSTATUS CreateDevice(CONST HANDLE context, DXGKARG_CREATEDEVICE *args)
{
    UNREFERENCED_PARAMETER(context);
    LOG("CreateDevice: flags %#x\n", args->Flags.Value);
    if (!args->Flags.SystemDevice) return STATUS_NOT_SUPPORTED;
    return CreateObject(args->hDevice, &args->hDevice);
}

static NTSTATUS DestroyDevice(CONST HANDLE device)
{
    LOG("DestroyDevice\n");
    ExFreePool(device);
    return STATUS_SUCCESS;
}

static NTSTATUS CreateContext(CONST HANDLE device, DXGKARG_CREATECONTEXT *args)
{
    UNREFERENCED_PARAMETER(device);
    LOG("CreateContext: node %u, flags %#x\n", args->NodeOrdinal, args->Flags.Value);
    if (!args->Flags.SystemContext) return STATUS_NOT_SUPPORTED;
    if (args->NodeOrdinal != 0) return STATUS_INVALID_PARAMETER;
    RtlZeroMemory(&args->ContextInfo, sizeof args->ContextInfo);
    args->ContextInfo.DmaBufferSize = PAGING_BUFFER;
    args->ContextInfo.DmaBufferSegmentSet = 1;
    args->ContextInfo.AllocationListSize = DXGK_ALLOCATION_LIST_SIZE_GDICONTEXT;
    args->ContextInfo.PatchLocationListSize = 256;
    return CreateObject(args->hContext, &args->hContext);
}

static NTSTATUS DestroyContext(CONST HANDLE context)
{
    LOG("DestroyContext\n");
    ExFreePool(context);
    return STATUS_SUCCESS;
}

/* Everything else logs its name and declines. All arguments arrive in
 * registers or caller-owned stack on x64, so one shape fits every callback. */
#define DECLINED(X) \
    X(DispatchIoRequest) X(QueryChildRelations) X(QueryChildStatus) X(QueryDeviceDescriptor) X(QueryInterface) \
    X(CreateAllocation) X(DestroyAllocation) X(DescribeAllocation) \
    X(GetStandardAllocationDriverData) X(OpenAllocation) X(CloseAllocation) X(Patch) X(SubmitCommand) X(PreemptCommand) \
    X(BuildPagingBuffer) X(ResetFromTimeout) X(RestartFromTimeout) X(Escape) X(CollectDbgInfo) X(QueryCurrentFence) \
    X(Render) X(Present) X(QueryDependentEngineGroup) X(QueryEngineStatus) \
    X(ResetEngine) X(CancelCommand) X(CalibrateGpuClock) X(FormatHistoryBuffer) X(SubmitCommandVirtual) \
    X(SetRootPageTable) X(GetRootPageTableSize) X(ControlInterrupt)
#define X(name) static NTSTATUS No##name(VOID) { LOG(#name ": not implemented\n"); return STATUS_NOT_SUPPORTED; }
DECLINED(X)
#undef X

NTSTATUS DriverEntry(PDRIVER_OBJECT object, PUNICODE_STRING path)
{
    DRIVER_INITIALIZATION_DATA d = { .Version = DXGKDDI_INTERFACE_VERSION };
#define X(name) d.DxgkDdi##name = (void *)No##name;
    DECLINED(X)
#undef X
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
    NTSTATUS status = DxgkInitialize(object, path, &d);
    LOG("DxgkInitialize, interface %#x: %#x\n", d.Version, status);
    return status;
}
