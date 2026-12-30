//! Fixed-capacity frame slots: free, filling, ready, in flight, completed.
//! A slot handed to hardware is never reused before the hardware side reports
//! completion or the owner is quarantined.

use crate::contract::{Error, Result, Ticket};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Free,
    Ready,
    InFlight,
    Done,
    Failed(Error),
}

struct Slot<const B: usize> {
    state: State,
    len: u16,
    serial: u16,
    epoch: u32,
    deadline: u64,
    bytes: [u8; B],
}

pub struct Pool<const N: usize, const B: usize> {
    slots: [Slot<B>; N],
    serial: u16,
}

impl<const N: usize, const B: usize> Pool<N, B> {
    pub const fn new() -> Self {
        Self {
            slots: [const {
                Slot {
                    state: State::Free,
                    len: 0,
                    serial: 0,
                    epoch: 0,
                    deadline: 0,
                    bytes: [0; B],
                }
            }; N],
            serial: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    /// Copy `data` into a free slot and mark it ready.
    pub fn push(&mut self, epoch: u32, deadline: u64, data: &[u8]) -> Result<Ticket> {
        if data.len() > B {
            return Err(Error::Overflow);
        }
        let index = self
            .slots
            .iter()
            .position(|slot| slot.state == State::Free)
            .ok_or(Error::WouldBlock)?;
        self.serial = self.serial.wrapping_add(1);
        let slot = &mut self.slots[index];
        slot.bytes[..data.len()].copy_from_slice(data);
        slot.len = data.len() as u16;
        slot.serial = self.serial;
        slot.epoch = epoch;
        slot.deadline = deadline;
        slot.state = State::Ready;
        Ok(Ticket {
            epoch,
            slot: index as u8,
            serial: self.serial,
        })
    }

    /// Fill a free slot from a producer callback (receive path, no extra copy).
    pub fn fill(
        &mut self,
        epoch: u32,
        deadline: u64,
        producer: impl FnOnce(&mut [u8]) -> Option<usize>,
    ) -> Result<Option<Ticket>> {
        let Some(index) = self.slots.iter().position(|slot| slot.state == State::Free) else {
            return Err(Error::WouldBlock);
        };
        let slot = &mut self.slots[index];
        let Some(len) = producer(&mut slot.bytes) else {
            return Ok(None);
        };
        if len > B {
            slot.bytes.fill(0);
            return Err(Error::Overflow);
        }
        self.serial = self.serial.wrapping_add(1);
        slot.len = len as u16;
        slot.serial = self.serial;
        slot.epoch = epoch;
        slot.deadline = deadline;
        slot.state = State::Ready;
        Ok(Some(Ticket {
            epoch,
            slot: index as u8,
            serial: self.serial,
        }))
    }

    fn slot(&mut self, ticket: Ticket) -> Result<&mut Slot<B>> {
        let slot = self
            .slots
            .get_mut(usize::from(ticket.slot))
            .ok_or(Error::Invalid)?;
        if slot.state == State::Free || slot.serial != ticket.serial || slot.epoch != ticket.epoch {
            return Err(Error::Stale);
        }
        Ok(slot)
    }

    /// Oldest ready slot.
    pub fn oldest_ready(&self) -> Option<Ticket> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.state == State::Ready)
            .min_by_key(|(_, slot)| slot.serial.wrapping_sub(self.serial.wrapping_add(1)))
            .map(|(index, slot)| Ticket {
                epoch: slot.epoch,
                slot: index as u8,
                serial: slot.serial,
            })
    }

    pub fn bytes(&mut self, ticket: Ticket) -> Result<&[u8]> {
        let slot = self.slot(ticket)?;
        Ok(&slot.bytes[..usize::from(slot.len)])
    }

    pub fn state(&mut self, ticket: Ticket) -> Result<State> {
        Ok(self.slot(ticket)?.state)
    }

    pub fn set(&mut self, ticket: Ticket, state: State) -> Result<()> {
        self.slot(ticket)?.state = state;
        Ok(())
    }

    /// Consume a ready RX slot into `out`.
    pub fn take(&mut self, ticket: Ticket, out: &mut [u8]) -> Result<usize> {
        let slot = self.slot(ticket)?;
        let len = usize::from(slot.len);
        if out.len() < len {
            return Err(Error::Overflow);
        }
        out[..len].copy_from_slice(&slot.bytes[..len]);
        slot.bytes[..len].fill(0);
        slot.state = State::Free;
        Ok(len)
    }

    /// Return a completed result exactly once and free the slot.
    pub fn collect(&mut self, ticket: Ticket) -> Result<Option<Result<()>>> {
        let slot = self.slot(ticket)?;
        let result = match slot.state {
            State::Done => Ok(()),
            State::Failed(error) => Err(error),
            _ => return Ok(None),
        };
        slot.bytes.fill(0);
        slot.state = State::Free;
        Ok(Some(result))
    }

    /// Cancel before hand-off. A frame in flight cannot be recalled.
    pub fn cancel(&mut self, ticket: Ticket) -> Result<()> {
        let slot = self.slot(ticket)?;
        match slot.state {
            State::Ready => {
                slot.state = State::Failed(Error::Cancelled);
                Ok(())
            }
            State::InFlight => Err(Error::WouldBlock),
            _ => Ok(()),
        }
    }

    /// Fail ready slots whose deadline has passed. Returns the count.
    pub fn expire(&mut self, now: u64) -> usize {
        let mut count = 0;
        for slot in &mut self.slots {
            if slot.state == State::Ready && now >= slot.deadline {
                slot.state = State::Failed(Error::Timeout);
                count += 1;
            }
        }
        count
    }

    pub fn earliest_deadline(&self) -> Option<u64> {
        self.slots
            .iter()
            .filter(|slot| matches!(slot.state, State::Ready | State::InFlight))
            .map(|slot| slot.deadline)
            .min()
    }

    /// New interface epoch: every slot not owned by hardware is scrubbed and
    /// freed; old tickets become stale. Returns the slots still in flight.
    pub fn retire_epoch(&mut self) -> usize {
        let mut in_flight = 0;
        for slot in &mut self.slots {
            if slot.state == State::InFlight {
                in_flight += 1;
            } else {
                slot.bytes.fill(0);
                slot.state = State::Free;
            }
        }
        in_flight
    }

    /// Hardware confirmed quiescent: in-flight slots can be freed too.
    pub fn scrub_all(&mut self) {
        for slot in &mut self.slots {
            slot.bytes.fill(0);
            slot.state = State::Free;
        }
    }

    pub fn count(&self, state: State) -> usize {
        self.slots.iter().filter(|slot| slot.state == state).count()
    }

    pub fn is_clean(&self) -> bool {
        self.slots
            .iter()
            .all(|slot| slot.state == State::Free && slot.bytes.iter().all(|&b| b == 0))
    }
}

impl<const N: usize, const B: usize> Default for Pool<N, B> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_and_serial_reject_reuse() {
        let mut pool = Pool::<2, 8>::new();
        let a = pool.push(1, 100, b"abc").unwrap();
        let b = pool.push(1, 100, b"de").unwrap();
        assert_eq!(pool.push(1, 100, b"f"), Err(Error::WouldBlock));
        assert_eq!(pool.push(1, 100, &[0; 9]), Err(Error::Overflow));
        assert_eq!(pool.oldest_ready(), Some(a));
        pool.set(a, State::InFlight).unwrap();
        assert_eq!(pool.cancel(a), Err(Error::WouldBlock));
        assert_eq!(pool.retire_epoch(), 1);
        assert_eq!(pool.state(b), Err(Error::Stale));
        pool.set(a, State::Done).unwrap();
        assert_eq!(pool.collect(a), Ok(Some(Ok(()))));
        assert_eq!(pool.collect(a), Err(Error::Stale));
        let c = pool.push(2, 5, b"x").unwrap();
        assert_eq!(pool.expire(5), 1);
        assert_eq!(pool.collect(c), Ok(Some(Err(Error::Timeout))));
        assert!(pool.is_clean());
    }
}
