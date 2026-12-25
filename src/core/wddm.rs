// SPDX-License-Identifier: MIT
//! Rust view of `include/selene_wddm.h`, the private data shared with Mesa.
//! The C header is the source of truth and documents each field;
//! `tests/layout.rs` compares every value, size and offset with it.
use crate::queue::TEST_NOP;
use crate::virtio_gpu::{BLOB_MAPPABLE, BLOB_MEM_HOST3D, BLOB_SHAREABLE, CAPSET_VENUS};
use crate::wire::{Wire, wire};

pub const ABI_VERSION: u32 = 1;

/// "SELN" followed by four characters naming the structure.
const fn tag(name: &[u8; 4]) -> u64 {
    0x5345_4c4e_0000_0000 | u32::from_be_bytes(*name) as u64
}
pub const ADAPTER_INFO_TAG: u64 = tag(b"INFO");
pub const CAPSET_TAG: u64 = tag(b"CAPS");
pub const CONTEXT_INIT_TAG: u64 = tag(b"CTXI");
pub const BLOB_MAP_TAG: u64 = tag(b"BMAP");
pub const CREATE_RESOURCE_TAG: u64 = tag(b"RSRC");
pub const ALLOCATE_BLOB_TAG: u64 = tag(b"BLOB");
pub const SUBMIT_COMMAND_TAG: u64 = tag(b"SUBM");

pub const CAPSET_MASK_VENUS: u64 = 1 << CAPSET_VENUS;
pub const BLOB_MAP_UNMAP: u32 = 1;
pub const COMMAND_ID_SUBMIT: u32 = 0x5355;
pub const COMMAND_FLAG_RING_INDEX: u32 = 1;

wire! {
    pub struct NodeRange {
        start: u32,
        count: u32,
    }
    pub struct AdapterInfo {
        tag: u64,
        abi_version: u32,
        struct_size: u32,
        capset_mask: u64,
        graphics: NodeRange,
        reserved: [u64; 4],
    }
    pub struct Capset {
        tag: u64,
        capset_id: u32,
        version: u32,
    }
    pub struct ContextInit {
        tag: u64,
        capset_id: u32,
        num_rings: u32,
        debug_name: [u8; 64],
    }
    pub struct BlobMap {
        tag: u64,
        handle: u32,
        flags: u32,
        /// A user-mode address. Never dereference it as a kernel pointer.
        address: u64,
    }
    pub struct CommandHeader {
        id: u32,
        flags: u32,
        ring: u32,
        size: u32,
    }
    pub struct CreateResource {
        tag: u64,
    }
    pub struct Blob {
        tag: u64,
        id: u64,
        mem: u32,
        flags: u32,
        size: u64,
    }
    pub struct CreateAllocation {
        blob: Blob,
        modifier: u64,
        resource_id: u32,
        reserved: u32,
    }
    pub struct SubmitCommand {
        tag: u64,
    }
}

/// Bytes of Venus commands in one batch, the most Mesa ever sends.
pub const MAX_COMMANDS: usize = 4096 - 32;
/// The largest private data of a queue submission.
pub const MAX_SUBMISSION: usize = MAX_COMMANDS + SubmitCommand::SIZE + CommandHeader::SIZE;
/// Host timelines in one context: 0 is the CPU, the others are Vulkan queues.
pub const MAX_RINGS: u32 = 64;
/// DRM's "no modifier": the only one Mesa sends for a blob.
const MODIFIER_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// What one process may hold. These bound the driver's own memory and the
/// host-visible range, not host GPU memory: Venus commands can allocate that
/// without the driver seeing it.
pub mod limits {
    pub const CONTEXTS: u64 = 64;
    pub const QUEUES: u64 = 64;
    pub const BLOBS: u64 = 8192;
    pub const BLOB_BYTES: u64 = 1 << 36;
}

/// Venus commands for one of a context's timelines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch<'a> {
    pub ring: u8,
    pub commands: &'a [u8],
}

impl<'a> Batch<'a> {
    /// Bytes after the batch are allowed: C structures can have tail padding,
    /// and Windows may hand over a longer buffer than the program did.
    fn read(mut from: &'a [u8]) -> Option<Self> {
        let header = CommandHeader::read(&mut from)?;
        let size = usize::try_from(header.size).ok()?;
        let valid = header.id == COMMAND_ID_SUBMIT
            && header.flags == COMMAND_FLAG_RING_INDEX
            && header.ring < MAX_RINGS
            && (1..=MAX_COMMANDS).contains(&size)
            && size.is_multiple_of(4);
        let commands = from.get(..size).filter(|_| valid)?;
        Some(Self { ring: u8::try_from(header.ring).ok()?, commands })
    }
}

/// What a hardware queue can be asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submission<'a> {
    TestNop,
    Venus(Batch<'a>),
}

impl<'a> Submission<'a> {
    /// `length` is the command length given to Windows beside the data. No
    /// command may name a GPU address: the host has its own address space.
    pub fn read(mut data: &'a [u8], gpu_address: u64, length: u32) -> Option<Self> {
        if gpu_address != 0 {
            return None;
        }
        let tag = u64::read(&mut data)?;
        match tag {
            TEST_NOP if length == 8 => Some(Self::TestNop),
            SUBMIT_COMMAND_TAG => {
                let batch = Batch::read(data)?;
                (usize::try_from(length) == Ok(batch.commands.len())).then_some(Self::Venus(batch))
            }
            _ => None,
        }
    }
}

/// CreateAllocation's resource data: an optional batch the host must run
/// before it creates the blob. The outer `None` means invalid.
pub fn create_resource(mut data: &[u8]) -> Option<Option<Batch<'_>>> {
    let resource = CreateResource::read(&mut data)?;
    if resource.tag != CREATE_RESOURCE_TAG {
        return None;
    }
    if data.is_empty() { Some(None) } else { Batch::read(data).map(Some) }
}

/// A blob to create, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlobRequest {
    /// The Venus memory object, or 0 for shared memory.
    pub id: u64,
    pub flags: u32,
    pub size: u64,
}

impl BlobRequest {
    pub fn read(mut data: &[u8]) -> Option<Self> {
        let request = CreateAllocation::read(&mut data)?;
        let blob = &request.blob;
        let valid = blob.tag == ALLOCATE_BLOB_TAG
            && blob.mem == BLOB_MEM_HOST3D
            && blob.flags & !(BLOB_MAPPABLE | BLOB_SHAREABLE) == 0
            && blob.size.is_multiple_of(crate::pages::PAGE)
            && (1..=limits::BLOB_BYTES).contains(&blob.size)
            && request.modifier == MODIFIER_INVALID
            && request.resource_id == 0
            && request.reserved == 0;
        valid.then_some(Self { id: blob.id, flags: blob.flags, size: blob.size })
    }
    pub fn is_mappable(&self) -> bool {
        self.flags & BLOB_MAPPABLE != 0
    }
}

/// Put the new resource's ID and size into the caller's CreateAllocation.
pub fn answer_allocation(data: &mut [u8], resource_id: u32, size: u64) -> Option<()> {
    let mut answer = CreateAllocation::read(&mut &*data)?;
    answer.resource_id = resource_id;
    answer.blob.size = size;
    answer.write(&mut &mut *data)
}

/// The driver's private calls, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escape {
    Capset,
    ContextInit { name: [u8; 64], name_length: u32 },
    Map { handle: u32 },
    Unmap { handle: u32, address: u64 },
}

impl Escape {
    pub fn read(data: &[u8]) -> Option<Self> {
        let from = &mut &*data;
        match u64::read(&mut &*data)? {
            CAPSET_TAG => {
                let capset = Capset::read(from)?;
                (capset.capset_id == CAPSET_VENUS && capset.version == 0).then_some(Self::Capset)
            }
            CONTEXT_INIT_TAG => {
                let init = ContextInit::read(from)?;
                let end = init.debug_name.iter().position(|byte| *byte == 0)?;
                let valid = init.capset_id == CAPSET_VENUS && (1..=MAX_RINGS).contains(&init.num_rings);
                // The name reaches the host's log and process list.
                let name = init.debug_name.map(|byte| if matches!(byte, b' '..=b'~') { byte } else { b'?' });
                let name = core::array::from_fn(|i| if i < end { name.get(i).copied().unwrap_or(0) } else { 0 });
                valid.then_some(Self::ContextInit { name, name_length: u32::try_from(end).ok()? })
            }
            BLOB_MAP_TAG => {
                let map = BlobMap::read(from)?;
                match map.flags {
                    0 => Some(Self::Map { handle: map.handle }),
                    BLOB_MAP_UNMAP => Some(Self::Unmap { handle: map.handle, address: map.address }),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Put a mapping's address into the caller's BlobMap.
pub fn answer_map(data: &mut [u8], address: u64) -> Option<()> {
    let mut answer = BlobMap::read(&mut &*data)?;
    answer.address = address;
    answer.write(&mut &mut *data)
}

/// Fill the space after the caller's Capset, with zeros past what we have.
pub fn answer_capset(data: &mut [u8], capset: &[u8]) -> Option<()> {
    let room = data.get_mut(Capset::SIZE..)?;
    let known = capset.iter().copied().chain(core::iter::repeat(0));
    room.iter_mut().zip(known).for_each(|(to, from)| *to = from);
    Some(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    type Part<'a> = &'a dyn Fn(&mut Vec<u8>);
    fn bytes(parts: &[Part]) -> Vec<u8> {
        let mut all = Vec::new();
        parts.iter().for_each(|part| part(&mut all));
        all
    }
    fn put<T: Wire>(value: T) -> impl Fn(&mut Vec<u8>) {
        move |all| {
            let mut encoded = vec![0; T::SIZE];
            value.write(&mut &mut encoded[..]).unwrap();
            all.extend(encoded);
        }
    }
    const HEADER: CommandHeader =
        CommandHeader { id: COMMAND_ID_SUBMIT, flags: COMMAND_FLAG_RING_INDEX, ring: 3, size: 8 };
    const BODY: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

    fn submission(header: CommandHeader) -> Vec<u8> {
        bytes(&[&put(SUBMIT_COMMAND_TAG), &put(header), &put(BODY)])
    }

    #[test]
    fn venus_submissions() {
        let good = submission(HEADER);
        let expected = Submission::Venus(Batch { ring: 3, commands: &BODY });
        assert_eq!(Submission::read(&good, 0, 8), Some(expected));
        // Trailing bytes are fine, a missing one is not.
        assert_eq!(Submission::read(&[&good[..], &[9; 5]].concat(), 0, 8), Some(expected));
        assert_eq!(Submission::read(&good[..good.len() - 1], 0, 8), None);
        assert_eq!((Submission::read(&good, 1, 8), Submission::read(&good, 0, 12)), (None, None));
        for bad in [
            CommandHeader { id: 0, ..HEADER },
            CommandHeader { flags: 0, ..HEADER },
            CommandHeader { flags: 3, ..HEADER },
            CommandHeader { ring: 64, ..HEADER },
            CommandHeader { size: 0, ..HEADER },
            CommandHeader { size: 6, ..HEADER },
            CommandHeader { size: 12, ..HEADER },
            CommandHeader { size: u32::MAX, ..HEADER },
        ] {
            assert_eq!(Submission::read(&submission(bad), 0, bad.size), None, "{bad:?}");
        }
    }

    #[test]
    fn the_largest_batch_fits_exactly() {
        let size = MAX_COMMANDS as u32;
        let mut data = submission(CommandHeader { size, ..HEADER });
        data.resize(MAX_SUBMISSION, 0);
        assert!(Submission::read(&data, 0, size).is_some());
        let mut data = submission(CommandHeader { size: size + 4, ..HEADER });
        data.resize(MAX_SUBMISSION + 4, 0);
        assert_eq!(Submission::read(&data, 0, size + 4), None);
    }

    #[test]
    fn only_the_exact_nop_is_accepted() {
        let nop = TEST_NOP.to_le_bytes();
        assert_eq!(Submission::read(&nop, 0, 8), Some(Submission::TestNop));
        assert_eq!((Submission::read(&nop, 1, 8), Submission::read(&nop, 0, 7)), (None, None));
        assert_eq!((Submission::read(&nop[..7], 0, 8), Submission::read(&[], 0, 8)), (None, None));
        for bit in 0..64 {
            assert_eq!(Submission::read(&(TEST_NOP ^ (1 << bit)).to_le_bytes(), 0, 8), None);
        }
    }

    #[test]
    fn resources_with_and_without_commands() {
        let alone = CREATE_RESOURCE_TAG.to_le_bytes();
        assert_eq!(create_resource(&alone), Some(None));
        let full = bytes(&[&put(CREATE_RESOURCE_TAG), &put(HEADER), &put(BODY)]);
        assert_eq!(create_resource(&full), Some(Some(Batch { ring: 3, commands: &BODY })));
        assert_eq!((create_resource(&full[..12]), create_resource(&full[..full.len() - 1])), (None, None));
        assert_eq!((create_resource(&[0; 8]), create_resource(&[])), (None, None));
    }

    const ALLOCATION: CreateAllocation = CreateAllocation {
        blob: Blob { tag: ALLOCATE_BLOB_TAG, id: 5, mem: BLOB_MEM_HOST3D, flags: 1, size: 8192 },
        modifier: MODIFIER_INVALID,
        resource_id: 0,
        reserved: 0,
    };

    #[test]
    fn allocations() {
        let read = |allocation| BlobRequest::read(&bytes(&[&put(allocation)]));
        let good = read(ALLOCATION).unwrap();
        assert_eq!((good, good.is_mappable()), (BlobRequest { id: 5, flags: 1, size: 8192 }, true));
        let blob = ALLOCATION.blob;
        for bad in [
            Blob { tag: 0, ..blob },
            Blob { mem: 1, ..blob },
            Blob { flags: 4, ..blob },
            Blob { size: 0, ..blob },
            Blob { size: 4097, ..blob },
            Blob { size: limits::BLOB_BYTES + 4096, ..blob },
            Blob { size: u64::MAX, ..blob },
        ] {
            assert_eq!(read(CreateAllocation { blob: bad, ..ALLOCATION }), None, "{bad:?}");
        }
        assert_eq!(read(CreateAllocation { modifier: 0, ..ALLOCATION }), None);
        assert_eq!(read(CreateAllocation { resource_id: 1, ..ALLOCATION }), None);
        assert_eq!(read(CreateAllocation { reserved: 1, ..ALLOCATION }), None);

        let mut data = bytes(&[&put(ALLOCATION)]);
        answer_allocation(&mut data, 77, 12288).unwrap();
        let answer = CreateAllocation::read(&mut &data[..]).unwrap();
        assert_eq!((answer.resource_id, answer.blob.size, answer.blob.id), (77, 12288, 5));
        assert_eq!(answer_allocation(&mut data[..40], 1, 1), None);
    }

    #[test]
    fn escapes() {
        let read = |parts: &[Part]| Escape::read(&bytes(parts));
        let capset = Capset { tag: CAPSET_TAG, capset_id: 4, version: 0 };
        assert_eq!(read(&[&put(capset)]), Some(Escape::Capset));
        assert_eq!(read(&[&put(Capset { capset_id: 1, ..capset })]), None);
        assert_eq!(read(&[&put(Capset { version: 1, ..capset })]), None);

        let map = BlobMap { tag: BLOB_MAP_TAG, handle: 9, flags: 0, address: 0x1000 };
        assert_eq!(read(&[&put(map)]), Some(Escape::Map { handle: 9 }));
        assert_eq!(read(&[&put(BlobMap { flags: 1, ..map })]), Some(Escape::Unmap { handle: 9, address: 0x1000 }));
        assert_eq!(read(&[&put(BlobMap { flags: 2, ..map })]), None);
        assert_eq!((read(&[&put(0u64)]), Escape::read(&[]), Escape::read(&[0; 7])), (None, None, None));
        assert_eq!(read(&[&put(BLOB_MAP_TAG)]), None);

        let mut data = bytes(&[&put(map)]);
        answer_map(&mut data, 0xabc).unwrap();
        assert_eq!(BlobMap::read(&mut &data[..]).unwrap().address, 0xabc);
    }

    #[test]
    fn context_names_are_cleaned() {
        let mut debug_name = [b'x'; 64];
        let init = ContextInit { tag: CONTEXT_INIT_TAG, capset_id: 4, num_rings: 64, debug_name };
        let read = |init| Escape::read(&bytes(&[&put(init)]));
        assert_eq!(read(init), None, "no terminator");
        debug_name[..4].copy_from_slice(b"a\n%\0");
        let Some(Escape::ContextInit { name, name_length }) = read(ContextInit { debug_name, ..init }) else {
            panic!("refused");
        };
        assert_eq!((&name[..4], name_length), (&b"a?%\0"[..], 3));
        assert!(name[3..].iter().all(|byte| *byte == 0));
        assert_eq!(read(ContextInit { debug_name, num_rings: 65, ..init }), None);
        assert_eq!(read(ContextInit { debug_name, capset_id: 2, ..init }), None);
    }

    #[test]
    fn capsets_are_padded_with_zeros() {
        let mut data = [0xff; Capset::SIZE + 6];
        answer_capset(&mut data, &[1, 2, 3, 4]).unwrap();
        assert_eq!(data[Capset::SIZE..], [1, 2, 3, 4, 0, 0]);
        answer_capset(&mut data[..Capset::SIZE + 2], &[7, 8, 9]).unwrap();
        assert_eq!(data[Capset::SIZE..Capset::SIZE + 2], [7, 8]);
        assert_eq!(answer_capset(&mut data[..8], &[]), None);
    }
}
