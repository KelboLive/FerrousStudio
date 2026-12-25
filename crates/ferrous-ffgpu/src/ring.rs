//! Pure slot/seq bookkeeping for the shared GPU ring, independent of any D3D11/Windows type.
//!
//! The real ring (`ferrous-link::gpu_ring::Ring`, reused unchanged per
//! `docs/archive/wip/ffmpeg-gpu/DESIGN.md`) owns the actual shared textures and fence; this module tracks
//! only which slot is free, filled, or held by a consumer, so the "which slot does the next decoded
//! frame go into, and may it overwrite what's there" question has one tested answer shared between
//! `ffdecode`'s own bookkeeping (mirrored in C++, not generated from this) and anything on the Rust
//! side that wants to reason about the same ring without opening real handles.
//!
//! Rule, per the brief: **a ring that is full drops the newest frame rather than blocking the
//! decoder.** "Full" means every slot is currently held by a consumer (the parent has not yet
//! released it) — a slot nobody is holding is always fair game to overwrite, even if it was the most
//! recently filled one (the ring already published something newer).

/// Slots in the ring. Matches `ferrous-link::gpu_ring::Ring`'s `SLOTS` (one being drawn, one being
/// written, a spare, and one for a consumer a frame late) — reusing the existing ring's sizing
/// rather than inventing a different number for a second ring type.
pub const SLOTS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    /// Never written, or written and not currently held by any consumer: free to overwrite.
    Free,
    /// Filled with `seq` and currently held by at least one consumer (the parent has acknowledged
    /// receiving this slot's frame but not yet released it). Must not be overwritten.
    Held { seq: u64 },
}

/// The ring's slot bookkeeping. No textures, no handles — just which slot holds what and who's
/// holding it.
#[derive(Debug)]
pub struct RingState {
    slots: [SlotState; SLOTS],
    /// The slot a consumer should read right now (the newest filled one at the time of the last
    /// successful write), so [`RingState::current`] doesn't have to search.
    current: Option<usize>,
    next_seq: u64,
}

impl Default for RingState {
    fn default() -> Self {
        Self {
            slots: [SlotState::Free; SLOTS],
            current: None,
            next_seq: 1,
        }
    }
}

impl RingState {
    pub fn new() -> Self {
        Self::default()
    }

    /// A free slot for the decoder to write the next frame into, or `None` when every slot is held
    /// (the brief's "ring full": drop this frame, never block). Picks the lowest-indexed free slot;
    /// which one doesn't matter semantically, only that it's deterministic (easier to reason about in
    /// a test and in a log line).
    pub fn acquire_for_write(&self) -> Option<usize> {
        self.slots.iter().position(|s| *s == SlotState::Free)
    }

    /// Marks `slot` filled with the next sequence number and makes it [`Self::current`]. Panics if
    /// `slot` was [`SlotState::Held`] — a caller must only write a slot [`Self::acquire_for_write`]
    /// just returned; writing a held slot is the overwrite-while-held bug the ring contract forbids,
    /// so it is a programming error here, not a value to propagate.
    pub fn commit_write(&mut self, slot: usize) -> u64 {
        assert!(
            matches!(self.slots[slot], SlotState::Free),
            "commit_write({slot}) on a slot that was not free: {:?}",
            self.slots[slot]
        );
        let seq = self.next_seq;
        self.next_seq += 1;
        self.slots[slot] = SlotState::Held { seq };
        self.current = Some(slot);
        seq
    }

    /// The most recently committed slot and its sequence number, if any frame has been published yet.
    pub fn current(&self) -> Option<(usize, u64)> {
        self.current.map(|slot| match self.slots[slot] {
            SlotState::Held { seq } => (slot, seq),
            SlotState::Free => unreachable!("current always names a held slot"),
        })
    }

    /// A consumer is done with `slot` (its fence wait completed and nothing references the texture
    /// anymore): it becomes free to overwrite, *unless* it is still [`Self::current`] (the newest
    /// frame stays available for a late consumer to pick up, per the ring contract's "one for a
    /// consumer that is a frame late").
    pub fn release(&mut self, slot: usize) {
        if self.current == Some(slot) {
            return;
        }
        self.slots[slot] = SlotState::Free;
    }

    /// True when every slot is held and [`Self::acquire_for_write`] would return `None` — the "ring
    /// full" case the brief says must drop the newest frame rather than block.
    pub fn is_full(&self) -> bool {
        self.slots.iter().all(|s| *s != SlotState::Free)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_ring_has_every_slot_free() {
        let r = RingState::new();
        assert!(!r.is_full());
        assert_eq!(r.acquire_for_write(), Some(0));
        assert_eq!(r.current(), None);
    }

    #[test]
    fn sequence_numbers_are_monotonic_and_start_at_one() {
        let mut r = RingState::new();
        let s0 = r.acquire_for_write().unwrap();
        assert_eq!(r.commit_write(s0), 1);
        r.release(s0); // still `current`, so this is a no-op; writing again picks a different slot
        let s1 = r.acquire_for_write().unwrap();
        assert_ne!(
            s1, s0,
            "the current slot must not be handed out for writing again"
        );
        assert_eq!(r.commit_write(s1), 2);
        assert_eq!(r.current(), Some((s1, 2)));
    }

    #[test]
    fn a_released_non_current_slot_becomes_free_again() {
        let mut r = RingState::new();
        let s0 = r.acquire_for_write().unwrap();
        r.commit_write(s0);
        let s1 = r.acquire_for_write().unwrap();
        r.commit_write(s1); // s1 is now current; s0 is held but no longer current
        assert_eq!(r.current(), Some((s1, 2)));
        r.release(s0);
        assert_eq!(
            r.acquire_for_write(),
            Some(s0),
            "s0 is free again once released"
        );
    }

    #[test]
    fn the_current_slot_never_frees_even_if_released() {
        let mut r = RingState::new();
        let s0 = r.acquire_for_write().unwrap();
        r.commit_write(s0);
        r.release(s0); // s0 is current: this must be a no-op
        assert_eq!(r.current(), Some((s0, 1)));
        assert_eq!(
            r.acquire_for_write(),
            Some(1),
            "s0 must not be handed out again while current"
        );
    }

    #[test]
    fn a_full_ring_drops_the_newest_frame_instead_of_blocking() {
        let mut r = RingState::new();
        for i in 0..SLOTS {
            let s = r.acquire_for_write().unwrap();
            assert_eq!(s, i, "slots fill in order when nothing is released yet");
            r.commit_write(s);
        }
        assert!(
            r.is_full(),
            "every slot held: a new frame must be dropped, not written"
        );
        assert_eq!(r.acquire_for_write(), None);
    }

    #[test]
    #[should_panic(expected = "was not free")]
    fn writing_a_held_slot_without_acquiring_it_again_panics() {
        let mut r = RingState::new();
        let s0 = r.acquire_for_write().unwrap();
        r.commit_write(s0);
        r.commit_write(s0); // bug: should have called acquire_for_write again first
    }
}
