//! Zero-initialized byte buffers for the global game storage.
//!
//! The storage of a large tree takes gigabytes in a few blocks. On Unix such blocks are mapped
//! directly from the operating system and unmapped on drop, instead of going through the global
//! allocator: macOS's allocator keeps freed blocks of this size in a cache that still counts
//! towards the process footprint, so a process solving several games one after another held on
//! to the storage of earlier games (a batch of spots whose largest tree needs 2.0 GB peaked at
//! 3.1 GB). Mapping also gives lazily zeroed pages, like `calloc` on a fresh block.

use std::ops::{Deref, DerefMut};

#[cfg(unix)]
use std::ptr::NonNull;

#[cfg(feature = "bincode")]
use bincode::{de::Decoder, error::DecodeError, Decode};

/// Buffers at least this large are mapped from the operating system on Unix.
#[cfg(unix)]
const MAP_THRESHOLD: usize = 1 << 20;

/// Alignment of mapped buffers, as macOS's allocator places large blocks (packed 16 KiB-aligned
/// mappings solved slightly slower in A/B runs; the unused padding is unmapped again).
#[cfg(unix)]
const MAP_ALIGN: usize = 4 << 20;

/// A zero-initialized, fixed-length byte buffer.
#[derive(Default)]
pub(crate) struct StorageBuffer(Inner);

#[derive(Default)]
enum Inner {
    #[default]
    Empty,
    Heap(Vec<u8>),
    #[cfg(unix)]
    Mapped {
        ptr: NonNull<u8>,
        len: usize,
    },
}

// SAFETY: a `Mapped` buffer owns its mapping exclusively, like a `Vec<u8>` owns its allocation.
unsafe impl Send for StorageBuffer {}
unsafe impl Sync for StorageBuffer {}

impl StorageBuffer {
    /// Returns a buffer of `len` zero bytes.
    pub(crate) fn zeroed(len: usize) -> Self {
        if len == 0 {
            return Self(Inner::Empty);
        }
        #[cfg(unix)]
        if len >= MAP_THRESHOLD {
            if let Some(ptr) = map_zeroed(len) {
                return Self(Inner::Mapped { ptr, len });
            }
        }
        Self(Inner::Heap(vec![0; len]))
    }
}

#[cfg(unix)]
fn map_zeroed(len: usize) -> Option<NonNull<u8>> {
    let padded = len.checked_add(MAP_ALIGN)?;
    // SAFETY: an anonymous private mapping with no address hint creates new zeroed pages and
    // aliases no existing memory.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            padded,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return None;
    }
    // keep a `MAP_ALIGN`-aligned range of `len` bytes and give back the rest
    let base = base as usize;
    let start = (base + MAP_ALIGN - 1) & !(MAP_ALIGN - 1);
    let end = start + len;
    let page = page_size();
    let tail = (end + page - 1) & !(page - 1);
    // SAFETY: both ranges are page-aligned parts of the mapping above that are not used.
    unsafe {
        if start > base {
            libc::munmap(base as *mut libc::c_void, start - base);
        }
        if base + padded > tail {
            libc::munmap(tail as *mut libc::c_void, base + padded - tail);
        }
    }
    NonNull::new(start as *mut u8)
}

#[cfg(unix)]
fn page_size() -> usize {
    // SAFETY: `sysconf` has no preconditions.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

impl Drop for StorageBuffer {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Inner::Mapped { ptr, len } = self.0 {
            // SAFETY: the mapping was created by `map_zeroed` with this length and is unmapped
            // only here.
            unsafe { libc::munmap(ptr.as_ptr().cast(), len) };
        }
    }
}

impl Deref for StorageBuffer {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        match &self.0 {
            Inner::Empty => &[],
            Inner::Heap(vec) => vec,
            #[cfg(unix)]
            // SAFETY: the mapping is `len` bytes long, readable and lives as long as `self`.
            Inner::Mapped { ptr, len } => unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) },
        }
    }
}

impl DerefMut for StorageBuffer {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        match &mut self.0 {
            Inner::Empty => &mut [],
            Inner::Heap(vec) => vec,
            #[cfg(unix)]
            // SAFETY: as in `deref`, and `&mut self` guarantees exclusive access.
            Inner::Mapped { ptr, len } => unsafe {
                std::slice::from_raw_parts_mut(ptr.as_ptr(), *len)
            },
        }
    }
}

/// Decodes the length-prefixed bytes written by encoding the storage as a slice.
#[cfg(feature = "bincode")]
impl Decode for StorageBuffer {
    #[inline]
    fn decode<D: Decoder>(decoder: &mut D) -> Result<Self, DecodeError> {
        Ok(Self(Inner::Heap(Vec::decode(decoder)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeroed_buffers_are_zero_and_writable() {
        for len in [0, 1, 4096, 1 << 20, (1 << 20) + 3] {
            let mut buf = StorageBuffer::zeroed(len);
            assert_eq!(buf.len(), len);
            assert!(buf.iter().all(|&b| b == 0));
            buf.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
            assert!(buf.iter().enumerate().all(|(i, &b)| b == i as u8));
        }
    }

    #[cfg(unix)]
    #[test]
    fn large_buffers_are_mapped() {
        let buf = StorageBuffer::zeroed(MAP_THRESHOLD + 3);
        assert!(matches!(buf.0, Inner::Mapped { .. }));
        assert_eq!(buf.as_ptr() as usize % MAP_ALIGN, 0);
        let buf = StorageBuffer::zeroed(MAP_THRESHOLD - 1);
        assert!(matches!(buf.0, Inner::Heap(_)));
    }
}
