//! Wire adapter for a supervisor that has authenticated the caller and its buffers.

use super::{Backend, ExtendedMemory, Failure};
use littledors_sdk::{INVALID, IO, NO_RESOURCE, UNSUPPORTED, extended_memory as wire};

fn words(output: &mut [u8], values: &[u32]) {
    for (word, value) in output.as_chunks_mut::<4>().0.iter_mut().zip(values) {
        word.copy_from_slice(&value.to_le_bytes());
    }
}

fn get(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        input[offset..offset + 4]
            .try_into()
            .expect("validated length"),
    )
}

fn status(error: Failure) -> i32 {
    match error {
        Failure::Unavailable => UNSUPPORTED,
        Failure::Invalid => INVALID,
        Failure::NoMemory => NO_RESOURCE,
        Failure::Transfer(_) => IO,
    }
}

fn transfer(
    output: &mut [u8],
    result: Result<(), Failure>,
    bytes: usize,
) -> Result<usize, Failure> {
    let (completed, flags) = match result {
        Ok(()) => (bytes, 0),
        Err(Failure::Transfer(fault)) => (fault.completed, if fault.quiet { 1 } else { 3 }),
        Err(error) => return Err(error),
    };
    words(output, &[completed as u32, flags]);
    Ok(completed)
}

impl<B: Backend, const N: usize> ExtendedMemory<B, N> {
    pub fn dispatch(&mut self, owner: u32, operation: u32, input: &[u8], output: &mut [u8]) -> i32 {
        self.request(owner, operation, input, output)
            .map(|bytes| bytes as i32)
            .unwrap_or_else(status)
    }

    fn request(
        &mut self,
        owner: u32,
        operation: u32,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, Failure> {
        if owner == 0 {
            return Err(Failure::Invalid);
        }
        match (operation, input.len(), output.len()) {
            (wire::DISCOVER, 0, 2) => {
                output.copy_from_slice(&wire::VERSION);
                Ok(2)
            }
            (wire::INFO, 0, wire::INFO_BYTES) => {
                let info = self.info();
                let usage = info.accounting;
                words(
                    output,
                    &[
                        wire::EXTENDED,
                        info.capabilities,
                        info.capacity,
                        usage.allocated,
                        usage.free.total,
                        usage.free.largest,
                        usage.quarantined,
                        usage.allocations as u32,
                    ],
                );
                Ok(wire::INFO_BYTES)
            }
            (wire::ALLOCATE, 8, 4) => {
                let handle = self.allocate(owner, get(input, 0), get(input, 4))?;
                words(output, &[handle.token()]);
                Ok(4)
            }
            (wire::RELEASE, 4, 0) => {
                self.release(owner, get(input, 0))?;
                Ok(0)
            }
            (wire::VALIDATE, 4, 0) => {
                self.validate(owner, get(input, 0))?;
                Ok(0)
            }
            (wire::READ, 8, len) if (wire::TRANSFER_HEADER..=i32::MAX as usize).contains(&len) => {
                let (header, data) = output.split_at_mut(wire::TRANSFER_HEADER);
                let result = self.read(owner, get(input, 0), get(input, 4), data);
                Ok(wire::TRANSFER_HEADER + transfer(header, result, data.len())?)
            }
            (wire::WRITE, len, wire::TRANSFER_HEADER) if len >= 8 => {
                let data = &input[8..];
                let result = self.write(owner, get(input, 0), get(input, 4), data);
                transfer(output, result, data.len())?;
                Ok(wire::TRANSFER_HEADER)
            }
            (wire::FILL, 13, wire::TRANSFER_HEADER) => {
                let bytes = get(input, 8);
                let result = self.fill(owner, get(input, 0), get(input, 4), bytes, input[12]);
                transfer(output, result, bytes as usize)?;
                Ok(wire::TRANSFER_HEADER)
            }
            (wire::COPY, 20, wire::TRANSFER_HEADER) => {
                let bytes = get(input, 16);
                let result = self.copy(
                    owner,
                    get(input, 0),
                    get(input, 4),
                    get(input, 8),
                    get(input, 12),
                    bytes,
                );
                transfer(output, result, bytes as usize)?;
                Ok(wire::TRANSFER_HEADER)
            }
            (wire::CAPS, 0, wire::CAPS_BYTES) => {
                let caps = self.backend_caps();
                let flags = if self.is_online() { caps.flags } else { 0 };
                words(
                    output,
                    &[
                        (u32::from(wire::VERSION[0]) << 16) | 1, // ABI v1.1
                        flags,
                        self.capacity,
                        caps.max_transfer,
                        caps.min_alignment,
                        caps.page_size,
                        (caps.profile << 16) | (caps.chunk_bytes & 0xffff),
                        caps.sck_hz,
                    ],
                );
                Ok(wire::CAPS_BYTES)
            }
            (wire::STATS, 0, wire::STATS_BYTES) => {
                let s = self.backend_stats();
                words(
                    output,
                    &[
                        s.reads,
                        s.writes,
                        s.fills,
                        s.read_kib,
                        s.write_kib,
                        s.timeouts,
                        s.aborts,
                        s.errors,
                    ],
                );
                Ok(wire::STATS_BYTES)
            }
            (wire::DISCOVER..=wire::STATS, _, _) => Err(Failure::Invalid),
            _ => Err(Failure::Unavailable),
        }
    }
}
