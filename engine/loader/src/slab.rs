//! Tickets: one slot for each running call, or for anything else with a number. The number of a ticket holds a
//! generation, so a late or repeated answer finds no slot and is ignored.

/// A bounded table of slots. `limit` is the most calls that run at once.
pub struct Slab<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    used: usize,
    limit: usize,
}

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

fn pack(generation: u32, index: u32) -> u64 {
    (u64::from(generation) << 32) | u64::from(index)
}

fn unpack(ticket: u64) -> (u32, u32) {
    ((ticket >> 32) as u32, ticket as u32)
}

impl<T> Slab<T> {
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        // A ticket number has 32 bits for the slot, so the limit has to fit.
        let limit = if limit > u32::MAX as usize { u32::MAX as usize } else { limit };
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            used: 0,
            limit,
        }
    }

    /// Gives a ticket, or `None` when `limit` calls already run.
    pub fn insert(&mut self, value: T) -> Option<u64> {
        if self.used >= self.limit {
            return None;
        }
        Some(self.insert_over(value))
    }

    /// Gives a ticket also above the limit, for what has a limit of its own.
    pub(crate) fn insert_over(&mut self, value: T) -> u64 {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.slots.push(Slot {
                    generation: 0,
                    value: None,
                });
                (self.slots.len() - 1) as u32
            }
        };
        let slot = &mut self.slots[index as usize];
        slot.value = Some(value);
        self.used += 1;
        pack(slot.generation, index)
    }

    /// Takes the value out. A ticket that is unknown, finished or old gives `None`.
    pub fn remove(&mut self, ticket: u64) -> Option<T> {
        let (generation, index) = unpack(ticket);
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        let value = slot.value.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(index);
        self.used -= 1;
        Some(value)
    }

    #[must_use]
    pub fn get(&self, ticket: u64) -> Option<&T> {
        let (generation, index) = unpack(ticket);
        let slot = self.slots.get(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.value.as_ref()
    }

    pub(crate) fn get_mut(&mut self, ticket: u64) -> Option<&mut T> {
        let (generation, index) = unpack(ticket);
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.value.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::Slab;

    #[test]
    fn a_late_or_repeated_ticket_finds_nothing() {
        let mut slab = Slab::new(2);
        let first = slab.insert("a").expect("room");
        assert_eq!(slab.remove(first), Some("a"));
        assert_eq!(slab.remove(first), None, "a double answer is ignored");
        let second = slab.insert("b").expect("room");
        assert_ne!(first, second, "the reused slot has a new generation");
        assert_eq!(slab.remove(first), None, "the old ticket stays dead");
        assert_eq!(slab.remove(second), Some("b"));
    }

    #[test]
    fn the_limit_refuses_one_more_call() {
        let mut slab = Slab::new(1);
        let ticket = slab.insert(1).expect("room");
        assert!(slab.insert(2).is_none());
        slab.remove(ticket);
        assert!(slab.insert(3).is_some());
    }
}
