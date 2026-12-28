//! Shared-memory frame presenter: a bounded ring of `wl_buffer`s over private memfd pools.
//!
//! This is the `wl_shm` presenter `flamewm-lock` used, moved here so the lock and the Wayland UI
//! backend present frames the same way. Protocol state stays with the caller: every call takes the
//! `QueueHandle`, and the caller implements `Dispatch` for `WlShmPool` and `WlBuffer`.

use std::os::unix::io::AsFd;

use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Dispatch, Proxy, QueueHandle};

/// Why a shared-memory buffer could not be made or written.
#[derive(Debug)]
pub enum ShmError {
    /// The geometry cannot hold a frame: zero, or too large for a pool.
    Paint(String),
    /// The shared-memory file or the protocol refused the pool.
    Protocol(String),
}

impl std::fmt::Display for ShmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Paint(message) => write!(f, "paint: {message}"),
            Self::Protocol(message) => write!(f, "shared memory: {message}"),
        }
    }
}

impl std::error::Error for ShmError {}

/// Number of buffers in one shm arena. Two are enough for a steady double-buffered repaint; the
/// third absorbs a compositor that holds the previous frame while the next is painted. Each surface
/// pins its current buffer until the compositor replaces it, so a geometry shared by more surfaces
/// than this defers frames until a release. No arena grows past this bound, so a slow compositor
/// defers frames instead of leaking buffers.
const BUFFERS_PER_ARENA: usize = 3;
/// Arenas kept before an idle one is recycled. Monitor hotplug can change the configured size
/// repeatedly without growing this cache without limit.
const MAX_BUFFER_ARENAS: usize = 4;

/// A bounded set of recyclable protocol objects. A slot is reserved from `acquire` until the
/// compositor's `release` event matches its token; a reserved slot is never handed out twice or
/// overwritten while the compositor may still read it.
#[derive(Debug)]
struct SlotRing<T> {
    tokens: Vec<T>,
    reserved: Vec<bool>,
    next: usize,
}

impl<T: PartialEq> SlotRing<T> {
    fn new(tokens: Vec<T>) -> Self {
        let len = tokens.len();
        Self {
            tokens,
            reserved: vec![false; len],
            next: 0,
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.tokens.len()
    }

    #[cfg(test)]
    fn is_reserved(&self, index: usize) -> bool {
        self.reserved[index]
    }

    /// Reserves the next free slot. `None` means every slot is still held by the compositor.
    fn acquire(&mut self) -> Option<usize> {
        let len = self.reserved.len();
        if len == 0 || self.reserved.iter().all(|&held| held) {
            return None;
        }
        for step in 0..len {
            let index = (self.next + step) % len;
            if !self.reserved[index] {
                self.reserved[index] = true;
                self.next = (index + 1) % len;
                return Some(index);
            }
        }
        None
    }

    /// Frees the slot whose token matches. Unknown tokens and releases of an already free slot are
    /// ignored. The token is the only identity, so a compliant compositor sends one release per
    /// attach; a duplicate sent after the slot was re-acquired cannot be told apart.
    fn release(&mut self, token: &T) -> bool {
        match self.tokens.iter().position(|held| held == token) {
            Some(index) if self.reserved[index] => {
                self.reserved[index] = false;
                true
            }
            _ => false,
        }
    }

    /// Frees a reserved slot when a write failed before the frame was committed.
    fn release_index(&mut self, index: usize) -> bool {
        if index < self.reserved.len() && self.reserved[index] {
            self.reserved[index] = false;
            true
        } else {
            false
        }
    }

    /// Whether `acquire` would hand out a slot.
    #[cfg(test)]
    fn has_free(&self) -> bool {
        self.reserved.contains(&false)
    }

    fn all_free(&self) -> bool {
        self.reserved.iter().all(|&held| !held)
    }
}

/// One private shm file, one pool, and a fixed ring of buffers into disjoint offsets of it.
struct BufferArena {
    width: u32,
    height: u32,
    bytes_per_buffer: usize,
    file: std::fs::File,
    pool: WlShmPool,
    buffers: Vec<WlBuffer>,
    slots: SlotRing<ObjectId>,
}

impl Drop for BufferArena {
    /// Destroys the buffers, then the pool. The compositor keeps the pool's mapping until the pool is
    /// destroyed, so dropping an arena without this would leak its shared memory until the client exits.
    fn drop(&mut self) {
        for buffer in &self.buffers {
            buffer.destroy();
        }
        self.pool.destroy();
    }
}

pub struct AcquiredSlot {
    arena: usize,
    index: usize,
    pub buffer: WlBuffer,
}

#[derive(Default)]
pub struct BufferCache {
    arenas: Vec<BufferArena>,
    /// A repaint was skipped because every buffer was busy; a release must retry it.
    pub deferred: bool,
}

impl BufferCache {
    /// Reserves a buffer for `width` x `height`, reusing the arena for that geometry. At the arena
    /// cap only a fully released arena is recycled; if nothing can be freed the frame is deferred.
    /// The cache never grows past
    /// `MAX_BUFFER_ARENAS` * `BUFFERS_PER_ARENA`.
    pub fn acquire<D>(
        &mut self,
        shm: &WlShm,
        qh: &QueueHandle<D>,
        width: u32,
        height: u32,
    ) -> Result<Option<AcquiredSlot>, ShmError>
    where
        D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
        let mut arena = self
            .arenas
            .iter()
            .position(|entry| entry.width == width && entry.height == height);
        if arena.is_none() {
            if self.arenas.len() < MAX_BUFFER_ARENAS {
                self.arenas.push(Self::new_arena(shm, qh, width, height)?);
                arena = Some(self.arenas.len() - 1);
            } else if let Some(index) = self.arenas.iter().position(|entry| entry.slots.all_free())
            {
                // Only a fully released arena may be destroyed; its buffers no longer back a
                // committed frame and no late release event can arrive for them.
                // Build the replacement first: if it fails, the old arena stays intact and
                // registered instead of a destroyed one that a later lookup could still match.
                let fresh = Self::new_arena(shm, qh, width, height)?;
                // Assigning drops the old arena, which destroys its protocol objects.
                self.arenas[index] = fresh;
                arena = Some(index);
            }
        }
        let Some(index) = arena else {
            self.deferred = true;
            return Ok(None);
        };
        let entry = &mut self.arenas[index];
        if let Some(slot) = entry.slots.acquire() {
            return Ok(Some(AcquiredSlot {
                arena: index,
                index: slot,
                buffer: entry.buffers[slot].clone(),
            }));
        }
        self.deferred = true;
        Ok(None)
    }

    fn new_arena<D>(
        shm: &WlShm,
        qh: &QueueHandle<D>,
        width: u32,
        height: u32,
    ) -> Result<BufferArena, ShmError>
    where
        D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| ShmError::Paint("surface stride overflow".to_string()))?;
        let per_buffer = usize::try_from(stride)
            .ok()
            .and_then(|stride| stride.checked_mul(height as usize))
            .ok_or_else(|| ShmError::Paint("surface buffer size overflow".to_string()))?;
        let total = per_buffer
            .checked_mul(BUFFERS_PER_ARENA)
            .ok_or_else(|| ShmError::Paint("shm pool size overflow".to_string()))?;
        if stride > i32::MAX as u32 || total > i32::MAX as usize {
            return Err(ShmError::Paint("shm pool too large".to_string()));
        }
        let file = shm_file(total).map_err(|error| ShmError::Protocol(error.to_string()))?;
        let pool = shm.create_pool(file.as_fd(), total as i32, qh, ());
        let mut buffers = Vec::with_capacity(BUFFERS_PER_ARENA);
        let mut tokens = Vec::with_capacity(BUFFERS_PER_ARENA);
        for index in 0..BUFFERS_PER_ARENA {
            let buffer = pool.create_buffer(
                (index * per_buffer) as i32,
                width as i32,
                height as i32,
                stride as i32,
                // `Argb8888` is little-endian B, G, R, A; `write` converts the painter's RGBA
                // while copying. Unlike `Abgr8888`, every compositor must offer this format.
                Format::Argb8888,
                qh,
                (),
            );
            tokens.push(buffer.id());
            buffers.push(buffer);
        }
        Ok(BufferArena {
            width,
            height,
            bytes_per_buffer: per_buffer,
            file,
            pool,
            buffers,
            slots: SlotRing::new(tokens),
        })
    }

    /// Writes the painter's straight RGBA bytes into the reserved slot as `wl_shm` ARGB8888. The
    /// channel swap runs per small chunk on the stack, so the frame is read once and the caller's
    /// pixels are left untouched (they may be shared with the screensaver frame pool).
    pub fn write(&self, slot: &AcquiredSlot, rgba: &[u8]) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        let arena = &self.arenas[slot.arena];
        if rgba.len() != arena.bytes_per_buffer {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "shm frame size mismatch",
            ));
        }
        let mut offset = (slot.index * arena.bytes_per_buffer) as u64;
        let mut scratch = [0_u8; CONVERT_CHUNK_BYTES];
        // Every chunk length is a multiple of four: the frame length is `width * height * 4`, and
        // the chunk size is too.
        for chunk in rgba.chunks(CONVERT_CHUNK_BYTES) {
            let converted = &mut scratch[..chunk.len()];
            rgba_to_argb8888(chunk, converted);
            let mut rest: &[u8] = converted;
            while !rest.is_empty() {
                let written = arena.file.write_at(rest, offset)?;
                if written == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "short shm write",
                    ));
                }
                offset += written as u64;
                rest = &rest[written..];
            }
        }
        Ok(())
    }

    pub fn release_acquired(&mut self, slot: &AcquiredSlot) {
        self.arenas[slot.arena].slots.release_index(slot.index);
    }

    /// Handles `wl_buffer.release`: returns true when a reserved slot became free.
    pub fn release(&mut self, buffer: &WlBuffer) -> bool {
        let id = buffer.id();
        self.arenas.iter_mut().any(|arena| arena.slots.release(&id))
    }
}

/// Stack staging size for the channel swap in `BufferCache::write`. A multiple of four.
const CONVERT_CHUNK_BYTES: usize = 16 * 1024;

/// Reorders the painter's straight `R, G, B, A` bytes from `src` into the `B, G, R, A` bytes of
/// `wl_shm` `Argb8888` in `dst`, which must be the same length. Writing them unchanged swaps red
/// and blue on screen.
pub fn rgba_to_argb8888(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        *d = [s[2], s[1], s[0], s[3]];
    }
}

/// A private anonymous file for one shm buffer. A memfd has no path, so nothing is created in
/// the shared temp directory: no name for another local user to pre-create or race, and nothing
/// is left behind on a crash. The descriptor is close-on-exec.
fn shm_file(len: usize) -> std::io::Result<std::fs::File> {
    let fd = rustix::fs::memfd_create(c"flamewm-shm", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(std::io::Error::from)?;
    let file = std::fs::File::from(fd);
    file.set_len(len as u64)?;
    Ok(file)
}

/// Whether a configured size can hold a frame. A zero dimension has no pixels, and a shm pool of
/// size zero is invalid, so such a configure is neither acked nor painted.
#[must_use]
pub fn paintable(width: u32, height: u32) -> bool {
    width > 0 && height > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn painter_rgba_bytes_become_wayland_argb8888_bytes() {
        let rgba = [10_u8, 20, 30, 255, 1, 2, 3, 4];
        let mut argb = [0_u8; 8];
        super::rgba_to_argb8888(&rgba, &mut argb);
        assert_eq!(argb, [30, 20, 10, 255, 3, 2, 1, 4]);
        // The source is left as the painter wrote it: shared frames are not swapped in place.
        assert_eq!(rgba, [10, 20, 30, 255, 1, 2, 3, 4]);
    }

    #[test]
    fn the_slot_ring_never_hands_out_a_busy_buffer() {
        let mut ring = super::SlotRing::new([10_u32, 11, 12].to_vec());
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.acquire(), Some(0));
        assert_eq!(ring.acquire(), Some(1));
        assert_eq!(ring.acquire(), Some(2));
        assert_eq!(
            ring.acquire(),
            None,
            "a bounded ring cannot grow while the compositor holds every buffer"
        );
        assert_eq!(ring.len(), 3, "the bound holds across failed acquisitions");
        assert!(!ring.release(&99), "an unknown release is ignored");
        assert!(ring.release(&11), "release matches the protocol token");
        assert_eq!(ring.acquire(), Some(1), "the released slot is reused");
        assert!(ring.release(&11));
        assert!(
            !ring.release(&11),
            "a release of an already free slot is ignored"
        );
        assert!(!ring.is_reserved(1));
    }

    #[test]
    fn only_a_fully_released_arena_can_be_recycled() {
        let mut ring = super::SlotRing::new([1_u32, 2].to_vec());
        assert!(ring.all_free());
        let first = ring.acquire().expect("first slot");
        let second = ring.acquire().expect("second slot");
        assert!(!ring.all_free());
        assert!(ring.release_index(first));
        assert!(!ring.all_free(), "one free slot among reserved is not idle");
        assert!(!ring.release_index(first), "freeing twice has no effect");
        assert!(ring.release_index(second));
        assert!(ring.all_free());
    }

    #[test]
    fn a_full_arena_has_no_slot_for_another_surface_until_one_is_released() {
        let mut ring = super::SlotRing::new([1_u32, 2, 3].to_vec());
        // Three surfaces each pin their current buffer: nothing is left for a fourth repaint.
        for _ in 0..3 {
            assert!(ring.acquire().is_some());
        }
        assert!(!ring.has_free(), "every slot is pinned by a surface");
        assert!(ring.release(&2));
        assert!(ring.has_free(), "one replaced buffer frees a slot");
    }

    #[test]
    fn a_zero_sized_lock_surface_is_never_painted() {
        assert!(!paintable(0, 0));
        assert!(!paintable(0, 1080), "an empty row has no pixels");
        assert!(!paintable(1920, 0), "an empty column has no pixels");
        assert!(paintable(1, 1));
    }
}
