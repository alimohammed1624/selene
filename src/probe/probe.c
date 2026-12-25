/* SPDX-License-Identifier: MIT
 * Transport probe: a test fixture, not the Selene display driver.
 * One handle, one Venus context, synchronous polled commands, no interrupts. */
#include <ntifs.h>
#include <initguid.h>
#include <wdmguid.h>
#include <wdf.h>
#include <stdarg.h>
#include <stdio.h>
#include "virtio_gpu.h"
#include "virtqueue.h"
#include "probe_ioctl.h"

/* Kernel debugger, plus QEMU's debug console port so a stuck start is visible. */
static void Log(const char *format, ...)
{
    char text[256];
    va_list args;
    va_start(args, format);
    _vsnprintf(text, sizeof text - 1, format, args);
    va_end(args);
    text[sizeof text - 1] = 0;
    DbgPrintEx(DPFLTR_IHVDRIVER_ID, DPFLTR_ERROR_LEVEL, "%s", text);
    for (const char *c = text; *c; c++) __asm__ volatile("outb %%al, %%dx" : : "d"((uint16_t)0xe9), "a"((uint8_t)*c));
}
#define LOG(...) Log("selene-probe: " __VA_ARGS__)

enum { QUEUE_SIZE = 64, MAX_BLOBS = 8, CTX_ID = 1 };
enum { DMA_QUEUE = 0, DMA_REQUEST = 8192, DMA_RESPONSE = 16384, DMA_SIZE = 20480 };
enum { ST_ACK = 1, ST_DRIVER = 2, ST_DRIVER_OK = 4, ST_FEATURES_OK = 8 };
/* Offsets in the virtio modern PCI common configuration. */
enum { C_DEV_SEL = 0, C_DEV_FEAT = 4, C_DRV_SEL = 8, C_DRV_FEAT = 12, C_MSIX = 16, C_STATUS = 20,
       C_Q_SEL = 22, C_Q_SIZE = 24, C_Q_MSIX = 26, C_Q_ENABLE = 28, C_Q_NOTIFY = 30,
       C_Q_DESC = 32, C_Q_AVAIL = 40, C_Q_USED = 48, C_LENGTH = 56 };
#define FEATURE(n) (1ull << (n))
#define REQUIRED (FEATURE(32) | FEATURE(SVG_F_VIRGL) | FEATURE(SVG_F_RESOURCE_BLOB) | FEATURE(SVG_F_CONTEXT_INIT))

typedef struct { uint8_t bar; uint64_t offset, length; } region;
typedef struct { uint32_t id, size; PMDL mdl; void *user; } blob;
typedef struct {
    WDFWAITLOCK lock;
    WDFDMAENABLER dma;
    WDFCOMMONBUFFER buffer;
    BUS_INTERFACE_STANDARD bus;
    volatile uint8_t *common, *notify, *config;
    size_t notify_size, config_size;
    PHYSICAL_ADDRESS aperture;
    uint8_t *mem; uint64_t mem_pa;
    volatile uint16_t *doorbell;
    virtqueue vq;
    probe_info info;
    bool ready, has_context;
    uint32_t next_id;
    PEPROCESS owner;
    blob blobs[MAX_BLOBS];
} device;
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(device, DeviceGet)

DRIVER_INITIALIZE DriverEntry;
static EVT_WDF_DRIVER_DEVICE_ADD EvtAdd;
static EVT_WDF_DEVICE_PREPARE_HARDWARE EvtPrepare;
static EVT_WDF_DEVICE_RELEASE_HARDWARE EvtRelease;
static EVT_WDF_IO_IN_CALLER_CONTEXT EvtIo;
static EVT_WDF_FILE_CLEANUP EvtCleanup;

static uint32_t rd32(volatile uint8_t *p) { return READ_REGISTER_ULONG((volatile ULONG *)p); }
static void wr32(volatile uint8_t *p, uint32_t v) { WRITE_REGISTER_ULONG((volatile ULONG *)p, v); }
static uint16_t rd16(volatile uint8_t *p) { return READ_REGISTER_USHORT((volatile USHORT *)p); }
static void wr16(volatile uint8_t *p, uint16_t v) { WRITE_REGISTER_USHORT((volatile USHORT *)p, v); }
static void wr64(volatile uint8_t *p, uint64_t v) { wr32(p, (uint32_t)v); wr32(p + 4, (uint32_t)(v >> 32)); }
static void sleep_us(int us) { LARGE_INTEGER t; t.QuadPart = -10ll * us; KeDelayExecutionThread(KernelMode, FALSE, &t); }

/* Send one command and wait for its reply. Caller holds the lock. After a
 * timeout the device may still own the buffer, so the session stays dead. */
static NTSTATUS Command(device *d, const void *cmd, size_t cmd_size, const void *data, size_t data_size,
                        void *resp, size_t resp_size, uint32_t expected)
{
    if (!d->ready) return STATUS_DEVICE_NOT_READY;
    if (cmd_size + data_size > DMA_RESPONSE - DMA_REQUEST || resp_size > DMA_SIZE - DMA_RESPONSE) return STATUS_INVALID_PARAMETER;
    uint8_t *out = d->mem + DMA_REQUEST, *in = d->mem + DMA_RESPONSE;
    RtlCopyMemory(out, cmd, cmd_size);
    if (data_size) RtlCopyMemory(out + cmd_size, data, data_size);
    RtlZeroMemory(in, resp_size);
    vq_segment seg[2] = { { d->mem_pa + DMA_REQUEST, (uint32_t)(cmd_size + data_size) },
                          { d->mem_pa + DMA_RESPONSE, (uint32_t)resp_size } };
    if (!vq_add(&d->vq, seg, 1, 1, d)) return STATUS_DEVICE_PROTOCOL_ERROR;
    if (vq_should_kick(&d->vq)) WRITE_REGISTER_USHORT(d->doorbell, 0);

    uint32_t written = 0;
    LARGE_INTEGER freq, start = KeQueryPerformanceCounter(&freq);
    for (unsigned spin = 0; !vq_pop(&d->vq, &written); spin++) {
        if (d->vq.broken || KeQueryPerformanceCounter(NULL).QuadPart - start.QuadPart > 2 * freq.QuadPart) {
            LOG("command %#x: no reply\n", ((const svg_hdr *)cmd)->type);
            d->ready = false;
            return STATUS_IO_TIMEOUT;
        }
        if (spin < 200) KeStallExecutionProcessor(5); else sleep_us(500);
    }
    uint32_t type = ((svg_hdr *)in)->type;
    if (type != expected || written < sizeof(svg_hdr) || written > resp_size) {
        LOG("command %#x: reply %#x, %u bytes\n", ((const svg_hdr *)cmd)->type, type, written);
        return STATUS_DEVICE_PROTOCOL_ERROR;
    }
    RtlCopyMemory(resp, in, resp_size);
    return STATUS_SUCCESS;
}

static NTSTATUS Simple(device *d, const void *cmd, size_t size)
{
    svg_hdr resp;
    return Command(d, cmd, size, NULL, 0, &resp, sizeof resp, SVG_RESP_OK_NODATA);
}
static NTSTATUS ResourceCommand(device *d, uint32_t type, uint32_t ctx, uint32_t id)
{
    svg_resource_cmd c = { .hdr = { .type = type, .ctx_id = ctx }, .resource_id = id };
    return Simple(d, &c, sizeof c);
}

static uint32_t Pci32(device *d, uint32_t offset)
{
    uint32_t v = 0;
    d->bus.GetBusData(d->bus.Context, PCI_WHICHSPACE_CONFIG, &v, offset, sizeof v);
    return v;
}

/* Collect the virtio capability regions, checking that each lies in its BAR. */
static NTSTATUS FindRegions(device *d, region *common, region *notify, uint32_t *multiplier, region *config, region *shm)
{
    uint8_t at = (uint8_t)(Pci32(d, 0x34) & 0xfc);
    for (int n = 0; at && n < 48; n++) {
        uint32_t w0 = Pci32(d, at), w1 = Pci32(d, at + 4u);
        if ((w0 & 0xff) == 0x09) {
            region r = { (uint8_t)w1, Pci32(d, at + 8u), Pci32(d, at + 12u) };
            switch (w0 >> 24) {
            case 1: if (!common->length) *common = r; break;
            case 2: if (!notify->length) { *notify = r; *multiplier = Pci32(d, at + 16u); } break;
            case 4: if (!config->length) *config = r; break;
            case 8:
                r.offset |= (uint64_t)Pci32(d, at + 16u) << 32;
                r.length |= (uint64_t)Pci32(d, at + 20u) << 32;
                if (((w1 >> 8) & 0xff) == SVG_SHM_HOST_VISIBLE) *shm = r;
                break;
            }
        }
        at = (uint8_t)((w0 >> 8) & 0xfc);
    }
    return common->length >= C_LENGTH && notify->length >= 2 && config->length >= sizeof(svg_config) && shm->length
        ? STATUS_SUCCESS : STATUS_DEVICE_CONFIGURATION_ERROR;
}

static NTSTATUS Translate(device *d, WDFCMRESLIST raw, WDFCMRESLIST translated, const region *r, PHYSICAL_ADDRESS *pa)
{
    if (r->bar > 5) return STATUS_DEVICE_CONFIGURATION_ERROR;
    uint32_t low = Pci32(d, 0x10 + 4u * r->bar);
    uint64_t base = low & ~0xfu;
    if ((low & 6) == 4 && r->bar < 5) base |= (uint64_t)Pci32(d, 0x14 + 4u * r->bar) << 32;
    for (ULONG i = 0; i < WdfCmResourceListGetCount(raw); i++) {
        PCM_PARTIAL_RESOURCE_DESCRIPTOR a = WdfCmResourceListGetDescriptor(raw, i), b = WdfCmResourceListGetDescriptor(translated, i);
        if (!b || (a->Type != CmResourceTypeMemory && a->Type != CmResourceTypeMemoryLarge)) continue;
        ULONGLONG raw_start, start, length;
        RtlCmDecodeMemIoResource(a, &raw_start);
        length = RtlCmDecodeMemIoResource(b, &start);
        if (raw_start != base) continue;
        if (r->offset > length || r->length > length - r->offset) return STATUS_DEVICE_CONFIGURATION_ERROR;
        pa->QuadPart = (LONGLONG)(start + r->offset);
        return STATUS_SUCCESS;
    }
    return STATUS_DEVICE_CONFIGURATION_ERROR;
}

static NTSTATUS StartDevice(device *d, uint32_t multiplier)
{
    volatile uint8_t *c = d->common;
    WRITE_REGISTER_UCHAR(c + C_STATUS, 0);
    for (int i = 0; READ_REGISTER_UCHAR(c + C_STATUS); i++) { if (i > 1000) return STATUS_IO_TIMEOUT; sleep_us(1000); }
    WRITE_REGISTER_UCHAR(c + C_STATUS, ST_ACK);
    WRITE_REGISTER_UCHAR(c + C_STATUS, ST_ACK | ST_DRIVER);
    wr32(c + C_DEV_SEL, 0); d->info.features = rd32(c + C_DEV_FEAT);
    wr32(c + C_DEV_SEL, 1); d->info.features |= (uint64_t)rd32(c + C_DEV_FEAT) << 32;
    if ((d->info.features & REQUIRED) != REQUIRED) { LOG("missing features: %#llx\n", d->info.features); return STATUS_NOT_SUPPORTED; }
    wr32(c + C_DRV_SEL, 0); wr32(c + C_DRV_FEAT, (uint32_t)REQUIRED);
    wr32(c + C_DRV_SEL, 1); wr32(c + C_DRV_FEAT, (uint32_t)(REQUIRED >> 32));
    WRITE_REGISTER_UCHAR(c + C_STATUS, ST_ACK | ST_DRIVER | ST_FEATURES_OK);
    if (!(READ_REGISTER_UCHAR(c + C_STATUS) & ST_FEATURES_OK)) return STATUS_NOT_SUPPORTED;

    wr16(c + C_MSIX, 0xffff);
    wr16(c + C_Q_SEL, 0);
    if (rd16(c + C_Q_SIZE) < QUEUE_SIZE || !vq_init(&d->vq, QUEUE_SIZE, d->mem + DMA_QUEUE, d->mem_pa + DMA_QUEUE)) return STATUS_DEVICE_CONFIGURATION_ERROR;
    d->vq.avail[0] = 1;                 /* no interrupts: we poll */
    size_t doorbell = (size_t)rd16(c + C_Q_NOTIFY) * multiplier;
    if (doorbell + 2 > d->notify_size) return STATUS_DEVICE_CONFIGURATION_ERROR;
    d->doorbell = (volatile uint16_t *)(d->notify + doorbell);
    wr16(c + C_Q_SIZE, QUEUE_SIZE);
    wr16(c + C_Q_MSIX, 0xffff);
    wr64(c + C_Q_DESC, d->vq.desc_pa); wr64(c + C_Q_AVAIL, d->vq.avail_pa); wr64(c + C_Q_USED, d->vq.used_pa);
    wr16(c + C_Q_ENABLE, 1);
    WRITE_REGISTER_UCHAR(c + C_STATUS, ST_ACK | ST_DRIVER | ST_FEATURES_OK | ST_DRIVER_OK);
    d->ready = true;
    LOG("driver ok, features %#llx\n", d->info.features);

    d->info.num_capsets = rd32(d->config + offsetof(svg_config, num_capsets));
    for (uint32_t i = 0; i < d->info.num_capsets && i < 32; i++) {
        svg_get_capset_info q = { .hdr.type = SVG_CMD_GET_CAPSET_INFO, .capset_index = i };
        svg_resp_capset_info r;
        NTSTATUS s = Command(d, &q, sizeof q, NULL, 0, &r, sizeof r, SVG_RESP_OK_CAPSET_INFO);
        if (!NT_SUCCESS(s)) return s;
        if (r.capset_id != SVG_CAPSET_VENUS || !r.max_size || r.max_size > sizeof d->info.capset) continue;
        svg_get_capset g = { .hdr.type = SVG_CMD_GET_CAPSET, .capset_id = SVG_CAPSET_VENUS, .version = r.max_version };
        struct { svg_hdr hdr; uint8_t data[160]; } caps;
        s = Command(d, &g, sizeof g, NULL, 0, &caps, sizeof(svg_hdr) + r.max_size, SVG_RESP_OK_CAPSET);
        if (!NT_SUCCESS(s)) return s;
        d->info.venus_version = r.max_version; d->info.venus_size = r.max_size;
        RtlCopyMemory(d->info.capset, caps.data, r.max_size);
        return STATUS_SUCCESS;
    }
    LOG("no Venus capset\n");
    return STATUS_NOT_SUPPORTED;
}

static void StopDevice(device *d)
{
    d->ready = false;
    if (d->common) {
        WRITE_REGISTER_UCHAR(d->common + C_STATUS, 0);
        for (int i = 0; READ_REGISTER_UCHAR(d->common + C_STATUS) && i < 1000; i++) sleep_us(1000);
        MmUnmapIoSpace((void *)d->common, C_LENGTH); d->common = NULL;
    }
    if (d->notify) { MmUnmapIoSpace((void *)d->notify, d->notify_size); d->notify = NULL; }
    if (d->config) { MmUnmapIoSpace((void *)d->config, d->config_size); d->config = NULL; }
    if (d->buffer) { WdfObjectDelete(d->buffer); d->buffer = NULL; }
    if (d->bus.InterfaceDereference) { d->bus.InterfaceDereference(d->bus.Context); d->bus.InterfaceDereference = NULL; }
}

static NTSTATUS EvtPrepare(WDFDEVICE dev, WDFCMRESLIST raw, WDFCMRESLIST translated)
{
    device *d = DeviceGet(dev);
    region common = { 0 }, notify = { 0 }, config = { 0 }, shm = { 0 };
    uint32_t multiplier = 0;
    PHYSICAL_ADDRESS pa;
    LOG("prepare hardware\n");
    NTSTATUS s = WdfFdoQueryForInterface(dev, &GUID_BUS_INTERFACE_STANDARD, (PINTERFACE)&d->bus, sizeof d->bus, 1, NULL);
    if (!NT_SUCCESS(s)) { d->bus.InterfaceDereference = NULL; return s; }
    LOG("bus interface ready\n");
    if (!NT_SUCCESS(s = FindRegions(d, &common, &notify, &multiplier, &config, &shm))) goto fail;
    /* Memory decode and bus mastering on, legacy interrupt off. */
    uint16_t command = (uint16_t)Pci32(d, 4) | 0x0406;
    d->bus.SetBusData(d->bus.Context, PCI_WHICHSPACE_CONFIG, &command, 4, sizeof command);

    d->notify_size = (size_t)notify.length; d->config_size = (size_t)config.length;
    if (!NT_SUCCESS(s = Translate(d, raw, translated, &common, &pa))) goto fail;
    d->common = MmMapIoSpaceEx(pa, C_LENGTH, PAGE_READWRITE | PAGE_NOCACHE);
    if (!NT_SUCCESS(s = Translate(d, raw, translated, &notify, &pa))) goto fail;
    d->notify = MmMapIoSpaceEx(pa, d->notify_size, PAGE_READWRITE | PAGE_NOCACHE);
    if (!NT_SUCCESS(s = Translate(d, raw, translated, &config, &pa))) goto fail;
    d->config = MmMapIoSpaceEx(pa, d->config_size, PAGE_READWRITE | PAGE_NOCACHE);
    if (!NT_SUCCESS(s = Translate(d, raw, translated, &shm, &d->aperture))) goto fail;
    d->info.aperture_size = shm.length;
    s = STATUS_INSUFFICIENT_RESOURCES;
    if (!d->common || !d->notify || !d->config) goto fail;
    if (!NT_SUCCESS(s = WdfCommonBufferCreate(d->dma, DMA_SIZE, WDF_NO_OBJECT_ATTRIBUTES, &d->buffer))) goto fail;
    d->mem = WdfCommonBufferGetAlignedVirtualAddress(d->buffer);
    d->mem_pa = (uint64_t)WdfCommonBufferGetAlignedLogicalAddress(d->buffer).QuadPart;
    LOG("mapped; common buffer at %#llx, aperture at %#llx\n", d->mem_pa, d->aperture.QuadPart);
    if (!NT_SUCCESS(s = StartDevice(d, multiplier))) goto fail;
    LOG("ready, aperture %llu MiB\n", shm.length >> 20);
    return STATUS_SUCCESS;
fail:
    LOG("start failed: %#x\n", s);
    StopDevice(d);
    return s;
}

static NTSTATUS EvtRelease(WDFDEVICE dev, WDFCMRESLIST translated)
{
    UNREFERENCED_PARAMETER(translated);
    StopDevice(DeviceGet(dev));
    return STATUS_SUCCESS;
}

static NTSTATUS CreateContext(device *d)
{
    if (d->has_context) return STATUS_INVALID_DEVICE_STATE;
    svg_ctx_create c = { .hdr = { .type = SVG_CMD_CTX_CREATE, .ctx_id = CTX_ID }, .name_len = 12,
                         .context_init = SVG_CAPSET_VENUS, .name = "selene-probe" };
    NTSTATUS s = Simple(d, &c, sizeof c);
    if (NT_SUCCESS(s)) {
        d->has_context = true;
        d->owner = PsGetCurrentProcess();
        ObReferenceObject(d->owner);
    }
    return s;
}

/* Runs in the owning process. */
static void DestroyBlob(device *d, unsigned slot)
{
    blob *b = &d->blobs[slot];
    if (b->user) MmUnmapLockedPages(b->user, b->mdl);
    if (b->mdl) IoFreeMdl(b->mdl);
    if (b->id) {
        ResourceCommand(d, SVG_CMD_RESOURCE_UNMAP_BLOB, 0, b->id);
        ResourceCommand(d, SVG_CMD_RESOURCE_UNREF, 0, b->id);
    }
    RtlZeroMemory(b, sizeof *b);
}

static NTSTATUS CreateBlob(device *d, uint32_t size, probe_blob *out)
{
    unsigned slot = 0;
    size = (size + 0xfffu) & ~0xfffu;
    if (!d->has_context || PsGetCurrentProcess() != d->owner) return STATUS_INVALID_DEVICE_STATE;
    if (!size || size > PROBE_MAX_BLOB) return STATUS_INVALID_PARAMETER;
    while (slot < MAX_BLOBS && d->blobs[slot].id) slot++;
    uint64_t offset = (uint64_t)slot * PROBE_MAX_BLOB;
    if (slot == MAX_BLOBS || offset + size > d->info.aperture_size) return STATUS_INSUFFICIENT_RESOURCES;

    blob *b = &d->blobs[slot];
    uint32_t id = ++d->next_id;
    svg_create_blob c = { .hdr = { .type = SVG_CMD_RESOURCE_CREATE_BLOB, .ctx_id = CTX_ID }, .resource_id = id,
                          .blob_mem = SVG_BLOB_MEM_HOST3D, .blob_flags = SVG_BLOB_MAPPABLE, .size = size };
    NTSTATUS s = Simple(d, &c, sizeof c);
    if (!NT_SUCCESS(s)) return s;
    b->id = id; b->size = size;
    if (!NT_SUCCESS(s = ResourceCommand(d, SVG_CMD_CTX_ATTACH_RESOURCE, CTX_ID, id))) goto fail;

    svg_map_blob m = { .hdr.type = SVG_CMD_RESOURCE_MAP_BLOB, .resource_id = id, .offset = offset };
    svg_resp_map_info r;
    if (!NT_SUCCESS(s = Command(d, &m, sizeof m, NULL, 0, &r, sizeof r, SVG_RESP_OK_MAP_INFO))) goto fail;
    MEMORY_CACHING_TYPE cache;
    switch (r.map_info & SVG_MAP_CACHE_MASK) {
    case SVG_MAP_CACHED: cache = MmCached; break;
    case SVG_MAP_WC: cache = MmWriteCombined; break;
    case SVG_MAP_UNCACHED: cache = MmNonCached; break;
    default: s = STATUS_NOT_SUPPORTED; goto fail;
    }
    MM_PHYSICAL_ADDRESS_LIST range = { .PhysicalAddress.QuadPart = d->aperture.QuadPart + (LONGLONG)offset, .NumberOfBytes = size };
    if (!NT_SUCCESS(s = MmAllocateMdlForIoSpace(&range, 1, &b->mdl))) { b->mdl = NULL; goto fail; }
    __try {
        b->user = MmMapLockedPagesSpecifyCache(b->mdl, UserMode, cache, NULL, FALSE, NormalPagePriority | MdlMappingNoExecute);
    } __except (EXCEPTION_EXECUTE_HANDLER) { b->user = NULL; }
    if (!b->user) { s = STATUS_INSUFFICIENT_RESOURCES; goto fail; }
    out->address = (uint64_t)b->user; out->resource_id = id; out->map_info = r.map_info;
    return STATUS_SUCCESS;
fail:
    DestroyBlob(d, slot);
    return s;
}

static VOID EvtCleanup(WDFFILEOBJECT file)
{
    device *d = DeviceGet(WdfFileObjectGetDevice(file));
    WdfWaitLockAcquire(d->lock, NULL);
    if (d->has_context) {
        KAPC_STATE apc;
        bool attach = PsGetCurrentProcess() != d->owner;
        if (attach) KeStackAttachProcess(d->owner, &apc);
        /* The context goes first: that stops the host's ring thread. */
        svg_hdr c = { .type = SVG_CMD_CTX_DESTROY, .ctx_id = CTX_ID };
        Simple(d, &c, sizeof c);
        for (unsigned i = 0; i < MAX_BLOBS; i++) DestroyBlob(d, i);
        if (attach) KeUnstackDetachProcess(&apc);
        ObDereferenceObject(d->owner);
        d->owner = NULL; d->has_context = false;
    }
    WdfWaitLockRelease(d->lock);
}

/* Runs in the caller's process, which user-mode mapping requires. */
static VOID EvtIo(WDFDEVICE dev, WDFREQUEST request)
{
    device *d = DeviceGet(dev);
    WDF_REQUEST_PARAMETERS p;
    WDF_REQUEST_PARAMETERS_INIT(&p);
    WdfRequestGetParameters(request, &p);
    if (p.Type != WdfRequestTypeDeviceControl) { WdfRequestComplete(request, STATUS_INVALID_DEVICE_REQUEST); return; }

    void *in = NULL, *out = NULL; size_t in_size = 0; ULONG_PTR done = 0;
    NTSTATUS s;
    WdfWaitLockAcquire(d->lock, NULL);
    switch (p.Parameters.DeviceIoControl.IoControlCode) {
    case IOCTL_PROBE_INFO:
        s = WdfRequestRetrieveOutputBuffer(request, sizeof(probe_info), &out, NULL);
        if (NT_SUCCESS(s)) { RtlCopyMemory(out, &d->info, done = sizeof(probe_info)); }
        break;
    case IOCTL_PROBE_CONTEXT:
        s = CreateContext(d);
        break;
    case IOCTL_PROBE_BLOB: {
        probe_blob result;
        s = WdfRequestRetrieveInputBuffer(request, sizeof(uint32_t), &in, NULL);
        if (NT_SUCCESS(s)) s = WdfRequestRetrieveOutputBuffer(request, sizeof result, &out, NULL);
        if (NT_SUCCESS(s)) s = CreateBlob(d, *(uint32_t *)in, &result);
        if (NT_SUCCESS(s)) RtlCopyMemory(out, &result, done = sizeof result);
        break;
    }
    case IOCTL_PROBE_SUBMIT:
        s = WdfRequestRetrieveInputBuffer(request, 4, &in, &in_size);
        if (NT_SUCCESS(s) && (!d->has_context || in_size > PROBE_MAX_SUBMIT || (in_size & 3))) s = STATUS_INVALID_PARAMETER;
        if (NT_SUCCESS(s)) {
            svg_submit_3d c = { .hdr = { .type = SVG_CMD_SUBMIT_3D, .ctx_id = CTX_ID }, .size = (uint32_t)in_size };
            svg_hdr r;
            s = Command(d, &c, sizeof c, in, in_size, &r, sizeof r, SVG_RESP_OK_NODATA);
        }
        break;
    default: s = STATUS_INVALID_DEVICE_REQUEST;
    }
    WdfWaitLockRelease(d->lock);
    WdfRequestCompleteWithInformation(request, s, done);
}

static NTSTATUS EvtAdd(WDFDRIVER driver, PWDFDEVICE_INIT init)
{
    UNREFERENCED_PARAMETER(driver);
    LOG("add device\n");
    DECLARE_CONST_UNICODE_STRING(admins_only, L"D:P(A;;GA;;;SY)(A;;GA;;;BA)");
    WDF_PNPPOWER_EVENT_CALLBACKS pnp; WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnp);
    pnp.EvtDevicePrepareHardware = EvtPrepare; pnp.EvtDeviceReleaseHardware = EvtRelease;
    WdfDeviceInitSetPnpPowerEventCallbacks(init, &pnp);
    WDF_FILEOBJECT_CONFIG files; WDF_FILEOBJECT_CONFIG_INIT(&files, NULL, NULL, EvtCleanup);
    WdfDeviceInitSetFileObjectConfig(init, &files, WDF_NO_OBJECT_ATTRIBUTES);
    WdfDeviceInitSetIoInCallerContextCallback(init, EvtIo);
    WdfDeviceInitSetExclusive(init, TRUE);
    WdfDeviceInitSetCharacteristics(init, FILE_AUTOGENERATED_DEVICE_NAME, TRUE); /* an SDDL needs a name */
    NTSTATUS s = WdfDeviceInitAssignSDDLString(init, &admins_only);
    if (!NT_SUCCESS(s)) return s;

    WDF_OBJECT_ATTRIBUTES attr; WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attr, device);
    WDFDEVICE dev;
    if (!NT_SUCCESS(s = WdfDeviceCreate(&init, &attr, &dev))) { LOG("device create: %#x\n", s); return s; }
    device *d = DeviceGet(dev);
    WDF_OBJECT_ATTRIBUTES_INIT(&attr); attr.ParentObject = dev;
    if (!NT_SUCCESS(s = WdfWaitLockCreate(&attr, &d->lock))) return s;
    WdfDeviceSetAlignmentRequirement(dev, 0xfff);
    WDF_DMA_ENABLER_CONFIG dma; WDF_DMA_ENABLER_CONFIG_INIT(&dma, WdfDmaProfileScatterGather64, DMA_SIZE);
    if (!NT_SUCCESS(s = WdfDmaEnablerCreate(dev, &dma, WDF_NO_OBJECT_ATTRIBUTES, &d->dma))) return s;
    s = WdfDeviceCreateDeviceInterface(dev, &GUID_SELENE_PROBE, NULL);
    LOG("device added: %#x\n", s);
    return s;
}

NTSTATUS DriverEntry(PDRIVER_OBJECT object, PUNICODE_STRING path)
{
    LOG("driver entry\n");
    WDF_DRIVER_CONFIG config; WDF_DRIVER_CONFIG_INIT(&config, EvtAdd);
    return WdfDriverCreate(object, path, WDF_NO_OBJECT_ATTRIBUTES, &config, WDF_NO_HANDLE);
}
