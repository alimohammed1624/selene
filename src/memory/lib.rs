// SPDX-License-Identifier: MIT
//! Gives memory that Windows does not need back to Linux.
//!
//! Windows never tells the host which memory is free, so a VM keeps every page
//! that was used once. This driver takes free memory, tells the host through
//! the virtio balloon device to discard what is behind it, and keeps it. When
//! Windows runs short, the driver frees the memory again. That needs no word
//! with the host, which supplies fresh pages when they are first touched.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | `lib` | The callbacks that Windows' driver framework calls |
//! | `worker` | The thread that takes, reports and frees memory |
//! | `windows` | Pages, memory figures and threads |
//! | `ddk` | Generated Windows declarations |
//! | the others | Shared with the display driver, see `src/kmd` |
//!
//! When to take how much is decided by `selene_core::balloon`, which is tested
//! on Linux.
#![no_std]

mod ddk;
#[path = "../kmd/log.rs"]
mod log;
#[allow(dead_code)] // The display driver needs more of it.
#[path = "../kmd/os.rs"]
mod os;
#[path = "../kmd/panic.rs"]
mod panic;
#[path = "../kmd/transport.rs"]
mod transport;
mod windows;
mod worker;

use core::ptr::null_mut;
use ddk::*;
use log::{Status, log};
use os::{Mutex, PoolBox};
use selene_core::pci::{self, CONFIG_SIZE};
use transport::{Place, Transport, memory_length};
use worker::Worker;

/// The one balloon device, between PrepareHardware and ReleaseHardware, and the
/// framework's handle for it.
static DEVICE: Mutex<Option<(usize, PoolBox<Worker>)>> = Mutex::new(None);

/// Call this for the worker of a device, if it has one.
fn with_worker<R>(device: WDFDEVICE, action: impl FnOnce(&Worker) -> R) -> Option<R> {
    let slot = DEVICE.lock();
    slot.as_ref().filter(|(owner, _)| *owner == device.addr()).map(|(_, worker)| action(worker))
}

/// The framework's loader reads this. The C headers would define it.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static WdfMinimumVersionRequired: u32 = 31;

/// GUID_BUS_INTERFACE_STANDARD, which the headers only declare.
const BUS_INTERFACE: GUID =
    GUID { Data1: 0x496b_8280, Data2: 0x6f25, Data3: 0x11d0, Data4: [0xbe, 0xaf, 0x08, 0x00, 0x2b, 0xe2, 0x09, 0x2f] };

/// Call a function of the driver framework through its table.
macro_rules! wdf {
    ($type:ident, $index:ident, $missing:expr $(, $argument:expr)*) => {{
        // SAFETY: the framework's loader filled in the table before DriverEntry,
        // and each entry has the type that the headers give it. The caller
        // vouches for the arguments.
        unsafe {
            let entry = *WdfFunctions_01031.add($index as usize);
            match core::mem::transmute::<WDFFUNC, $type>(entry) {
                Some(function) => function(WdfDriverGlobals $(, $argument)*),
                None => $missing,
            }
        }
    }};
}

#[unsafe(no_mangle)]
extern "C" fn DriverEntry(driver: PDRIVER_OBJECT, registry: PCUNICODE_STRING) -> NTSTATUS {
    let mut config = WDF_DRIVER_CONFIG {
        Size: size_of::<WDF_DRIVER_CONFIG>() as u32,
        EvtDriverDeviceAdd: Some(add_device),
        ..Default::default()
    };
    wdf!(
        PFN_WDFDRIVERCREATE,
        WdfDriverCreateTableIndex,
        STATUS_NOT_SUPPORTED,
        driver,
        registry,
        null_mut(),
        &mut config,
        null_mut()
    )
}

unsafe extern "C" fn add_device(_driver: WDFDRIVER, mut init: PWDFDEVICE_INIT) -> NTSTATUS {
    let mut events = WDF_PNPPOWER_EVENT_CALLBACKS {
        Size: size_of::<WDF_PNPPOWER_EVENT_CALLBACKS>() as u32,
        EvtDevicePrepareHardware: Some(prepare),
        EvtDeviceReleaseHardware: Some(release),
        EvtDeviceD0Entry: Some(start),
        EvtDeviceD0Exit: Some(stop),
        ..Default::default()
    };
    wdf!(
        PFN_WDFDEVICEINITSETPNPPOWEREVENTCALLBACKS,
        WdfDeviceInitSetPnpPowerEventCallbacksTableIndex,
        (),
        init,
        &mut events
    );
    let mut device = null_mut();
    wdf!(PFN_WDFDEVICECREATE, WdfDeviceCreateTableIndex, STATUS_NOT_SUPPORTED, &mut init, null_mut(), &mut device)
}

/// Find and map the device's registers.
unsafe extern "C" fn prepare(device: WDFDEVICE, _raw: WDFCMRESLIST, resources: WDFCMRESLIST) -> NTSTATUS {
    let found = configuration(device).and_then(|config| find(&config, resources));
    match found {
        Ok(worker) => {
            let mut slot = DEVICE.lock();
            if slot.is_some() {
                return STATUS_DEVICE_BUSY; // A second device would compete for the same memory.
            }
            *slot = Some((device.addr(), worker));
            STATUS_SUCCESS
        }
        Err(status) => {
            log!("memory: no usable device, {}", Status(status));
            status
        }
    }
}

fn configuration(device: WDFDEVICE) -> Result<[u8; CONFIG_SIZE], NTSTATUS> {
    let mut bus = BUS_INTERFACE_STANDARD::default();
    let size = size_of::<BUS_INTERFACE_STANDARD>() as u16;
    let status = wdf!(
        PFN_WDFFDOQUERYFORINTERFACE,
        WdfFdoQueryForInterfaceTableIndex,
        STATUS_NOT_SUPPORTED,
        device,
        &BUS_INTERFACE,
        (&raw mut bus).cast(),
        size,
        1,
        null_mut()
    );
    if status < 0 {
        return Err(status);
    }
    let mut config = [0u8; CONFIG_SIZE];
    let mut done = 0;
    if let (Some(read), Some(write)) = (bus.GetBusData, bus.SetBusData) {
        // SAFETY: both functions stay within the buffers they are given, at
        // PASSIVE_LEVEL.
        unsafe {
            done = read(bus.Context, PCI_WHICHSPACE_CONFIG, config.as_mut_ptr().cast(), 0, CONFIG_SIZE as u32);
            // The driver handles no interrupts, so make sure that the device
            // can't hold down a line that it shares with others.
            const COMMAND: u32 = 4;
            const NO_LINE_INTERRUPT: u16 = 1 << 10;
            let mut command = 0u16;
            read(bus.Context, PCI_WHICHSPACE_CONFIG, (&raw mut command).cast(), COMMAND, 2);
            command |= NO_LINE_INTERRUPT;
            write(bus.Context, PCI_WHICHSPACE_CONFIG, (&raw mut command).cast(), COMMAND, 2);
        }
    }
    if let Some(done) = bus.InterfaceDereference {
        // SAFETY: gives back what WdfFdoQueryForInterface referenced.
        unsafe { done(bus.Context) };
    }
    if done as usize == CONFIG_SIZE { Ok(config) } else { Err(STATUS_DEVICE_CONFIGURATION_ERROR) }
}

fn find(config: &[u8; CONFIG_SIZE], resources: WDFCMRESLIST) -> Result<PoolBox<Worker>, NTSTATUS> {
    let length = |start| {
        let count = wdf!(PFN_WDFCMRESOURCELISTGETCOUNT, WdfCmResourceListGetCountTableIndex, 0, resources);
        (0..count).find_map(|index| {
            let resource = wdf!(
                PFN_WDFCMRESOURCELISTGETDESCRIPTOR,
                WdfCmResourceListGetDescriptorTableIndex,
                null_mut(),
                resources,
                index
            );
            // SAFETY: null, or valid during PrepareHardware.
            memory_length(unsafe { resource.cast_const().as_ref() }?, start)
        })
    };
    let place = Place { config, bar_length: &length };
    let transport = pci::layout(config).and_then(|layout| Transport::map(&place, &layout));
    Worker::new(transport.ok_or(STATUS_DEVICE_CONFIGURATION_ERROR)?).ok_or(STATUS_INSUFFICIENT_RESOURCES)
}

/// Also runs when `prepare` has failed.
unsafe extern "C" fn release(device: WDFDEVICE, _resources: WDFCMRESLIST) -> NTSTATUS {
    let mut slot = DEVICE.lock();
    if slot.as_ref().is_some_and(|(owner, _)| *owner == device.addr()) {
        *slot = None;
    }
    STATUS_SUCCESS
}

unsafe extern "C" fn start(device: WDFDEVICE, _from: WDF_POWER_DEVICE_STATE) -> NTSTATUS {
    let status = with_worker(device, Worker::start).unwrap_or(STATUS_NOT_SUPPORTED);
    log!("memory: started, {}", Status(status));
    status
}

/// Also runs when Windows shuts down or sleeps.
unsafe extern "C" fn stop(device: WDFDEVICE, _to: WDF_POWER_DEVICE_STATE) -> NTSTATUS {
    with_worker(device, Worker::stop);
    log!("memory: stopped");
    STATUS_SUCCESS
}
