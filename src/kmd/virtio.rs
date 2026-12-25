// SPDX-License-Identifier: MIT
//! The virtio PCI device: finding its registers, starting and resetting it.
use crate::ddk::*;
use crate::host::Request;
use crate::log::{Hex, Status, log};
use crate::os::{ContiguousMemory, PoolBox, PoolSlice, Registers, poll};
use core::ptr::NonNull;
use selene_core::pci::{self, CONFIG_SIZE, Region};
use selene_core::virtio_gpu::{F_CONTEXT_INIT, F_RESOURCE_BLOB, F_VIRGL};
use selene_core::virtqueue::{Slot, Virtqueue, memory_words};

const F_VERSION_1: u32 = 32;
const REQUIRED: u64 = 1 << F_VERSION_1 | 1 << F_VIRGL | 1 << F_RESOURCE_BLOB | 1 << F_CONTEXT_INIT;
/// The most descriptors to use, if the device offers that many.
const QUEUE_SIZE: u16 = 256;
const MIN_QUEUE_SIZE: u16 = 16;
/// How long a reset may take, in milliseconds.
const RESET_TIMEOUT: u64 = 2000;

/// Offsets in the virtio common configuration.
mod common {
    pub const DEVICE_FEATURE_SELECT: usize = 0;
    pub const DEVICE_FEATURE: usize = 4;
    pub const DRIVER_FEATURE_SELECT: usize = 8;
    pub const DRIVER_FEATURE: usize = 12;
    pub const CONFIG_VECTOR: usize = 16;
    pub const STATUS: usize = 20;
    pub const QUEUE_SELECT: usize = 22;
    pub const QUEUE_SIZE: usize = 24;
    pub const QUEUE_VECTOR: usize = 26;
    pub const QUEUE_ENABLE: usize = 28;
    pub const QUEUE_NOTIFY_OFFSET: usize = 30;
    pub const QUEUE_ADDRESSES: [usize; 3] = [32, 40, 48];
}
const NO_VECTOR: u16 = 0xffff;
mod status {
    pub const ACKNOWLEDGE: u8 = 1;
    pub const DRIVER: u8 = 2;
    pub const DRIVER_OK: u8 = 4;
    pub const FEATURES_OK: u8 = 8;
}
/// Offset of `num_capsets` in the device configuration.
const NUM_CAPSETS: usize = 12;

/// The mapped device, from StartDevice to StopDevice.
pub struct Hardware {
    common: Registers,
    notify: Registers,
    notify_multiplier: u32,
    interrupt_status: Registers,
    config: Registers,
    /// True for MSI-X, false for a shared interrupt line.
    messages: bool,
    /// Physical address and length of the memory the host maps blobs into.
    pub aperture: (u64, u64),
}

/// The control queue and the memory it lives in.
pub struct Ring {
    pub queue: Virtqueue<'static, PoolBox<Request>>,
    doorbell: NonNull<u16>,
    // After `queue`, which borrows both.
    _slots: PoolSlice<Slot<PoolBox<Request>>>,
    _memory: ContiguousMemory,
}

impl Ring {
    fn new(size: u16) -> Option<Self> {
        let mut slots = PoolSlice::new(size.into(), Slot::default)?;
        let memory = ContiguousMemory::new(memory_words(size))?;
        // SAFETY: both are heap memory that does not move with its owner. They
        // are freed after the queue, by field order, and nothing else uses
        // them until then.
        let (slots_ref, words) = unsafe {
            let slots: *mut [_] = slots.as_mut();
            let words: *const [_] = memory.words();
            (&mut *slots, &*words)
        };
        let queue = Virtqueue::new(slots_ref, words, memory.address())?;
        Some(Self { queue, doorbell: NonNull::dangling(), _slots: slots, _memory: memory })
    }

    /// Tell the device about new requests, if it wants to know.
    pub fn kick(&mut self) {
        if self.queue.should_kick() {
            // SAFETY: Hardware::start stored a mapped register. The ring is
            // dropped before the registers are unmapped. Queue 0 is ours.
            unsafe { self.doorbell.write_volatile(0) };
        }
    }
}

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
        let layout = pci::layout(&config).ok_or(BROKEN)?;
        let resources = device.TranslatedResourceList;
        let place = |region: &Region| {
            let bar = pci::bar_address(&config, region.bar)?;
            // SAFETY: Windows' own list, valid during StartDevice.
            let length = unsafe { memory_length(resources, bar) }?;
            pci::locate(region, bar, length)
        };
        let map = |region: &Region| {
            let length = usize::try_from(region.length).ok()?;
            // SAFETY: `place` checked that these registers are in a BAR that
            // Windows assigned to this device.
            unsafe { Registers::map(place(region)?, length) }
        };
        // SAFETY: as in `place`.
        let messages = unsafe { has_messages(resources) };
        let aperture = (place(&layout.host_visible).ok_or(BROKEN)?, layout.host_visible.length);
        Ok(Self {
            common: map(&layout.common).ok_or(BROKEN)?,
            notify: map(&layout.notify).ok_or(BROKEN)?,
            notify_multiplier: layout.notify_multiplier,
            interrupt_status: map(&layout.interrupt_status).ok_or(BROKEN)?,
            config: map(&layout.device).ok_or(BROKEN)?,
            messages,
            aperture,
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

    /// Reset the device and wait until it has let go of our memory. A device
    /// that has gone away reads as all ones and counts as reset.
    pub fn reset(&self) -> bool {
        self.common.write(common::STATUS, 0u8);
        let done = poll(RESET_TIMEOUT, || matches!(self.common.read(common::STATUS), 0 | u8::MAX));
        if !done {
            log!("the device did not reset");
        }
        done
    }

    pub fn start(&self) -> Result<Ring, NTSTATUS> {
        if !self.reset() {
            return Err(STATUS_IO_TIMEOUT);
        }
        let c = &self.common;
        let mut state = status::ACKNOWLEDGE | status::DRIVER;
        c.write(common::STATUS, state);
        let mut offered = 0u64;
        for half in [1u32, 0] {
            c.write(common::DEVICE_FEATURE_SELECT, half);
            offered = offered << 32 | u64::from(c.read::<u32>(common::DEVICE_FEATURE));
        }
        if offered & REQUIRED != REQUIRED {
            log!("the device lacks required features: {}", Hex((REQUIRED & !offered) as u32));
            return Err(STATUS_NOT_SUPPORTED);
        }
        for (half, bits) in [(0u32, REQUIRED as u32), (1, (REQUIRED >> 32) as u32)] {
            c.write(common::DRIVER_FEATURE_SELECT, half);
            c.write(common::DRIVER_FEATURE, bits);
        }
        state |= status::FEATURES_OK;
        c.write(common::STATUS, state);
        if c.read::<u8>(common::STATUS) & status::FEATURES_OK == 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }

        c.write(common::CONFIG_VECTOR, NO_VECTOR);
        c.write(common::QUEUE_SELECT, 0u16);
        let most = c.read::<u16>(common::QUEUE_SIZE).min(QUEUE_SIZE);
        let size = if most.is_power_of_two() { most } else { most.next_power_of_two() / 2 };
        if size < MIN_QUEUE_SIZE {
            return Err(STATUS_DEVICE_CONFIGURATION_ERROR);
        }
        let mut ring = Ring::new(size).ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        let offset = u64::from(c.read::<u16>(common::QUEUE_NOTIFY_OFFSET)).checked_mul(self.notify_multiplier.into());
        let offset = offset.and_then(|offset| usize::try_from(offset).ok());
        ring.doorbell = offset.and_then(|o| self.notify.at(o)).ok_or(STATUS_DEVICE_CONFIGURATION_ERROR)?;
        c.write(common::QUEUE_SIZE, size);
        let vector = if self.messages { 0 } else { NO_VECTOR };
        c.write(common::QUEUE_VECTOR, vector);
        if c.read::<u16>(common::QUEUE_VECTOR) != vector {
            return Err(STATUS_INSUFFICIENT_RESOURCES);
        }
        for (register, address) in common::QUEUE_ADDRESSES.into_iter().zip(ring.queue.addresses()) {
            c.write(register, address as u32);
            c.write(register.saturating_add(4), (address >> 32) as u32);
        }
        c.write(common::QUEUE_ENABLE, 1u16);
        c.write(common::STATUS, state | status::DRIVER_OK);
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

/// The length of the memory range that starts at `start`.
///
/// # Safety
/// As for `descriptors`.
unsafe fn memory_length(list: PCM_RESOURCE_LIST, start: u64) -> Option<u64> {
    // SAFETY: the caller's promise.
    unsafe { descriptors(list) }
        .filter(|d| u32::from(d.Type) == CmResourceTypeMemory || u32::from(d.Type) == CmResourceTypeMemoryLarge)
        .find_map(|descriptor| {
            let mut found = 0;
            // SAFETY: only reads the descriptor.
            let length = unsafe { RtlCmDecodeMemIoResource((&raw const *descriptor).cast_mut(), &mut found) };
            (found == start).then_some(length)
        })
}

/// # Safety
/// As for `descriptors`.
unsafe fn has_messages(list: PCM_RESOURCE_LIST) -> bool {
    // SAFETY: the caller's promise.
    unsafe { descriptors(list) }.any(|d| {
        u32::from(d.Type) == CmResourceTypeInterrupt && u32::from(d.Flags) & CM_RESOURCE_INTERRUPT_MESSAGE != 0
    })
}
