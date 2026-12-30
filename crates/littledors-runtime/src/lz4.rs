use crate::Error;

struct Input<'a, R> {
    read: R,
    buffer: &'a mut [u8],
    cursor: usize,
    end: usize,
    unread: usize,
}

impl<R: FnMut(&mut [u8]) -> Result<(), Error>> Input<'_, R> {
    fn available(&mut self) -> Result<&[u8], Error> {
        if self.cursor == self.end {
            let count = self.unread.min(self.buffer.len());
            if count == 0 {
                return Err(Error::Format);
            }
            (self.read)(&mut self.buffer[..count])?;
            self.unread -= count;
            self.cursor = 0;
            self.end = count;
        }
        Ok(&self.buffer[self.cursor..self.end])
    }

    fn byte(&mut self) -> Result<u8, Error> {
        let byte = self.available()?[0];
        self.cursor += 1;
        Ok(byte)
    }

    fn length(&mut self, nibble: u8, limit: usize) -> Result<usize, Error> {
        let mut length = usize::from(nibble);
        if length > limit {
            return Err(Error::Bounds);
        }
        if nibble == 15 {
            loop {
                let part = self.byte()?;
                length = length
                    .checked_add(usize::from(part))
                    .filter(|&length| length <= limit)
                    .ok_or(Error::Bounds)?;
                if part != 255 {
                    break;
                }
            }
        }
        Ok(length)
    }
}

/// Decode one dictionary-free raw block using only a caller-owned input window
/// and the final output slice. The reader must fill each requested slice.
pub fn decode(
    encoded_bytes: usize,
    output: &mut [u8],
    scratch: &mut [u8],
    read: impl FnMut(&mut [u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut input = Input {
        read,
        buffer: scratch,
        cursor: 0,
        end: 0,
        unread: encoded_bytes,
    };
    let mut written = 0;
    loop {
        let token = input.byte()?;
        let literals = input.length(token >> 4, output.len() - written)?;
        let mut remaining = literals;
        while remaining != 0 {
            let available = input.available()?;
            let count = remaining.min(available.len());
            output[written..written + count].copy_from_slice(&available[..count]);
            input.cursor += count;
            written += count;
            remaining -= count;
        }
        if input.unread == 0 && input.cursor == input.end {
            return if written == output.len() && literals >= output.len().min(5) {
                Ok(())
            } else {
                Err(Error::Format)
            };
        }

        let space = output.len() - written;
        if space < 12 {
            return Err(Error::Format);
        }
        let distance = usize::from(u16::from_le_bytes([input.byte()?, input.byte()?]));
        if distance == 0 || distance > written {
            return Err(Error::Bounds);
        }
        let count = input.length(token & 15, space - 4)? + 4;
        let end = written + count;
        while written != end {
            output[written] = output[written - distance];
            written += 1;
        }
    }
}
