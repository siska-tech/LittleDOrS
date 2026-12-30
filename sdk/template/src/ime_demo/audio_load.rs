//! PCM and LCD workload for the Stage 4D qualification Editor.
use littledors_sdk::{Api, IO, audio};

const FRAMES: usize = audio::MAX_WRITE / 4;
const TARGET_FRAMES: u32 = 3072;

pub struct Load {
    generation: u32,
    playing: bool,
    next_audio: u64,
    next_draw: u64,
}

impl Load {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            playing: false,
            next_audio: 0,
            next_draw: 0,
        }
    }

    pub fn step(&mut self, api: &Api, ctx: u32, now: u64) -> Result<bool, i32> {
        if now >= self.next_audio {
            if self.generation == 0 {
                self.generation = super::word(
                    &request(api, ctx, &audio::header(audio::ACQUIRE, 0, 0, 2))?,
                    4,
                );
            }
            let status = audio::Status::decode(&request(
                api,
                ctx,
                &audio::header(audio::STATUS, self.generation, 0, 0),
            )?);
            if status.state == audio::STATE_FAULTED {
                return Err(IO);
            }
            if status.free >= FRAMES as u32 && status.queued < TARGET_FRAMES {
                let mut packet = [0; audio::HEADER + audio::MAX_WRITE];
                packet[..audio::HEADER].copy_from_slice(&audio::header(
                    audio::WRITE,
                    self.generation,
                    0,
                    0,
                ));
                for (frame, pair) in packet[audio::HEADER..].chunks_exact_mut(4).enumerate() {
                    let sample = if frame & 32 == 0 { 4096i16 } else { -4096 };
                    pair[..2].copy_from_slice(&sample.to_le_bytes());
                    pair[2..].copy_from_slice(&sample.to_le_bytes());
                }
                request(api, ctx, &packet)?;
            } else if !self.playing {
                request(
                    api,
                    ctx,
                    &audio::header(audio::START, self.generation, 0, 0),
                )?;
                self.playing = true;
            }
            self.next_audio = now + 4_000;
        }
        let redraw = now >= self.next_draw;
        if redraw {
            self.next_draw = now + 83_000;
        }
        Ok(redraw)
    }

    pub fn stop(&mut self, api: &Api, ctx: u32) -> Result<(), i32> {
        if self.generation != 0 {
            request(
                api,
                ctx,
                &audio::header(audio::RELEASE, self.generation, 0, 0),
            )?;
        }
        *self = Self::new();
        Ok(())
    }
}

fn request(api: &Api, ctx: u32, data: &[u8]) -> Result<[u8; audio::RESPONSE], i32> {
    let mut reply = [0; audio::RESPONSE];
    if super::call(api, ctx, audio::DISPATCH, data, &mut reply)? != 0 {
        return Err(IO);
    }
    Ok(reply)
}
