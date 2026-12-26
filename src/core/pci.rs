// SPDX-License-Identifier: MIT
//! Finds the virtio registers in a device's PCI configuration space.
use crate::virtio_gpu::SHM_HOST_VISIBLE;

pub const CONFIG_SIZE: usize = 256;
const CAPABILITIES: usize = 0x34;
const VENDOR_CAPABILITY: u8 = 0x09;
/// Bytes of the virtio common configuration that every device has.
pub const COMMON_SIZE: u64 = 56;
const DEVICE_CONFIG_SIZE: u64 = 16;

/// Part of a memory BAR. Not yet checked against the BAR's real size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Region {
    pub bar: u8,
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub common: Region,
    pub notify: Region,
    pub notify_multiplier: u32,
    pub interrupt_status: Region,
    pub device: Region,
    /// Where the host maps blobs. Empty if the device has no such region.
    pub host_visible: Region,
}

fn u8_at(config: &[u8; CONFIG_SIZE], at: usize) -> Option<u8> {
    config.get(at).copied()
}

fn u32_at(config: &[u8; CONFIG_SIZE], at: usize) -> Option<u32> {
    config.get(at..)?.first_chunk().map(|bytes| u32::from_le_bytes(*bytes))
}

/// `None` if the device lacks one of the regions that every driver needs.
pub fn layout(config: &[u8; CONFIG_SIZE]) -> Option<Layout> {
    let mut found = Layout::default();
    let mut at = usize::from(u8_at(config, CAPABILITIES)? & 0xfc);
    // A capability takes at least four bytes, so more than 64 is a loop.
    for _ in 0..CONFIG_SIZE / 4 {
        if at == 0 {
            break;
        }
        if u8_at(config, at)? == VENDOR_CAPABILITY {
            capability(config, at, &mut found);
        }
        at = usize::from(u8_at(config, at.checked_add(1)?)? & 0xfc);
    }
    let usable = found.common.length >= COMMON_SIZE
        && found.notify.length >= 2
        && found.interrupt_status.length >= 1
        && found.device.length >= DEVICE_CONFIG_SIZE;
    usable.then_some(found)
}

/// Record one virtio capability. The first of each kind wins, as the
/// specification asks. `None` just means it was not usable.
fn capability(config: &[u8; CONFIG_SIZE], at: usize, found: &mut Layout) -> Option<()> {
    let word = |offset: usize| u32_at(config, at.checked_add(offset)?);
    let mut region =
        Region { bar: u8_at(config, at.checked_add(4)?)?, offset: word(8)?.into(), length: word(12)?.into() };
    if region.bar > 5 {
        return None;
    }
    let slot = match u8_at(config, at.checked_add(3)?)? {
        1 => &mut found.common,
        2 if found.notify.length == 0 => {
            found.notify_multiplier = word(16)?;
            &mut found.notify
        }
        3 => &mut found.interrupt_status,
        4 => &mut found.device,
        8 if u8_at(config, at.checked_add(5)?)? == SHM_HOST_VISIBLE => {
            region.offset |= u64::from(word(16)?) << 32;
            region.length |= u64::from(word(20)?) << 32;
            &mut found.host_visible
        }
        _ => return None,
    };
    if slot.length == 0 {
        *slot = region;
    }
    Some(())
}

/// The bus address in a memory BAR, or `None` for an I/O or unset BAR.
pub fn bar_address(config: &[u8; CONFIG_SIZE], bar: u8) -> Option<u64> {
    if bar > 5 {
        return None;
    }
    let at = usize::from(bar).checked_mul(4)?.checked_add(0x10)?;
    let low = u32_at(config, at)?;
    if low & 1 != 0 {
        return None;
    }
    let high = if low & 6 == 4 && bar < 5 { u32_at(config, at.checked_add(4)?)? } else { 0 };
    let address = u64::from(low & !0xf) | u64::from(high) << 32;
    (address != 0).then_some(address)
}

/// Where `region` is, given where its BAR is and how long the BAR is.
pub fn locate(region: &Region, bar_start: u64, bar_length: u64) -> Option<u64> {
    let end = region.offset.checked_add(region.length)?;
    if end > bar_length {
        return None;
    }
    bar_start.checked_add(region.offset)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    fn put(config: &mut [u8; CONFIG_SIZE], at: usize, bytes: &[u8]) {
        config[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// The same shape as QEMU's virtio-gpu-gl-pci.
    fn device() -> [u8; CONFIG_SIZE] {
        let mut config = [0; CONFIG_SIZE];
        config[0x34] = 0x40;
        put(&mut config, 0x18, &0xc000_000cu32.to_le_bytes());
        put(&mut config, 0x1c, &1u32.to_le_bytes());
        let mut add = |at: usize, next: u8, kind: u8, bar: u8, id: u8, offset: u32, length: u32, extra: [u32; 2]| {
            put(&mut config, at, &[9, next, 24, kind, bar, id, 0, 0]);
            for (i, value) in [offset, length, extra[0], extra[1]].into_iter().enumerate() {
                put(&mut config, at + 8 + i * 4, &value.to_le_bytes());
            }
        };
        add(0x40, 0x58, 1, 4, 0, 0, 0x1000, [0, 0]);
        add(0x58, 0x70, 3, 4, 0, 0x1000, 0x1000, [0, 0]);
        add(0x70, 0x88, 4, 4, 0, 0x2000, 0x1000, [0, 0]);
        add(0x88, 0xa0, 2, 4, 0, 0x3000, 0x1000, [4, 0]);
        add(0xa0, 0, 8, 2, 1, 0, 0, [0, 1]);
        config
    }

    #[test]
    fn finds_every_region() {
        let found = layout(&device()).unwrap();
        assert_eq!(found.common, Region { bar: 4, offset: 0, length: 0x1000 });
        assert_eq!((found.notify.offset, found.notify_multiplier), (0x3000, 4));
        assert_eq!((found.interrupt_status.offset, found.device.offset), (0x1000, 0x2000));
        assert_eq!(found.host_visible, Region { bar: 2, offset: 0, length: 1 << 32 });
    }

    #[test]
    fn a_missing_region_is_refused() {
        for at in [0x40, 0x58, 0x70, 0x88] {
            let mut config = device();
            config[at] = 5;
            assert_eq!(layout(&config), None, "without the capability at {at:#x}");
        }
        // Only the virtual GPU has memory of its own.
        let mut config = device();
        config[0xa0] = 5;
        assert_eq!(layout(&config).unwrap().host_visible.length, 0);
        assert_eq!(layout(&[0; CONFIG_SIZE]), None);
        assert_eq!(layout(&[0xff; CONFIG_SIZE]), None);
    }

    #[test]
    fn survives_loops_and_edges() {
        let mut config = device();
        config[0xa1] = 0x40;
        assert!(layout(&config).is_some());
        // A capability that runs off the end of the space.
        config[0xa1] = 0xfc;
        config[0xfc] = 9;
        config[0xfd] = 0;
        assert!(layout(&config).is_some());
        let mut config = device();
        config[0x44] = 6;
        assert_eq!(layout(&config), None);
    }

    #[test]
    fn bar_addresses() {
        let mut config = device();
        assert_eq!(bar_address(&config, 2), Some(0x1_c000_0000));
        assert_eq!(bar_address(&config, 0), None);
        assert_eq!(bar_address(&config, 6), None);
        config[0x10] = 0x01;
        config[0x11] = 0xc0;
        assert_eq!(bar_address(&config, 0), None);
    }

    #[test]
    fn regions_must_fit_their_bar() {
        let region = Region { bar: 0, offset: 0x1000, length: 0x1000 };
        assert_eq!(locate(&region, 0x8000, 0x2000), Some(0x9000));
        assert_eq!(locate(&region, 0x8000, 0x1fff), None);
        assert_eq!(locate(&Region { offset: u64::MAX, ..region }, 0, u64::MAX), None);
        assert_eq!(locate(&region, u64::MAX, 0x2000), None);
    }
}
