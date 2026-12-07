//! The memory of one script engine, in blocks of its own, so that all of it can be put back as it was at a moment
//! kept (`keep`, `restore`). Every byte the engine holds is in `chunks` or in a block of `large`, nowhere else:
//! the engine asks for all its memory through the allocator it is made with (`Arena`), its runtime included.
//!
//! Small blocks are cut from chunks and go back to a list for their size; nothing is joined again, since a
//! `restore` makes the whole of it new after every run. A large block is an allocation of its own, given back to
//! the system as soon as the engine lets go of it. Once the heap is kept, so is every block of more than `OWN`:
//! what a run gives back of those is the system's to use again for any size, not only for its own, so that a run
//! whose blocks change size as it goes does not run out of room with little in use.

use rquickjs::allocator::Allocator;
use std::alloc::{self, Layout};
use std::cell::UnsafeCell;
use std::ptr::{self, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const ALIGN: usize = 16;
/// Before every block: the room it has, and how much of it was asked for (to the next 16). An allocation of its
/// own has `MINE` set in `room`.
#[repr(C)]
struct Head {
    room: usize,
    asked: usize,
}
const HEAD: usize = size_of::<Head>();
/// Before a large block's head: its place among the large blocks.
#[repr(C)]
struct Link {
    prev: *mut Link,
    next: *mut Link,
}
const LINK: usize = size_of::<Link>();
const CHUNK: usize = 1 << 20;
/// Up to here a block's room goes by 16; from here to `LARGE`, four sizes to a doubling.
const FINE: usize = 1024;
/// A block of more than this is an allocation of its own.
const LARGE: usize = 256 * 1024;
/// Once the heap is kept, a block of more than this is an allocation of its own too.
const OWN: usize = 256;
/// The bit of a block's room that says it is an allocation of its own (rooms are multiples of 16).
const MINE: usize = 1;
const CLASSES: usize = FINE / 16 + 4 * 8;

/// The list a block of `n` bytes (a multiple of 16, at most `LARGE`) is of, and the room such a block has.
fn class_of(n: usize) -> (usize, usize) {
    if n <= FINE {
        return (n / 16 - 1, n);
    }
    let k = (n - 1).ilog2() as usize;
    let step = 1 << (k - 2);
    let room = n.next_multiple_of(step);
    (FINE / 16 + (k - 10) * 4 + (room - (1 << k)) / step - 1, room)
}

/// Where small blocks are cut next, and the blocks given back, by size.
#[derive(Clone, Copy)]
struct Small {
    at: *mut u8,
    end: *mut u8,
    free: [*mut u8; CLASSES],
}

struct Chunk {
    base: *mut u8,
    used: usize,
}

struct Kept {
    small: Small,
    image: Vec<Box<[u8]>>,
}

/// At most how many of the chunks a run took over the kept ones stay with the heap for the next run (`restore`),
/// 32 MB: asked of the system again each time, a run that makes much begins by waiting for pages the last one had.
/// Only what the last run took stays: every thread with an engine has a heap, and one whose runs make little is not
/// to hold what one big run once took.
const SPARE: usize = 32;

/// The most chunks the heaps of all threads keep for their next runs together (`SPARE`), 256 MB: a thread that ran
/// a big function and then does other work for long keeps what it took, and many such threads would add up.
const SPARE_ALL: usize = 256;
static SPARES: AtomicUsize = AtomicUsize::new(0);

/// How much the heaps of all threads gave the system back since glibc was last asked to let go of what it holds
/// free, 64 MB: blocks given back stay with glibc's arenas, and once runs keep their memory most blocks of a big one
/// are the system's (`OWN`), so a few big runs left the program holding hundreds of MB for good.
const TRIM: usize = 64 << 20;
static GIVEN: AtomicUsize = AtomicUsize::new(0);

fn given(n: usize) {
    if n > 0 && GIVEN.fetch_add(n, Ordering::Relaxed) + n >= TRIM && GIVEN.swap(0, Ordering::Relaxed) >= TRIM {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        unsafe {
            libc::malloc_trim(0);
        }
    }
}

/// See the module.
pub struct Heap {
    small: Small,
    chunks: Vec<Chunk>,
    large: *mut Link,
    /// What the chunks and the large blocks take together, and the most they may.
    held: usize,
    bound: usize,
    kept: Option<Kept>,
    /// Chunks no run holds anything in, the next to cut from (`SPARE`). Not counted in `held` until one is.
    spare: Vec<*mut u8>,
    /// How many spare chunks all heaps keep (`SPARE_ALL`): `SPARES`, but for a test's heaps.
    spares: &'static AtomicUsize,
    /// What it gave the system back since it last said so (`given`).
    gave: usize,
    /// How many chunks were asked of the system.
    #[cfg(test)]
    asked: usize,
}

/// Spare chunks let go: the system's again. How many bytes that gave back.
fn free_spares(spares: &AtomicUsize, spare: &mut Vec<*mut u8>) -> usize {
    let gave = spare.len() * CHUNK;
    spares.fetch_sub(spare.len(), Ordering::Relaxed);
    for base in spare.drain(..) {
        unsafe { alloc::dealloc(base, chunk_layout()) };
    }
    gave
}

fn chunk_layout() -> Layout {
    Layout::from_size_align(CHUNK, ALIGN).unwrap()
}

fn large_layout(room: usize) -> Option<Layout> {
    Layout::from_size_align(room.checked_add(HEAD + LINK)?, ALIGN).ok()
}

impl Heap {
    pub fn shared() -> Rc<UnsafeCell<Heap>> {
        Rc::new(UnsafeCell::new(Heap {
            small: Small { at: null_mut(), end: null_mut(), free: [null_mut(); CLASSES] },
            chunks: Vec::new(),
            large: null_mut(),
            held: 0,
            bound: usize::MAX,
            kept: None,
            spare: Vec::new(),
            spares: &SPARES,
            gave: 0,
            #[cfg(test)]
            asked: 0,
        }))
    }

    /// The room of the block at `p`, and whether it is an allocation of its own.
    unsafe fn room(p: *mut u8) -> (usize, bool) {
        let room = unsafe { (*Self::head(p)).room };
        (room & !MINE, room & MINE != 0)
    }

    /// Whether a block of `n` bytes (a multiple of 16) is an allocation of its own.
    fn own(&self, n: usize) -> bool {
        n > LARGE || (n > OWN && self.kept.is_some())
    }

    /// The most the engine may hold from now on, whatever it has given back for use again: asking for more is
    /// refused, which the engine tells its script as memory run out.
    pub fn bound(&mut self, most: usize) {
        self.bound = most;
    }

    /// What the chunks and the large blocks take together.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.held
    }

    /// Whether the 8 bytes at `at` are in use in a chunk.
    pub fn holds(&self, at: usize) -> bool {
        let last = self.chunks.len().wrapping_sub(1);
        self.chunks.iter().enumerate().any(|(i, c)| {
            let used = if i == last { self.small.at as usize - c.base as usize } else { c.used };
            at >= c.base as usize && at + 8 <= c.base as usize + used
        })
    }

    unsafe fn head(p: *mut u8) -> *mut Head {
        unsafe { p.sub(HEAD) as *mut Head }
    }

    unsafe fn take(&mut self, size: usize, zeroed: bool) -> *mut u8 {
        let Some(n) = size.max(1).checked_next_multiple_of(ALIGN) else { return null_mut() };
        unsafe {
            if self.own(n) {
                let Some(layout) = large_layout(n) else { return null_mut() };
                if self.held.saturating_add(layout.size()) > self.bound {
                    return null_mut();
                }
                let base = if zeroed { alloc::alloc_zeroed(layout) } else { alloc::alloc(layout) };
                if base.is_null() {
                    return null_mut();
                }
                self.held += layout.size();
                self.link(base as *mut Link);
                let head = base.add(LINK) as *mut Head;
                head.write(Head { room: n | MINE, asked: n });
                return base.add(LINK + HEAD);
            }
            let (class, room) = class_of(n);
            let mut p = self.small.free[class];
            if !p.is_null() {
                self.small.free[class] = *(p as *mut *mut u8);
            } else {
                let need = HEAD + room;
                if (self.small.end as usize - self.small.at as usize) < need && !self.grow() {
                    return null_mut();
                }
                (*(self.small.at as *mut Head)).room = room;
                p = self.small.at.add(HEAD);
                self.small.at = self.small.at.add(need);
            }
            (*Self::head(p)).asked = n;
            if zeroed {
                ptr::write_bytes(p, 0, n);
            }
            p
        }
    }

    /// A new chunk to cut from. What was left of the last one is not used again before the next `restore`.
    // ponytail: the tail of a chunk is lost (under 256 KB, far less on average); cut it into blocks if it shows.
    unsafe fn grow(&mut self) -> bool {
        if self.held.saturating_add(CHUNK) > self.bound {
            return false;
        }
        if let Some(last) = self.chunks.last_mut() {
            last.used = self.small.at as usize - last.base as usize;
        }
        let base = match self.spare.pop() {
            Some(base) => {
                self.spares.fetch_sub(1, Ordering::Relaxed);
                base
            }
            None => {
                // Until it is kept, the heap is read as bytes (`bytes`): none of them may be memory nothing was
                // written to.
                let base = unsafe { if self.kept.is_none() { alloc::alloc_zeroed(chunk_layout()) } else { alloc::alloc(chunk_layout()) } };
                if base.is_null() {
                    return false;
                }
                #[cfg(test)]
                {
                    self.asked += 1;
                }
                base
            }
        };
        self.held += CHUNK;
        self.chunks.push(Chunk { base, used: 0 });
        self.small.at = base;
        self.small.end = unsafe { base.add(CHUNK) };
        true
    }

    unsafe fn link(&mut self, link: *mut Link) {
        unsafe {
            link.write(Link { prev: null_mut(), next: self.large });
            if !self.large.is_null() {
                (*self.large).prev = link;
            }
        }
        self.large = link;
    }

    unsafe fn unlink(&mut self, link: *mut Link) {
        unsafe {
            let Link { prev, next } = link.read();
            if prev.is_null() { self.large = next } else { (*prev).next = next }
            if !next.is_null() {
                (*next).prev = prev;
            }
        }
    }

    unsafe fn give(&mut self, p: *mut u8) {
        unsafe {
            let (room, own) = Self::room(p);
            if own {
                let link = p.sub(HEAD + LINK) as *mut Link;
                self.unlink(link);
                let layout = large_layout(room).unwrap();
                self.held -= layout.size();
                self.gave += layout.size();
                alloc::dealloc(link as *mut u8, layout);
            } else {
                let class = class_of(room).0;
                *(p as *mut *mut u8) = self.small.free[class];
                self.small.free[class] = p;
            }
        }
    }

    unsafe fn again(&mut self, p: *mut u8, size: usize) -> *mut u8 {
        let Some(n) = size.max(1).checked_next_multiple_of(ALIGN) else { return null_mut() };
        unsafe {
            let head = Self::head(p);
            let asked = (*head).asked;
            let (room, own) = Self::room(p);
            if own && self.own(n) {
                // Stays a block of its own: the system moves it, or lets it grow where it is.
                let (Some(old), Some(new)) = (large_layout(room), large_layout(n)) else { return null_mut() };
                if (self.held - old.size()).saturating_add(new.size()) > self.bound {
                    return null_mut();
                }
                let link = p.sub(HEAD + LINK) as *mut Link;
                self.unlink(link);
                let base = alloc::realloc(link as *mut u8, old, new.size());
                if base.is_null() {
                    self.link(link);
                    return null_mut();
                }
                self.held = self.held - old.size() + new.size();
                self.link(base as *mut Link);
                (base.add(LINK) as *mut Head).write(Head { room: n | MINE, asked: n });
                return base.add(LINK + HEAD);
            }
            if !own && n <= room {
                (*head).asked = n;
                return p;
            }
            let q = self.take(size, false);
            if q.is_null() {
                return null_mut();
            }
            ptr::copy_nonoverlapping(p, q, asked.min(n));
            self.give(p);
            q
        }
    }

    /// Every byte in use in the chunks, with where it is. For a heap not kept yet: its chunks were given zeroed.
    pub fn bytes(&self) -> Vec<(usize, Vec<u8>)> {
        let last = self.chunks.len().wrapping_sub(1);
        self.chunks.iter().enumerate().map(|(i, c)| {
            let used = if i == last { self.small.at as usize - c.base as usize } else { c.used };
            (c.base as usize, unsafe { std::slice::from_raw_parts(c.base, used) }.to_vec())
        }).collect()
    }

    /// The 8-byte words that are not as `before` had them: `None` when the chunks are not the ones `before` saw.
    pub fn words_changed(&self, before: &[(usize, Vec<u8>)]) -> Option<Vec<usize>> {
        let now = self.bytes();
        if now.len() != before.len() {
            return None;
        }
        let mut words = Vec::new();
        for ((base, a), (was, b)) in now.iter().zip(before) {
            if base != was || a.len() != b.len() {
                return None;
            }
            for i in (0..a.len()).filter(|&i| a[i] != b[i]) {
                let at = (base + i) & !7;
                if words.last() != Some(&at) {
                    words.push(at);
                }
            }
        }
        Some(words)
    }

    /// Keeps the engine's memory as it is now, for `restore`. `false`, and nothing kept, when it holds a large
    /// block (those are not kept).
    pub fn keep(&mut self) -> bool {
        if !self.large.is_null() {
            return false;
        }
        let image = self.bytes().into_iter().map(|(_, bytes)| bytes.into_boxed_slice()).collect();
        self.kept = Some(Kept { small: self.small, image });
        true
    }

    /// Puts the engine's memory back as `keep` saw it, byte for byte, and gives the system back what it took
    /// since, but for the chunks this run cut from (`SPARE` at most), which the next run cuts from first. Whoever
    /// calls it holds nothing of the engine's that was made since: no value, no context in use.
    pub fn restore(&mut self) {
        let Some(kept) = &self.kept else { return };
        let mut gave = std::mem::take(&mut self.gave);
        unsafe {
            while !self.large.is_null() {
                let link = self.large;
                self.large = (*link).next;
                let room = (*(link.add(1) as *mut Head)).room & !MINE;
                alloc::dealloc(link as *mut u8, large_layout(room).unwrap());
                gave += room;
            }
            // What the run before left and this one did not need.
            gave += free_spares(self.spares, &mut self.spare);
            for c in self.chunks.drain(kept.image.len()..) {
                let base = c.base;
                // One more kept by all heaps, if they may.
                let room = self.spare.len() < SPARE && self.spares.fetch_add(1, Ordering::Relaxed) < SPARE_ALL;
                if !room && self.spare.len() < SPARE {
                    self.spares.fetch_sub(1, Ordering::Relaxed);
                }
                if room {
                    // Nothing the engine may still point at, as the kept chunks' ends below.
                    #[cfg(debug_assertions)]
                    ptr::write_bytes(base, 0xA5, CHUNK);
                    self.spare.push(base);
                } else {
                    alloc::dealloc(base, chunk_layout());
                    gave += CHUNK;
                }
            }
            for (c, image) in self.chunks.iter_mut().zip(&kept.image) {
                ptr::copy_nonoverlapping(image.as_ptr(), c.base, image.len());
                c.used = image.len();
                // What a run left past the kept part is nothing the engine may still point at.
                #[cfg(debug_assertions)]
                ptr::write_bytes(c.base.add(image.len()), 0xA5, CHUNK - image.len());
            }
        }
        self.small = kept.small;
        self.held = self.chunks.len() * CHUNK;
        given(gave);
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        unsafe {
            while !self.large.is_null() {
                let link = self.large;
                self.large = (*link).next;
                let room = (*(link.add(1) as *mut Head)).room & !MINE;
                alloc::dealloc(link as *mut u8, large_layout(room).unwrap());
            }
            for base in self.chunks.drain(..).map(|c| c.base) {
                alloc::dealloc(base, chunk_layout());
            }
            given(self.gave + free_spares(self.spares, &mut self.spare));
        }
    }
}

/// The allocator an engine is made with: its `Heap`, which whoever made the engine holds too.
pub struct Arena(pub Rc<UnsafeCell<Heap>>);


// SAFETY: blocks are 16-aligned, hold at least what was asked, and `usable_size` is what the block's head says
// was asked, never more than its room.
unsafe impl Allocator for Arena {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        unsafe { (*self.0.get()).take(size, false) }
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        match count.checked_mul(size) {
            Some(n) => unsafe { (*self.0.get()).take(n, true) },
            None => null_mut(),
        }
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if !ptr.is_null() {
            unsafe { (*self.0.get()).give(ptr) }
        }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        unsafe {
            if ptr.is_null() {
                (*self.0.get()).take(new_size, false)
            } else {
                (*self.0.get()).again(ptr, new_size)
            }
        }
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        unsafe { (*Heap::head(ptr)).asked }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(p: *mut u8, n: usize, with: u8) {
        unsafe { ptr::write_bytes(p, with, n) }
    }

    fn all(p: *mut u8, n: usize, with: u8) -> bool {
        unsafe { std::slice::from_raw_parts(p, n) }.iter().all(|&b| b == with)
    }

    #[test]
    fn a_size_has_room_for_itself_in_a_list_of_its_own() {
        let mut last = (0, 0);
        for n in (16..=LARGE).step_by(16) {
            let (class, room) = class_of(n);
            assert!(room >= n && class < CLASSES && room <= n + n / 4 + 16, "{n}: class {class}, room {room}");
            assert!(class == last.0 && room == last.1 || class == last.0 + 1 && room > last.1 || n == 16, "{n} follows {last:?}: ({class}, {room})");
            assert_eq!(class_of(room), (class, room), "a block's room names its list");
            last = (class, room);
        }
        assert_eq!(last.0, CLASSES - 1);
    }

    #[test]
    fn blocks_keep_what_is_written_through_every_take_give_and_change_of_size() {
        takes_gives_and_changes(false);
        // Kept, blocks over `OWN` are allocations of their own: between the two kinds too.
        takes_gives_and_changes(true);
    }

    fn takes_gives_and_changes(kept: bool) {
        let heap = Heap::shared();
        let mut arena = Arena(heap.clone());
        if kept {
            fill(arena.alloc(64), 64, 1);
            assert!(unsafe { &mut *heap.get() }.keep());
        }
        // What is out: where, how much, and the byte it is filled with.
        let mut out: Vec<(*mut u8, usize, u8)> = Vec::new();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move |below: usize| {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % below
        };
        for round in 0..20_000 {
            let size = match next(10) { 0 => 1 + next(600_000), 1..=3 => 1 + next(5000), _ => 1 + next(200) };
            let with = round as u8;
            match next(3) {
                0 if !out.is_empty() => {
                    let (p, n, was) = out.swap_remove(next(out.len()));
                    assert!(all(p, n, was), "round {round}: a block of {n} was written over");
                    unsafe { arena.dealloc(p) };
                }
                1 if !out.is_empty() => {
                    let i = next(out.len());
                    let (p, n, was) = out[i];
                    let q = unsafe { arena.realloc(p, size) };
                    assert!(!q.is_null() && (q as usize).is_multiple_of(ALIGN));
                    assert!(all(q, n.min(size), was), "round {round}: {n} -> {size} lost what it held");
                    assert!(unsafe { Arena::usable_size(q) } >= size);
                    fill(q, size, with);
                    out[i] = (q, size, with);
                }
                _ => {
                    let zeroed = next(2) == 0;
                    let p = if zeroed { arena.calloc(1, size) } else { arena.alloc(size) };
                    assert!(!p.is_null() && (p as usize).is_multiple_of(ALIGN));
                    assert!(!zeroed || all(p, size, 0), "round {round}: calloc of {size} is not all zero");
                    let usable = unsafe { Arena::usable_size(p) };
                    assert!(usable >= size && usable < size + ALIGN, "what is told as usable is what was asked, to the next 16");
                    fill(p, size, with);
                    out.push((p, size, with));
                }
            }
        }
        for (p, n, was) in out.drain(..) {
            assert!(all(p, n, was));
            unsafe { arena.dealloc(p) };
        }
        let heap = unsafe { &*heap.get() };
        assert!(heap.large.is_null(), "every large block went back to the system");
        assert_eq!(heap.held, heap.chunks.len() * CHUNK);
    }

    #[test]
    fn once_kept_blocks_that_change_size_as_a_run_goes_do_not_run_it_out_of_room() {
        let heap = Heap::shared();
        let mut arena = Arena(heap.clone());
        let h = || unsafe { &mut *heap.get() };
        fill(arena.alloc(64), 64, 1);
        assert!(h().keep());
        let held = h().held();
        h().bound(held + 8 * CHUNK);
        // As in `it_takes_no_more_than_its_bound_whatever_was_given_back`, which a heap not kept refuses: each lot
        // given back is of use to the next, whatever its size.
        for size in (300..LARGE).step_by(4096) {
            let lot: Vec<*mut u8> = (0..2 * CHUNK / size).map(|_| arena.alloc(size)).collect();
            assert!(lot.iter().all(|p| !p.is_null()), "{size} refused, with {} held", h().held());
            lot.into_iter().for_each(|p| unsafe { arena.dealloc(p) });
            assert_eq!(h().held(), held, "{size}: what was given back is not held");
        }
        // Small ones are still cut from the chunks, and all of it goes back with the run.
        let small: Vec<*mut u8> = (0..1000).map(|_| arena.alloc(OWN)).collect();
        assert!(h().large.is_null() && small.iter().all(|p| h().holds(*p as usize)));
        let own = arena.alloc(OWN + 1);
        assert!(!h().large.is_null() && !h().holds(own as usize));
        h().restore();
        assert!(h().large.is_null() && h().held() == held);
    }

    #[test]
    fn the_spare_chunks_of_all_heaps_are_no_more_than_so_many() {
        let heap = Heap::shared();
        let mut arena = Arena(heap.clone());
        let h = || unsafe { &mut *heap.get() };
        // As if other threads' heaps kept all but two.
        let spares: &'static AtomicUsize = Box::leak(Box::new(AtomicUsize::new(SPARE_ALL - 2)));
        h().spares = spares;
        fill(arena.alloc(64), 64, 1);
        assert!(h().keep());
        let run = |arena: &mut Arena| (0..5 * CHUNK / 256).map(|_| arena.alloc(240)).collect::<Vec<_>>();
        run(&mut arena);
        h().restore();
        assert_eq!((h().spare.len(), spares.load(Ordering::Relaxed)), (2, SPARE_ALL), "two kept, the rest given back");
        // Taken again by a run, let go by one that did not need them, and by the heap going.
        run(&mut arena);
        assert_eq!(spares.load(Ordering::Relaxed), SPARE_ALL - 2);
        h().restore();
        assert_eq!(spares.load(Ordering::Relaxed), SPARE_ALL);
        arena.alloc(64);
        h().restore();
        assert_eq!((h().spare.len(), spares.load(Ordering::Relaxed)), (0, SPARE_ALL - 2));
        run(&mut arena);
        h().restore();
        drop(arena);
        drop(heap);
        assert_eq!(spares.load(Ordering::Relaxed), SPARE_ALL - 2);
    }

    #[test]
    fn the_chunks_a_run_took_are_the_next_run_s_and_no_more_than_so_many_stay() {
        let heap = Heap::shared();
        let mut arena = Arena(heap.clone());
        let h = || unsafe { &mut *heap.get() };
        fill(arena.alloc(64), 64, 1);
        assert!(h().keep());
        let (held, asked) = (h().held(), h().asked);
        // Five chunks' worth and a little, of blocks cut from chunks (not over `OWN`): the same again asks the
        // system for nothing.
        let run = |arena: &mut Arena| (0..5 * CHUNK / 256 + 9).map(|_| arena.alloc(240)).collect::<Vec<_>>();
        let first = run(&mut arena);
        let took = h().asked - asked;
        assert!(took >= 5, "{took}");
        h().restore();
        assert_eq!((h().held(), h().spare.len()), (held, took), "not held, and kept for the next run");
        let again = run(&mut arena);
        assert_eq!(h().asked - asked, took, "the second run asked the system for no chunk");
        assert!(first.len() == again.len() && again.iter().all(|p| !p.is_null()));
        assert_eq!(h().held(), held + took * CHUNK, "a chunk in use counts");
        h().restore();
        // A run that took more than stay: the rest goes back to the system.
        let many: Vec<*mut u8> = (0..(SPARE + 6) * CHUNK / 256).map(|_| arena.alloc(240)).collect();
        assert!(many.iter().all(|p| !p.is_null()));
        h().restore();
        assert_eq!((h().held(), h().spare.len()), (held, SPARE));
        // A run that takes less leaves that much and no more: a thread whose runs make little holds little.
        let two: Vec<*mut u8> = (0..2 * CHUNK / 256 + 9).map(|_| arena.alloc(240)).collect();
        assert!(two.iter().all(|p| !p.is_null()));
        let took = h().chunks.len() - 1;
        assert!((2..=3).contains(&took), "{took}");
        h().restore();
        assert_eq!((h().held(), h().spare.len()), (held, took));
        arena.alloc(64);
        h().restore();
        assert_eq!((h().held(), h().spare.len()), (held, 0), "a run that took no chunk leaves none waiting");
    }

    #[test]
    fn a_kept_heap_comes_back_byte_for_byte_and_gives_back_what_was_taken_since() {
        let heap = Heap::shared();
        let mut arena = Arena(heap.clone());
        let h = || unsafe { &mut *heap.get() };
        let kept: Vec<(*mut u8, usize)> = (0..500).map(|i| (arena.alloc(24 + i * 8), 24 + i * 8)).collect();
        for (i, &(p, n)) in kept.iter().enumerate() {
            fill(p, n, i as u8);
        }
        // Some given back before it is kept: their places are on the lists that are kept.
        for &(p, _) in kept.iter().step_by(3) {
            unsafe { arena.dealloc(p) };
        }
        assert!(h().keep());
        let (before, held) = (h().bytes(), h().held());
        let first = arena.alloc(40);
        h().restore();
        for round in 0..3 {
            // Everything kept written over or given back, more taken (small, and large), the kept ones grown.
            for (i, &(p, n)) in kept.iter().enumerate() {
                match i % 3 {
                    0 => {}
                    1 => unsafe { arena.dealloc(p) },
                    _ => fill(unsafe { arena.realloc(p, n * 2) }, n * 2, 0xEE),
                }
            }
            let more: Vec<*mut u8> = (0..3000).map(|i| arena.alloc(1 + i * 7 % 9000)).collect();
            more.iter().for_each(|&p| fill(p, 1, 0xEE));
            let large = arena.alloc(3 * LARGE);
            fill(large, 3 * LARGE, 0xEE);
            assert!(h().held() > held + 3 * LARGE, "round {round}");
            h().restore();
            assert_eq!(h().held(), held, "round {round}: what was taken since went back");
            assert!(h().large.is_null());
            assert!(h().bytes() == before, "round {round}: every byte as it was kept");
            for (i, &(p, n)) in kept.iter().enumerate().filter(|(i, _)| i % 3 != 0) {
                assert!(all(p, n, i as u8), "round {round}: block {i}");
            }
            // And it goes on from there as it did the first time.
            assert_eq!(arena.alloc(40), first, "round {round}");
            h().restore();
        }
        // A heap that holds a large block is not kept: those are no part of what is put back.
        let other = Heap::shared();
        let mut arena = Arena(other.clone());
        let large = arena.alloc(2 * LARGE);
        assert!(!unsafe { &mut *other.get() }.keep());
        unsafe { arena.dealloc(large) };
        assert!(unsafe { &mut *other.get() }.keep());
    }

    #[test]
    fn it_takes_no_more_than_its_bound_whatever_was_given_back() {
        let heap = Heap::shared();
        let mut arena = Arena(heap.clone());
        let h = || unsafe { &mut *heap.get() };
        h().bound(8 * CHUNK);
        // Blocks of one size after another, each lot given back before the next is taken: nothing given back is
        // of use to the next size, and the bound is met with little in use.
        let mut refused = false;
        'sizes: for size in (1040..LARGE).step_by(4096) {
            let mut lot = Vec::new();
            for _ in 0..(2 * CHUNK / size) {
                let p = arena.alloc(size);
                if p.is_null() {
                    refused = true;
                    break 'sizes;
                }
                lot.push(p);
            }
            lot.into_iter().for_each(|p| unsafe { arena.dealloc(p) });
        }
        assert!(refused && h().held() <= 8 * CHUNK, "held {}", h().held());
        // A large block over the bound is refused too, and one that would grow past it stays as it is.
        assert!(arena.alloc(9 * CHUNK).is_null());
        h().bound(usize::MAX);
        let p = arena.alloc(2 * LARGE);
        fill(p, 2 * LARGE, 7);
        h().bound(h().held() + LARGE);
        assert!(unsafe { arena.realloc(p, 4 * LARGE) }.is_null());
        assert!(all(p, 2 * LARGE, 7));
        assert!(arena.calloc(usize::MAX, 2).is_null() && arena.alloc(usize::MAX - 4).is_null());
    }
}
