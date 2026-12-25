// SPDX-License-Identifier: MIT
//! Little-endian structures shared with the host or with user mode, copied
//! field by field so that no code has to cast untrusted bytes.
use core::mem::take;

pub trait Wire: Sized {
    const SIZE: usize;
    const ZERO: Self;
    /// Decode from the front of `from` and advance past it. `None` if short.
    fn read(from: &mut &[u8]) -> Option<Self>;
    /// Encode at the front of `to` and advance past it. `None` if short.
    fn write(&self, to: &mut &mut [u8]) -> Option<()>;
}

macro_rules! integer {
    ($($type:ty),*) => {$(
        impl Wire for $type {
            const SIZE: usize = size_of::<$type>();
            const ZERO: Self = 0;
            fn read(from: &mut &[u8]) -> Option<Self> {
                let (bytes, rest) = from.split_first_chunk()?;
                *from = rest;
                Some(Self::from_le_bytes(*bytes))
            }
            fn write(&self, to: &mut &mut [u8]) -> Option<()> {
                let (bytes, rest) = take(to).split_first_chunk_mut()?;
                *bytes = self.to_le_bytes();
                *to = rest;
                Some(())
            }
        }
    )*};
}
integer!(u8, u32, u64);

impl<T: Wire + Copy, const N: usize> Wire for [T; N] {
    const SIZE: usize = T::SIZE.saturating_mul(N);
    const ZERO: Self = [T::ZERO; N];
    fn read(from: &mut &[u8]) -> Option<Self> {
        let mut all = Self::ZERO;
        for one in &mut all {
            *one = T::read(from)?;
        }
        Some(all)
    }
    fn write(&self, to: &mut &mut [u8]) -> Option<()> {
        self.iter().try_for_each(|one| one.write(to))
    }
}

/// Declares C-layout structures and their encoding. Padding must be spelled
/// out as fields: a hole would make the two sizes differ and fail the build.
macro_rules! wire {
    ($($(#[$note:meta])* pub struct $name:ident { $($(#[$about:meta])* $field:ident: $type:ty,)* })*) => {$(
        $(#[$note])*
        #[repr(C)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name { $($(#[$about])* pub $field: $type,)* }
        impl $crate::wire::Wire for $name {
            const SIZE: usize = 0usize $(.saturating_add(<$type as $crate::wire::Wire>::SIZE))*;
            const ZERO: Self = Self { $($field: <$type as $crate::wire::Wire>::ZERO,)* };
            fn read(from: &mut &[u8]) -> Option<Self> {
                Some(Self { $($field: $crate::wire::Wire::read(from)?,)* })
            }
            fn write(&self, to: &mut &mut [u8]) -> Option<()> {
                $($crate::wire::Wire::write(&self.$field, to)?;)*
                Some(())
            }
        }
        const _: () = assert!(size_of::<$name>() == <$name as $crate::wire::Wire>::SIZE);
    )*};
}
pub(crate) use wire;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtio_gpu::{CMD_GET_CAPSET, GetCapset, Header};

    #[test]
    fn round_trip() {
        let command = GetCapset {
            header: Header { kind: CMD_GET_CAPSET, fence_id: 0x1122_3344_5566_7788, ring_index: 7, ..Header::ZERO },
            capset_id: 4,
            version: 1,
        };
        let mut bytes = [0xff; GetCapset::SIZE + 1];
        let mut rest = &mut bytes[..];
        command.write(&mut rest).unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(bytes[..4], [0x09, 0x01, 0, 0]);
        assert_eq!(bytes[8..16], [0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!(bytes[20..32], [7, 0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(GetCapset::read(&mut &bytes[..]), Some(command));
    }

    #[test]
    fn short_buffers_are_refused() {
        let mut bytes = [0; GetCapset::SIZE - 1];
        assert_eq!(GetCapset::read(&mut &bytes[..]), None);
        assert_eq!(GetCapset::ZERO.write(&mut &mut bytes[..]), None);
    }
}
