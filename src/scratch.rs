//! Thread-local scratch buffers for the temporary arrays of the recursive tree traversals.
//!
//! The traversals allocate a few arrays per node and free them before returning, so the
//! allocations of one thread always form a stack (also when rayon runs a stolen job while a frame
//! waits in `join`: the stolen job is a nested call and finishes first). [`ScratchBuf`] takes
//! its memory from a per-thread stack of large chunks instead of calling the global allocator
//! for every node.

use std::alloc::{self, Layout};
use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::mem::{self, MaybeUninit};
use std::slice;

const ALIGNMENT: usize = 16;
const CHUNK_SIZE: usize = 1 << 20; // 1 MiB

struct Chunk {
    base: *mut u8,
    size: usize,
}

impl Chunk {
    fn new(size: usize) -> Self {
        let layout = Layout::from_size_align(size, ALIGNMENT).unwrap();
        let base = unsafe { alloc::alloc(layout) };
        if base.is_null() {
            alloc::handle_alloc_error(layout);
        }
        Self { base, size }
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        let layout = Layout::from_size_align(self.size, ALIGNMENT).unwrap();
        unsafe { alloc::dealloc(self.base, layout) };
    }
}

/// Position of the stack top: chunk index and byte offset in that chunk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Top {
    chunk: usize,
    offset: usize,
}

struct ScratchStack {
    chunks: Vec<Chunk>,
    top: Top,
}

thread_local! {
    static SCRATCH: UnsafeCell<ScratchStack> = const {
        UnsafeCell::new(ScratchStack {
            chunks: Vec::new(),
            top: Top { chunk: 0, offset: 0 },
        })
    };
}

impl ScratchStack {
    #[inline]
    fn push(&mut self, size: usize) -> *mut u8 {
        let size = (size + ALIGNMENT - 1) & !(ALIGNMENT - 1);
        let Top { chunk, offset } = self.top;
        if chunk < self.chunks.len() && offset + size <= self.chunks[chunk].size {
            self.top.offset += size;
            return unsafe { self.chunks[chunk].base.add(offset) };
        }
        self.push_slow(size)
    }

    #[cold]
    fn push_slow(&mut self, size: usize) -> *mut u8 {
        // the current chunk is full (or does not exist yet): continue in the next one
        let chunk = if self.chunks.is_empty() {
            0
        } else {
            self.top.chunk + 1
        };
        if chunk == self.chunks.len() {
            self.chunks.push(Chunk::new(size.max(CHUNK_SIZE)));
        } else if self.chunks[chunk].size < size {
            // chunks above the top are unused, so a too small one can be replaced
            self.chunks[chunk] = Chunk::new(size.max(CHUNK_SIZE));
        }
        self.top = Top {
            chunk,
            offset: size,
        };
        self.chunks[chunk].base
    }
}

/// A temporary, uninitialized array of `len` elements of `T` taken from the thread-local scratch
/// stack. Buffers must be dropped in the reverse order of their creation on the creating thread
/// (enforced: dropping out of order panics); `ScratchBuf` is neither `Send` nor `Sync`.
pub(crate) struct ScratchBuf<T: Copy> {
    ptr: *mut T,
    len: usize,
    prev_top: Top,
    top: Top,
    _marker: PhantomData<T>,
}

impl<T: Copy> ScratchBuf<T> {
    /// Takes an uninitialized buffer of `len` elements.
    #[inline]
    pub(crate) fn new(len: usize) -> Self {
        const { assert!(mem::align_of::<T>() <= ALIGNMENT) };
        SCRATCH.with(|stack| {
            let stack = unsafe { &mut *stack.get() };
            let prev_top = stack.top;
            let ptr = stack.push(len * mem::size_of::<T>()) as *mut T;
            Self {
                ptr,
                len,
                prev_top,
                top: stack.top,
                _marker: PhantomData,
            }
        })
    }

    /// Returns the buffer as uninitialized elements.
    #[inline]
    pub(crate) fn uninit(&mut self) -> &mut [MaybeUninit<T>] {
        unsafe { slice::from_raw_parts_mut(self.ptr as *mut MaybeUninit<T>, self.len) }
    }

    /// Returns the buffer as initialized elements.
    ///
    /// # Safety
    /// All elements must have been written.
    #[inline]
    pub(crate) unsafe fn assume_init(&self) -> &[T] {
        slice::from_raw_parts(self.ptr, self.len)
    }

    /// Returns the buffer as initialized, mutable elements.
    ///
    /// # Safety
    /// All elements must have been written.
    #[inline]
    pub(crate) unsafe fn assume_init_mut(&mut self) -> &mut [T] {
        slice::from_raw_parts_mut(self.ptr, self.len)
    }
}

impl<T: Copy> Drop for ScratchBuf<T> {
    #[inline]
    fn drop(&mut self) {
        SCRATCH.with(|stack| {
            let stack = unsafe { &mut *stack.get() };
            assert_eq!(stack.top, self.top, "scratch buffers freed out of order");
            stack.top = self.prev_top;
        });
    }
}

/// An initialized scratch array (for example, a strategy computed from regrets).
pub(crate) struct ScratchVec<T: Copy>(ScratchBuf<T>);

impl<T: Copy> ScratchVec<T> {
    /// Wraps a buffer whose elements are all written.
    ///
    /// # Safety
    /// All elements of `buf` must have been written.
    #[inline]
    pub(crate) unsafe fn from_init(buf: ScratchBuf<T>) -> Self {
        Self(buf)
    }
}

impl<T: Copy> std::ops::Deref for ScratchVec<T> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        unsafe { self.0.assume_init() }
    }
}

impl<T: Copy> std::ops::DerefMut for ScratchVec<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        unsafe { self.0.assume_init_mut() }
    }
}

/// Frees the unused scratch memory of the current thread (all of it when no buffer is alive).
pub(crate) fn free_scratch() {
    SCRATCH.with(|stack| {
        let stack = unsafe { &mut *stack.get() };
        if stack.top
            == (Top {
                chunk: 0,
                offset: 0,
            })
        {
            stack.chunks = Vec::new();
        } else {
            // buffers of another solve on this thread are alive: keep their chunks
            stack.chunks.truncate(stack.top.chunk + 1);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifo_and_chunk_switch() {
        let mut a = ScratchBuf::<f32>::new(10);
        a.uninit().iter_mut().for_each(|x| {
            x.write(1.0);
        });
        {
            // larger than a chunk: forces a new chunk
            let mut b = ScratchBuf::<f64>::new(CHUNK_SIZE / 8 + 1);
            b.uninit()[0].write(2.0);
            let c = ScratchBuf::<u16>::new(3);
            assert_eq!(c.ptr as usize % ALIGNMENT, 0);
            drop(c);
            assert_eq!(unsafe { b.assume_init_mut()[0] }, 2.0);
        }
        // memory of `a` is untouched
        assert!(unsafe { a.assume_init() }.iter().all(|&x| x == 1.0));
        drop(a);
        free_scratch();
    }

    #[test]
    #[should_panic(expected = "out of order")]
    fn out_of_order_panics() {
        let a = ScratchBuf::<f32>::new(4);
        let b = ScratchBuf::<f32>::new(4);
        drop(a);
        drop(b);
    }
}
