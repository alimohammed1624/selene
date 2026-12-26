// SPDX-License-Identifier: MIT
//! The parts of Selene that make no operating system calls: wire formats, the
//! virtqueue, checks on private data and bookkeeping. Everything here is safe code and is tested
//! on Linux. Values from the device or a user program are untrusted, so bad
//! ones produce an error or `None`, never a panic.
#![no_std]
#![forbid(unsafe_code)]

pub mod balloon;
pub mod hex;
pub mod pages;
pub mod pci;
pub mod queue;
pub mod virtio_gpu;
pub mod virtqueue;
pub mod wddm;
pub mod wire;
