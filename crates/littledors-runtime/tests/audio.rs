use littledors_runtime::audio::Audio;
use littledors_runtime::lifecycle::State;
use littledors_sdk::audio::{self as wire, Backend, Caps, Status};
use littledors_sdk::{BUSY, INVALID, NOT_FOUND, UNSUPPORTED};

const OWNER: u32 = 0x1234;

fn caps(flags: u8) -> Caps {
    Caps {
        backend: Backend::Pwm,
        rate: 16_000,
        ring_frames: 32,
        channels: 2,
        voices: 4,
        output_bits: 8,
        flags,
        device_rate: 16_000,
        latency_frames: 256,
    }
}

fn pcm(frames: &[[i16; 2]]) -> Vec<u8> {
    frames
        .iter()
        .flat_map(|[l, r]| l.to_le_bytes().into_iter().chain(r.to_le_bytes()))
        .collect()
}

fn call(
    audio: &mut Audio,
    op: u8,
    generation: u32,
    a0: u32,
    a1: u32,
    body: &[u8],
) -> Result<Status, i32> {
    let mut input = wire::header(op, generation, a0, a1).to_vec();
    input.extend_from_slice(body);
    let mut out = [0; wire::RESPONSE];
    audio.dispatch(OWNER, &input, &mut out)?;
    assert_eq!(out[..3], [1, 0, op]);
    Ok(Status::decode(&out))
}

#[test]
fn wire_session_writes_plays_and_underruns_to_silence() {
    let mut ring = [0i16; 64];
    let mut audio = Audio::new(
        &mut ring,
        caps(wire::CAP_PCM | wire::CAP_STEREO | wire::CAP_VOLUME),
    );
    let mut query = [0; wire::RESPONSE];
    audio
        .dispatch(OWNER, &wire::header(wire::QUERY, 0, 0, 0), &mut query)
        .unwrap();
    assert_eq!(Caps::decode(&query).unwrap().rate, 16_000);

    assert_eq!(
        call(&mut audio, wire::ACQUIRE, 0, 22_050, 2, &[]),
        Err(UNSUPPORTED)
    );
    let generation = call(&mut audio, wire::ACQUIRE, 0, 0, 2, &[]).unwrap().value;
    assert_ne!(generation, 0);
    assert_eq!(call(&mut audio, wire::ACQUIRE, 0, 0, 2, &[]), Err(BUSY));
    assert_eq!(
        call(&mut audio, wire::STATUS, generation + 1, 0, 0, &[]),
        Err(NOT_FOUND)
    );
    assert_eq!(
        call(&mut audio, wire::START, generation, 1, 0, &[]),
        Err(INVALID)
    );

    // Odd byte counts and partial frames are rejected; a full ring is partial.
    assert_eq!(
        call(&mut audio, wire::WRITE, generation, 0, 0, &[1, 2, 3]),
        Err(INVALID)
    );
    let frames: Vec<[i16; 2]> = (0..40).map(|i| [i * 100, -i * 100]).collect();
    let status = call(&mut audio, wire::WRITE, generation, 0, 0, &pcm(&frames)).unwrap();
    assert_eq!((status.value, status.queued, status.free), (32, 32, 0));

    // Stopped sessions output silence without counting underruns.
    let mut out = [[7i16; 2]; 8];
    assert_eq!(audio.pull(&mut out), 0);
    assert_eq!(out, [[0; 2]; 8]);

    call(&mut audio, wire::START, generation, 0, 0, &[]).unwrap();
    call(&mut audio, wire::VOLUME, generation, 128, 0, &[]).unwrap();
    assert_eq!(audio.pull(&mut out), 8);
    assert_eq!(out[1], [50, -50]);
    let mut big = [[1i16; 2]; 30];
    assert_eq!(audio.pull(&mut big), 24);
    assert_eq!(big[23], [31 * 50, -31 * 50]);
    assert_eq!(big[24..], [[0; 2]; 6]);
    audio.pull(&mut big);
    let status = call(&mut audio, wire::STATUS, generation, 0, 0, &[]).unwrap();
    assert_eq!((status.played, status.underruns), (32, 1));
    assert_eq!(status.events, wire::EVENT_UNDERRUN | wire::EVENT_DRAINED);
    assert_eq!(
        call(&mut audio, wire::STATUS, generation, 0, 0, &[])
            .unwrap()
            .events,
        0
    );

    // STOP discards queued frames; RELEASE enters the stop window.
    call(
        &mut audio,
        wire::WRITE,
        generation,
        0,
        0,
        &pcm(&frames[..4]),
    )
    .unwrap();
    let status = call(&mut audio, wire::STOP, generation, 0, 0, &[]).unwrap();
    assert_eq!(
        (status.state, status.queued, status.events),
        (wire::STATE_STOPPED, 0, wire::EVENT_STOPPED)
    );
    call(&mut audio, wire::RELEASE, generation, 0, 0, &[]).unwrap();
    assert_eq!(audio.stopping(), Some(generation));
    assert_eq!(audio.playing_generation(), 0);
    assert_eq!(
        call(&mut audio, wire::STATUS, generation, 0, 0, &[]),
        Err(NOT_FOUND)
    );
    assert_eq!(audio.stopped(generation + 1, || true), Err(NOT_FOUND));
    audio.stopped(generation, || true).unwrap();
    assert_eq!(audio.state(), State::Quiescent);
    let second = call(&mut audio, wire::ACQUIRE, 0, 16_000, 1, &[])
        .unwrap()
        .value;
    assert_ne!(second, generation);
    assert_eq!(
        call(&mut audio, wire::WRITE, generation, 0, 0, &[0; 2]),
        Err(NOT_FOUND)
    );
}

#[test]
fn unquiet_backend_quarantines_output() {
    let mut ring = [0i16; 64];
    let mut audio = Audio::new(&mut ring, caps(wire::CAP_PCM));
    let generation = audio.acquire(OWNER, 0, 1, wire::SOURCE_PCM).unwrap();
    audio.start(OWNER, generation).unwrap();
    audio
        .write(OWNER, generation, &[0x10, 0x00, 0x20, 0x00])
        .unwrap();
    assert_eq!(audio.retire(OWNER + 1), None);
    assert_eq!(audio.retire(OWNER), Some(generation));
    // The ring is silenced at once, before the backend proves quiescence.
    let mut out = [[9i16; 2]; 2];
    assert_eq!(audio.pull(&mut out), 0);
    assert_eq!(out, [[0; 2]; 2]);
    assert_eq!(audio.stopped(generation, || false), Err(BUSY));
    assert!(matches!(audio.state(), State::Quarantined(_)));
    assert_eq!(audio.acquire(OWNER, 0, 1, wire::SOURCE_PCM), Err(BUSY));
}

#[test]
fn mono_ring_expands_and_kfb1_pull_is_all_or_nothing() {
    let mut ring = [0i16; 512];
    let mut audio = Audio::new(
        &mut ring,
        Caps {
            backend: Backend::Kfb1,
            device_rate: 48_000,
            ..caps(wire::CAP_PCM)
        },
    );
    let generation = audio.acquire(OWNER, 0, 1, wire::SOURCE_PCM).unwrap();
    let mut pair = [0xffu8; wire::WORKER_PAIR_BYTES];
    // Stopped: no generation, zeroed output.
    assert_eq!(audio.pull_s8_triple(&mut pair), Ok(0));
    assert!(pair.iter().all(|&b| b == 0));
    audio.start(OWNER, generation).unwrap();
    let ramp: Vec<u8> = (0..84i16).flat_map(|i| (i * 300).to_le_bytes()).collect();
    audio.write(OWNER, generation, &ramp).unwrap();
    // 256 output frames consume 85 input frames.
    assert_eq!(audio.pull_s8_triple(&mut pair), Err(BUSY));
    assert_eq!(audio.queued_frames(), 84);
    let tail: Vec<u8> = (84..86i16).flat_map(|i| (i * 300).to_le_bytes()).collect();
    audio.write(OWNER, generation, &tail).unwrap();
    assert_eq!(audio.pull_s8_triple(&mut pair), Ok(generation));
    assert_eq!(audio.queued_frames(), 1);
    // Linear 1:3 interpolation starts one input frame late from silence.
    let s8 = |frame: usize| pair[2 * frame] as i8;
    assert_eq!((s8(0), s8(6), s8(7)), (0, 0, 0)); // sample0 = 0, 0 + 100
    assert_eq!(s8(9), 1); // sample1 = 300 >> 8
    assert_eq!(s8(254), ((82 * 300 + 200) >> 8) as i8); // 2/3 of the way to sample83
    assert_eq!(s8(255), ((83 * 300) >> 8) as i8);
    assert!(pair.chunks_exact(2).all(|f| f[0] == f[1]));
    let status = audio.status(OWNER, generation).unwrap();
    assert_eq!(status.played, 85);
    audio.report_underruns(2);
    assert_eq!(audio.status(OWNER, generation).unwrap().underruns, 2);
}

#[test]
fn fm_source_decimates_core1_pairs() {
    let mut ring = [0i16; 512];
    let mut audio = Audio::new(
        &mut ring,
        caps(wire::CAP_PCM | wire::CAP_FM | wire::CAP_STEREO),
    );
    assert_eq!(audio.acquire(OWNER, 0, 2, 7), Err(INVALID));
    let generation = audio.acquire(OWNER, 0, 2, wire::SOURCE_FM).unwrap();
    assert_eq!(audio.write(OWNER, generation, &[0; 4]), Err(UNSUPPORTED));
    let mut pair = [0u8; wire::WORKER_PAIR_BYTES];
    for (i, frame) in pair.chunks_exact_mut(2).enumerate() {
        frame[0] = (i as i8).wrapping_mul(1) as u8;
        frame[1] = 0xf0; // -16
    }
    // 256 input frames: 85 outputs and one frame carried to the next pair.
    assert_eq!(audio.push_fm(&pair), 85);
    assert_eq!(audio.push_fm(&pair), 85);
    assert_eq!(audio.queued_frames(), 170);
    audio.start(OWNER, generation).unwrap();
    let mut out = [[0i16; 2]; 2];
    audio.pull(&mut out);
    assert_eq!(out[0], [256, -16 * 256]); // mean(0,1,2) = 1
    assert_eq!(out[1], [4 * 256, -16 * 256]); // mean(3,4,5) = 4
}
