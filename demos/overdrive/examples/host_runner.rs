//! Windows / Host Runner for Project OVERDRIVE.
//!
//! Uses the exact same `overdrive` crate (`no_std` fixed-point rendering & synth)
//! as `OVERDRIVE.XAP`. Zero external crate dependencies (pure-Rust PNG & WAV writer).
//!
//! Usage:
//!   host_runner --scene <1..8|all> [--seek <ms>] [--frames <n>] [--fps <30|60>]
//!               [--png <dir>] [--wav <path>] [--hashes] [--keyframes <dir>]

use overdrive::{
    DemoEngine,
    math::hash_row,
    scenes::{HEIGHT, WIDTH},
    timeline::{AUDIO_RATE, SCENE_START_SAMPLES, SceneId, TOTAL_SAMPLES},
};
use std::{
    env,
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
};

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut scene_arg = String::from("all");
    let mut seek_ms: Option<u32> = None;
    let mut frames: Option<u32> = None;
    let mut fps: u32 = 30;
    let mut png_dir: Option<String> = None;
    let mut wav_path: Option<String> = None;
    let mut keyframes_dir: Option<String> = None;
    let mut print_hashes = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--scene" => {
                i += 1;
                scene_arg = args[i].clone();
            }
            "--seek" => {
                i += 1;
                seek_ms = Some(args[i].parse().expect("invalid --seek ms"));
            }
            "--frames" => {
                i += 1;
                frames = Some(args[i].parse().expect("invalid --frames"));
            }
            "--fps" => {
                i += 1;
                fps = args[i].parse().expect("invalid --fps");
            }
            "--png" => {
                i += 1;
                png_dir = Some(args[i].clone());
            }
            "--wav" => {
                i += 1;
                wav_path = Some(args[i].clone());
            }
            "--keyframes" => {
                i += 1;
                keyframes_dir = Some(args[i].clone());
            }
            "--hashes" => {
                print_hashes = true;
            }
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let mut engine = DemoEngine::new();
    let mut row_bytes = [0u8; WIDTH * 2];

    // Special mode: render 1 representative keyframe PNG per scene (for screenshots & visual review)
    if let Some(dir) = keyframes_dir {
        fs::create_dir_all(&dir).expect("create keyframes dir");
        for sc in SceneId::ALL {
            let start = SCENE_START_SAMPLES[sc.index()];
            let dur = sc.duration_samples();
            // Sample at 45% through each scene (plus 85% for Greetings final card)
            let offsets: &[(&str, u32)] = match sc {
                SceneId::Awakening => &[("a_intro", dur / 4), ("b_title", dur * 3 / 4)],
                SceneId::Dimension => &[("a_cube", dur / 3), ("b_torus", dur * 3 / 4)],
                SceneId::Hyperspace => &[("a_tunnel", dur / 4), ("b_rotozoom", dur * 3 / 4)],
                SceneId::Greetings => &[("a_credits", dur / 3), ("b_final", dur * 7 / 8)],
                _ => &[("main", dur / 2)],
            };
            for &(tag, off) in offsets {
                let sample = start + off;
                engine.synth.seek_sample(sample.saturating_sub(256));
                let mut warm = [0u8; 256 * 4];
                engine.synth.render_pcm_bytes(&mut warm);
                engine.prepare_at_sample(sample);
                let mut rgb = vec![0u8; WIDTH * HEIGHT * 3];
                let mut frame_hash: u64 = 0xcbf2_9ce4_8422_2325;
                for y in 0..HEIGHT as u16 {
                    engine.render_scanline(y, &mut row_bytes);
                    frame_hash ^= hash_row(&row_bytes);
                    frame_hash = frame_hash.wrapping_mul(0x0100_0000_01b3);
                    rgb565_row_to_rgb888(&row_bytes, &mut rgb[y as usize * WIDTH * 3..]);
                }
                let fname = format!("s{:02}_{}_{}.png", sc.index() + 1, sc.name().to_lowercase(), tag);
                let path = Path::new(&dir).join(&fname);
                write_png(&path, WIDTH as u32, HEIGHT as u32, &rgb).expect("write png");
                println!("KEYFRAME {fname} sample={sample} hash={frame_hash:016x}");
            }
        }
        return;
    }

    let (start_sample, total_samples) = if scene_arg == "all" {
        let s = seek_ms.map(|m| (m as u64 * AUDIO_RATE as u64 / 1000) as u32).unwrap_or(0);
        (s, TOTAL_SAMPLES.saturating_sub(s))
    } else {
        let idx: usize = scene_arg.parse::<usize>().expect("scene 1..8").saturating_sub(1);
        let sc = SceneId::from_index(idx);
        let base = SCENE_START_SAMPLES[sc.index()];
        let off = seek_ms.map(|m| (m as u64 * AUDIO_RATE as u64 / 1000) as u32).unwrap_or(0);
        (base + off, sc.duration_samples().saturating_sub(off))
    };

    let samples_per_frame = AUDIO_RATE / fps;
    let total_frames = frames.unwrap_or_else(|| total_samples / samples_per_frame);

    if let Some(ref dir) = png_dir {
        fs::create_dir_all(dir).expect("create png dir");
    }

    let mut wav_pcm: Vec<u8> = if wav_path.is_some() {
        Vec::with_capacity(total_frames as usize * samples_per_frame as usize * 4)
    } else {
        Vec::new()
    };

    engine.synth.seek_sample(start_sample);
    let mut pcm_chunk = vec![0u8; samples_per_frame as usize * 4];
    let mut rgb = vec![0u8; WIDTH * HEIGHT * 3];
    let mut aggregate_hash: u64 = 0xcbf2_9ce4_8422_2325;

    for f in 0..total_frames {
        let sample = start_sample + f * samples_per_frame;
        engine.prepare_at_sample(sample);
        let mut frame_hash: u64 = 0xcbf2_9ce4_8422_2325;
        for y in 0..HEIGHT as u16 {
            engine.render_scanline(y, &mut row_bytes);
            frame_hash ^= hash_row(&row_bytes);
            frame_hash = frame_hash.wrapping_mul(0x0100_0000_01b3);
            if png_dir.is_some() {
                rgb565_row_to_rgb888(&row_bytes, &mut rgb[y as usize * WIDTH * 3..]);
            }
        }
        aggregate_hash ^= frame_hash;
        aggregate_hash = aggregate_hash.wrapping_mul(0x0100_0000_01b3);
        if print_hashes {
            println!(
                "FRAME {:05} scene={} sample={} hash={:016x}",
                f,
                engine.current_ft.scene.name(),
                sample,
                frame_hash
            );
        }
        if let Some(ref dir) = png_dir {
            let path = Path::new(dir).join(format!("frame_{f:05}.png"));
            write_png(&path, WIDTH as u32, HEIGHT as u32, &rgb).expect("write png");
        }
        engine.synth.render_pcm_bytes(&mut pcm_chunk);
        if wav_path.is_some() {
            wav_pcm.extend_from_slice(&pcm_chunk);
        }
    }

    if let Some(ref path) = wav_path {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).expect("create wav dir");
            }
        }
        write_wav(Path::new(path), AUDIO_RATE, 2, &wav_pcm).expect("write wav");
        println!("WAV written: {path} ({} bytes)", wav_pcm.len() + 44);
    }
    println!(
        "DONE frames={total_frames} fps={fps} start_sample={start_sample} aggregate_hash={aggregate_hash:016x}"
    );
}

fn rgb565_row_to_rgb888(row: &[u8; WIDTH * 2], dst: &mut [u8]) {
    for (i, chunk) in row.chunks_exact(2).enumerate() {
        let px = u16::from_le_bytes([chunk[0], chunk[1]]);
        let r5 = (px >> 11) & 0x1F;
        let g6 = (px >> 5) & 0x3F;
        let b5 = px & 0x1F;
        dst[i * 3] = ((r5 << 3) | (r5 >> 2)) as u8;
        dst[i * 3 + 1] = ((g6 << 2) | (g6 >> 4)) as u8;
        dst[i * 3 + 2] = ((b5 << 3) | (b5 >> 2)) as u8;
    }
}

fn write_wav(path: &Path, rate: u32, channels: u16, pcm: &[u8]) -> std::io::Result<()> {
    let mut f = BufWriter::new(File::create(path)?);
    let data_len = pcm.len() as u32;
    let byte_rate = rate * channels as u32 * 2;
    let block_align = channels * 2;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    f.write_all(pcm)?;
    Ok(())
}

/// Minimal zero-dependency uncompressed (stored DEFLATE) 24-bit RGB PNG writer.
fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> std::io::Result<()> {
    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(&[137, 80, 78, 71, 13, 10, 26, 10])?;

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    write_png_chunk(&mut f, b"IHDR", &ihdr)?;

    let row_stride = width as usize * 3;
    let mut raw = Vec::with_capacity((row_stride + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0); // filter type 0 (None)
        raw.extend_from_slice(&rgb[y * row_stride..(y + 1) * row_stride]);
    }

    // Zlib stream with stored (uncompressed) DEFLATE blocks
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut pos = 0;
    while pos < raw.len() {
        let len = (raw.len() - pos).min(65535);
        let is_last = if pos + len >= raw.len() { 1u8 } else { 0u8 };
        zlib.push(is_last);
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + len]);
        pos += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    write_png_chunk(&mut f, b"IDAT", &zlib)?;
    write_png_chunk(&mut f, b"IEND", &[])?;
    Ok(())
}

fn write_png_chunk(w: &mut impl Write, kind: &[u8; 4], data: &[u8]) -> std::io::Result<()> {
    w.write_all(&(data.len() as u32).to_be_bytes())?;
    w.write_all(kind)?;
    w.write_all(data)?;
    let mut crc = crc32_update(0xFFFF_FFFF, kind);
    crc = crc32_update(crc, data);
    w.write_all(&(!crc).to_be_bytes())?;
    Ok(())
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}
