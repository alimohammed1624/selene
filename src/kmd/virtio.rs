// SPDX-License-Identifier: MIT
//! The virtio PCI device: finding its registers, starting and resetting it.
use crate::ddk::*;
use crate::host::Request;
use crate::log::{Status, log};
use crate::os::{PoolBox, Registers};
use crate::transport::{self, NO_VECTOR, Place, Transport, memory_length};
use core::ptr::NonNull;
use selene_core::pci::{self, CONFIG_SIZE};
use selene_core::virtio_gpu::{F_CONTEXT_INIT, F_RESOURCE_BLOB, F_VIRGL};

const REQUIRED: u64 = 1 << F_VIRGL | 1 << F_RESOURCE_BLOB | 1 << F_CONTEXT_INIT;
/// The most descriptors to use, if the device offers that many.
const QUEUE_SIZE: u16 = 256;
/// Offset of `num_capsets` in the device configuration.
const NUM_CAPSETS: usize = 12;

/// The mapped device, from StartDevice to StopDevice.
pub struct Hardware {
    transport: Transport,
    interrupt_status: Registers,
    config: Registers,
    /// True for MSI-X, false for a shared interrupt line.
    messages: bool,
    /// Physical address and length of the memory the host maps blobs into.
    pub aperture: (u64, u64),
}

/// The control queue.
pub type Ring = transport::Ring<PoolBox<Request>>;

impl Hardware {
    /// Only for StartDevice, whose `windows` gives access to the device.
    pub fn find(windows: &DXGKRNL_INTERFACE) -> Result<Self, NTSTATUS> {
        const BROKEN: NTSTATUS = STATUS_DEVICE_CONFIGURATION_ERROR;
        let (Some(read_space), Some(information)) = (windows.DxgkCbReadDeviceSpace, windows.DxgkCbGetDeviceInformation)
        else {
            return Err(STATUS_NOT_SUPPORTED);
        };
        let mut config = [0u8; CONFIG_SIZE];
        let mut read = 0;
        let mut device = DXGK_DEVICE_INFO::default();
        // SAFETY: both write to locals of the size given, at PASSIVE_LEVEL.
        let (a, b) = unsafe {
            let config: PVOID = config.as_mut_ptr().cast();
            (
                read_space(windows.DeviceHandle, PCI_WHICHSPACE_CONFIG, config, 0, CONFIG_SIZE as u32, &mut read),
                information(windows.DeviceHandle, &mut device),
            )
        };
        if a < 0 || b < 0 || read as usize != CONFIG_SIZE {
            log!("device information: {} {}, {read} bytes", Status(a), Status(b));
            return Err(BROKEN);
        }
        let layout = pci::layout(&config).filter(|layout| layout.host_visible.length > 0).ok_or(BROKEN)?;
        let resources = device.TranslatedResourceList;
        // SAFETY: Windows' own list, valid during StartDevice.
        let length = |start| unsafe { descriptors(resources) }.find_map(|resource| memory_length(resource, start));
        let place = Place { config: &config, bar_length: &length };
        // SAFETY: as above.
        let messages = unsafe { has_messages(resources) };
        Ok(Self {
            transport: Transport::map(&place, &layout).ok_or(BROKEN)?,
            interrupt_status: place.map(&layout.interrupt_status).ok_or(BROKEN)?,
            config: place.map(&layout.device).ok_or(BROKEN)?,
            messages,
            aperture: (place.find(&layout.host_visible).ok_or(BROKEN)?, layout.host_visible.length),
        })
    }

    /// The register that says whether a shared interrupt is ours, and clears
    /// it. `None` with messages, which need neither.
    pub fn interrupt_status(&self) -> Option<NonNull<u8>> {
        if self.messages { None } else { self.interrupt_status.at(0) }
    }

    pub fn num_capsets(&self) -> u32 {
        self.config.read(NUM_CAPSETS)
    }

    pub fn reset(&self) -> bool {
        self.transport.reset()
    }

    pub fn start(&self) -> Result<Ring, NTSTATUS> {
        self.transport.negotiate(REQUIRED)?;
        let ring = self.transport.queue(0, QUEUE_SIZE, if self.messages { 0 } else { NO_VECTOR })?;
        self.transport.run();
        let size = ring.queue.num_free();
        log!("virtio started: {size} descriptors, {}", if self.messages { "MSI-X" } else { "line interrupt" });
        Ok(ring)
    }
}

/// Visit the partial descriptors of the only full descriptor a PCI device has.
///
/// # Safety
/// `list` is null or a resource list from Windows.
unsafe fn descriptors<'a>(list: PCM_RESOURCE_LIST) -> impl Iterator<Item = &'a CM_PARTIAL_RESOURCE_DESCRIPTOR> {
    // SAFETY: the caller's promise. Partial descriptors follow the header, and
    // Count says how many there are.
    let (first, count) = match unsafe { list.as_ref() } {
        Some(list) if list.Count > 0 => {
            let partial = &raw const list.List[0].PartialResourceList;
            // SAFETY: as above; the array is declared with one element.
            unsafe { ((&raw const (*partial).PartialDescriptors).cast(), (*partial).Count as usize) }
        }
        _ => (NonNull::<CM_PARTIAL_RESOURCE_DESCRIPTOR>::dangling().as_ptr().cast_const(), 0),
    };
    // SAFETY: as above; an empty slice only needs an aligned pointer.
    unsafe { core::slice::from_raw_parts(first, count) }.iter()
}

/// # Safety
/// As for `descriptors`.
unsafe fn has_messages(list: PCM_RESOURCE_LIST) -> bool {
    // SAFETY: the caller's promise.
    unsafe { descriptors(list) }.any(|d| {
        u32::from(d.Type) == CmResourceTypeInterrupt && u32::from(d.Flags) & CM_RESOURCE_INTERRUPT_MESSAGE != 0
    })
}
