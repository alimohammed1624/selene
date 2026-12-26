// SPDX-License-Identifier: MIT
//! What every virtio PCI device has in common: its registers, how it is
//! started and reset, and its queues. Both drivers use this file.
use crate::ddk::*;
use crate::log::{Hex, log};
use crate::os::{ContiguousMemory, PoolSlice, Registers, poll};
use core::ptr::NonNull;
use selene_core::pci::{self, CONFIG_SIZE, Layout, Region};
use selene_core::virtqueue::{Slot, Virtqueue, memory_words};

const F_VERSION_1: u32 = 32;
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
/// For a queue that needs no interrupt message.
pub const NO_VECTOR: u16 = 0xffff;
mod status {
    pub const ACKNOWLEDGE: u8 = 1;
    pub const DRIVER: u8 = 2;
    pub const DRIVER_OK: u8 = 4;
    pub const FEATURES_OK: u8 = 8;
    pub const READY: u8 = ACKNOWLEDGE | DRIVER | FEATURES_OK;
}

/// Where a device's registers and memory are.
pub struct Place<'a> {
    pub config: &'a [u8; CONFIG_SIZE],
    /// The length of the BAR that Windows put at an address, if there is one.
    pub bar_length: &'a dyn Fn(u64) -> Option<u64>,
}

impl Place<'_> {
    /// The address of part of a BAR, checked against the BAR's real length.
    pub fn find(&self, region: &Region) -> Option<u64> {
        let bar = pci::bar_address(self.config, region.bar)?;
        pci::locate(region, bar, (self.bar_length)(bar)?)
    }

    pub fn map(&self, region: &Region) -> Option<Registers> {
        let length = usize::try_from(region.length).ok()?;
        // SAFETY: `find` checked that these registers are in a BAR that Windows
        // assigned to this device.
        unsafe { Registers::map(self.find(region)?, length) }
    }
}

/// The registers that all virtio devices have.
pub struct Transport {
    common: Registers,
    notify: Registers,
    notify_multiplier: u32,
}

impl Transport {
    pub fn map(place: &Place, layout: &Layout) -> Option<Self> {
        Some(Self {
            common: place.map(&layout.common)?,
            notify: place.map(&layout.notify)?,
            notify_multiplier: layout.notify_multiplier,
        })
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

    /// Reset the device and agree on `required` features and version 1. Returns
    /// all features that it offers.
    pub fn negotiate(&self, required: u64) -> Result<u64, NTSTATUS> {
        if !self.reset() {
            return Err(STATUS_IO_TIMEOUT);
        }
        let required = required | 1 << F_VERSION_1;
        let c = &self.common;
        c.write(common::STATUS, status::ACKNOWLEDGE | status::DRIVER);
        let mut offered = 0u64;
        for half in [1u32, 0] {
            c.write(common::DEVICE_FEATURE_SELECT, half);
            offered = offered << 32 | u64::from(c.read::<u32>(common::DEVICE_FEATURE));
        }
        if offered & required != required {
            log!("the device lacks required features: {}", Hex((required & !offered) as u32));
            return Err(STATUS_NOT_SUPPORTED);
        }
        for (half, bits) in [(0u32, required as u32), (1, (required >> 32) as u32)] {
            c.write(common::DRIVER_FEATURE_SELECT, half);
            c.write(common::DRIVER_FEATURE, bits);
        }
        c.write(common::STATUS, status::READY);
        if c.read::<u8>(common::STATUS) & status::FEATURES_OK == 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        c.write(common::CONFIG_VECTOR, NO_VECTOR);
        Ok(offered)
    }

    /// Create queue `index` with at most `most` descriptors.
    pub fn queue<T: 'static>(&self, index: u16, most: u16, vector: u16) -> Result<Ring<T>, NTSTATUS> {
        let c = &self.common;
        c.write(common::QUEUE_SELECT, index);
        let most = c.read::<u16>(common::QUEUE_SIZE).min(most);
        let size = if most.is_power_of_two() { most } else { most.next_power_of_two() / 2 };
        if size < MIN_QUEUE_SIZE {
            return Err(STATUS_DEVICE_CONFIGURATION_ERROR);
        }
        let mut ring = Ring::new(index, size).ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        let offset = u64::from(c.read::<u16>(common::QUEUE_NOTIFY_OFFSET)).checked_mul(self.notify_multiplier.into());
        let offset = offset.and_then(|offset| usize::try_from(offset).ok());
        ring.doorbell = offset.and_then(|o| self.notify.at(o)).ok_or(STATUS_DEVICE_CONFIGURATION_ERROR)?;
        c.write(common::QUEUE_SIZE, size);
        c.write(common::QUEUE_VECTOR, vector);
        if c.read::<u16>(common::QUEUE_VECTOR) != vector {
            return Err(STATUS_INSUFFICIENT_RESOURCES);
        }
        for (register, address) in common::QUEUE_ADDRESSES.into_iter().zip(ring.queue.addresses()) {
            c.write(register, address as u32);
            c.write(register.saturating_add(4), (address >> 32) as u32);
        }
        c.write(common::QUEUE_ENABLE, 1u16);
        Ok(ring)
    }

    /// Tell the device that its queues are ready.
    pub fn run(&self) {
        self.common.write(common::STATUS, status::READY | status::DRIVER_OK);
    }
}

/// A queue and the memory it lives in.
pub struct Ring<T: 'static> {
    pub queue: Virtqueue<'static, T>,
    index: u16,
    doorbell: NonNull<u16>,
    // After `queue`, which borrows both.
    _slots: PoolSlice<Slot<T>>,
    _memory: ContiguousMemory,
}

impl<T> Ring<T> {
    fn new(index: u16, size: u16) -> Option<Self> {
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
        Some(Self { queue, index, doorbell: NonNull::dangling(), _slots: slots, _memory: memory })
    }

    /// Tell the device about new requests, if it wants to know.
    pub fn kick(&mut self) {
        if self.queue.should_kick() {
            // SAFETY: Transport::queue stored a mapped register, and the ring is
            // dropped before the registers are unmapped.
            unsafe { self.doorbell.write_volatile(self.index) };
        }
    }
}

/// The length of the memory range that starts at `start`, if this resource is it.
pub fn memory_length(resource: &CM_PARTIAL_RESOURCE_DESCRIPTOR, start: u64) -> Option<u64> {
    let kind = u32::from(resource.Type);
    if kind != CmResourceTypeMemory && kind != CmResourceTypeMemoryLarge {
        return None;
    }
    let mut found = 0;
    // SAFETY: only reads the descriptor.
    let length = unsafe { RtlCmDecodeMemIoResource((&raw const *resource).cast_mut(), &mut found) };
    (found == start).then_some(length)
}
