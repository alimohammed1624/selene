// SPDX-License-Identifier: MIT
//! Lists adapters the way Mesa's Windows Venus backend finds them: unfiltered
//! D3DKMTEnumAdapters3, then the PCI IDs. Exit 0 if a virtio-gpu is present.
mod d3dkmt;
use d3dkmt::{KMTQAITYPE_DRIVERVERSION, VIRTIO_GPU, enumerate, pci_id, query};
use selene_core::hex::Status;
use std::process::ExitCode;

fn main() -> ExitCode {
    let adapters = match enumerate() {
        None => {
            println!("D3DKMT entry points missing");
            return ExitCode::from(2);
        }
        Some(Err(status)) => {
            println!("enumerate failed: {}", Status(status));
            return ExitCode::from(2);
        }
        Some(Ok(adapters)) => adapters,
    };
    let mut found = false;
    for (i, adapter) in adapters.iter().enumerate() {
        let (id, a) = pci_id(adapter.hAdapter);
        // SAFETY: this query returns one integer.
        let (version, b) = unsafe { query::<u32>(adapter.hAdapter, KMTQAITYPE_DRIVERVERSION) };
        println!(
            "adapter {i}: vendor {:04x} device {:04x}, {} outputs, WDDM {}.{} (status {} {})",
            id.0,
            id.1,
            adapter.NumOfSources,
            version / 1000,
            version % 1000 / 100,
            Status(a),
            Status(b)
        );
        found |= id == VIRTIO_GPU;
    }
    println!("{}", if found { "PASS: virtio-gpu adapter visible" } else { "FAIL: no virtio-gpu adapter" });
    if found { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
