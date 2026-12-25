// SPDX-License-Identifier: MIT
//! What the adapter tells Windows about itself. `docs/design.md` records which
//! answers Windows insists on.
use crate::adapter::Adapter;
use crate::ddk::*;
use crate::log::{Status, log};
use selene_core::queue::MAX_PENDING;
use selene_core::wddm::{ABI_VERSION, ADAPTER_INFO_TAG, AdapterInfo, CAPSET_MASK_VENUS, NodeRange};
use selene_core::wire::Wire;

const VA_BITS: u32 = 39;
const VA_LEVELS: u32 = 3;
pub const PAGING_BUFFER: u32 = 64 * 1024;
const SEGMENT_SIZE: u64 = 1 << 30;

fn driver_caps() -> DXGK_DRIVERCAPS {
    let mut caps = DXGK_DRIVERCAPS {
        HighestAcceptableAddress: LARGE_INTEGER { QuadPart: -1 },
        WDDMVersion: DXGKDDI_WDDMv2_9,
        SupportNonVGA: TRUE,
        SupportPerEngineTDR: TRUE,
        ..Default::default()
    };
    // SAFETY: each union pairs these bits with one integer of the same size.
    unsafe {
        // Required by Dxgkrnl for WDDM 2.x even with zero VidPN sources.
        caps.FlipCaps.__bindgen_anon_1.__bindgen_anon_1.set_FlipOnVSyncMmIo(1);
        let scheduling = &mut caps.SchedulingCaps.__bindgen_anon_1.__bindgen_anon_1;
        scheduling.set_MultiEngineAware(1);
        scheduling.set_PreemptionAware(1);
        scheduling.set_CancelCommandAware(1);
        let memory = &mut caps.MemoryManagementCaps.__bindgen_anon_1.__bindgen_anon_1;
        memory.set_VirtualAddressingSupported(1);
        memory.set_GpuMmuSupported(1);
    }
    caps.GpuEngineTopology.NbAsymetricProcessingNodes = 1;
    caps.PreemptionCaps.GraphicsPreemptionGranularity = D3DKMDT_GRAPHICS_PREEMPTION_DMA_BUFFER_BOUNDARY;
    caps.PreemptionCaps.ComputePreemptionGranularity = D3DKMDT_COMPUTE_PREEMPTION_DMA_BUFFER_BOUNDARY;
    caps
}

fn physical_adapter_caps(adapter: &Adapter) -> DXGK_PHYSICALADAPTERCAPS {
    let mut caps = DXGK_PHYSICALADAPTERCAPS {
        NumExecutionNodes: 1,
        DxgkPhysicalAdapterHandle: adapter.windows().DeviceHandle,
        ..Default::default()
    };
    // SAFETY: as in driver_caps.
    unsafe { caps.Flags.__bindgen_anon_1.__bindgen_anon_1.set_GpuMmuSupported(1) };
    caps
}

fn gpu_mmu_caps() -> DXGK_GPUMMUCAPS {
    let mut caps = DXGK_GPUMMUCAPS {
        PageTableUpdateMode: DXGK_PAGETABLEUPDATE_CPU_VIRTUAL,
        VirtualAddressBitCount: VA_BITS,
        PageTableLevelCount: VA_LEVELS,
        ..Default::default()
    };
    // SAFETY: as in driver_caps.
    let flags = unsafe { &mut caps.__bindgen_anon_1.__bindgen_anon_1 };
    flags.set_ReadOnlyMemorySupported(1);
    flags.set_ZeroInPteSupported(1);
    flags.set_CacheCoherentMemorySupported(1);
    caps
}

fn segment() -> DXGK_SEGMENTDESCRIPTOR4 {
    let mut segment = DXGK_SEGMENTDESCRIPTOR4 {
        BaseAddress: LARGE_INTEGER { QuadPart: PAGE_SIZE.into() },
        Size: SEGMENT_SIZE,
        CommitLimit: SEGMENT_SIZE,
        ..Default::default()
    };
    // SAFETY: as in driver_caps.
    let flags = unsafe { &mut segment.Flags.__bindgen_anon_1.__bindgen_anon_1 };
    flags.set_Aperture(1);
    flags.set_CpuVisible(1);
    flags.set_CacheCoherent(1);
    segment
}

/// What Mesa asks before anything else.
///
/// # Safety
/// As for `query`.
unsafe fn adapter_info(q: &DXGKARG_QUERYADAPTERINFO) -> NTSTATUS {
    let info = AdapterInfo {
        tag: ADAPTER_INFO_TAG,
        abi_version: ABI_VERSION,
        struct_size: AdapterInfo::SIZE as u32,
        // The adapter does not start without Venus.
        capset_mask: CAPSET_MASK_VENUS,
        graphics: NodeRange { start: 0, count: 1 },
        reserved: [0; 4],
    };
    // SAFETY: the caller's promise is ours.
    unsafe { reply(q, info) }
}

/// Windows asks twice: first for the count, then with room for that many.
///
/// # Safety
/// As for `query`.
unsafe fn segments(q: &DXGKARG_QUERYADAPTERINFO) -> NTSTATUS {
    if (q.OutputDataSize as usize) < size_of::<DXGK_QUERYSEGMENTOUT4>() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    // SAFETY: just checked that the buffer holds this structure. Windows fills
    // in the pointer before calling.
    let descriptors = unsafe { (*q.pOutputData.cast::<DXGK_QUERYSEGMENTOUT4>()).pSegmentDescriptor };
    if !descriptors.is_null() {
        // SAFETY: a non-null pointer has room for the one segment we reported.
        unsafe { descriptors.cast::<DXGK_SEGMENTDESCRIPTOR4>().write_unaligned(segment()) };
    }
    let out = DXGK_QUERYSEGMENTOUT4 {
        NbSegment: 1,
        pSegmentDescriptor: descriptors,
        PagingBufferSize: PAGING_BUFFER,
        SegmentDescriptorStride: size_of::<DXGK_SEGMENTDESCRIPTOR4>() as SIZE_T,
        ..Default::default()
    };
    // SAFETY: the caller's promise is ours.
    unsafe { reply(q, out) }
}

/// # Safety
/// As for `query`.
unsafe fn reply<T>(q: &DXGKARG_QUERYADAPTERINFO, value: T) -> NTSTATUS {
    if (q.OutputDataSize as usize) < size_of::<T>() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    // SAFETY: the buffer has OutputDataSize writable bytes.
    unsafe { q.pOutputData.cast::<T>().write_unaligned(value) };
    STATUS_SUCCESS
}

/// # Safety
/// `q.pOutputData` must have `q.OutputDataSize` writable bytes, laid out as
/// Windows documents for `q.Type`.
pub unsafe fn query(adapter: &Adapter, q: &DXGKARG_QUERYADAPTERINFO) -> NTSTATUS {
    // SAFETY: the caller's promise is the one both helpers need.
    let status = unsafe {
        match q.Type {
            DXGKQAITYPE_UMDRIVERPRIVATE => adapter_info(q),
            DXGKQAITYPE_DRIVERCAPS => reply(q, driver_caps()),
            DXGKQAITYPE_WDDMDEVICECAPS => reply(q, DXGK_WDDMDEVICECAPS { WDDMVersion: DXGKDDI_WDDMv2_9 }),
            DXGKQAITYPE_PHYSICALADAPTERCAPS => reply(q, physical_adapter_caps(adapter)),
            DXGKQAITYPE_GPUMMUCAPS => reply(q, gpu_mmu_caps()),
            DXGKQAITYPE_PAGETABLELEVELDESC => reply(
                q,
                DXGK_PAGE_TABLE_LEVEL_DESC {
                    PageTableIndexBitCount: 9,
                    PageTableSegmentId: 1,
                    PagingProcessPageTableSegmentId: 1,
                    PageTableSizeInBytes: PAGE_SIZE,
                    ..Default::default()
                },
            ),
            DXGKQAITYPE_QUERYSEGMENT4 => segments(q),
            DXGKQAITYPE_PHYSICAL_MEMORY_CAPS => {
                reply(q, DXGK_PHYSICAL_MEMORY_CAPS { HighestVisibleAddress: LARGE_INTEGER { QuadPart: -1 } })
            }
            DXGKQAITYPE_NUMPOWERCOMPONENTS => reply(q, 0u32),
            _ => STATUS_INVALID_PARAMETER,
        }
    };
    // Windows polls these two.
    if q.Type != DXGKQAITYPE_NODEPERFDATA && q.Type != DXGKQAITYPE_ADAPTERPERFDATA {
        let (kind, input, output) = (q.Type, q.InputDataSize, q.OutputDataSize);
        log!("QueryAdapterInfo type {kind} (in {input}, out {output} bytes): {}", Status(status));
    }
    status
}

pub fn node_metadata() -> DXGKARG_GETNODEMETADATA {
    let mut node =
        DXGKARG_GETNODEMETADATA { EngineType: DXGK_ENGINE_TYPE_3D, GpuMmuSupported: TRUE, ..Default::default() };
    // SAFETY: as in driver_caps.
    let flags = unsafe { &mut node.Flags.__bindgen_anon_1.__bindgen_anon_1 };
    flags.set_ContextSchedulingSupported(1);
    flags.set_RingBufferFenceRelease(1);
    flags.set_MaxInFlightHwQueueBuffers(MAX_PENDING);
    node
}
