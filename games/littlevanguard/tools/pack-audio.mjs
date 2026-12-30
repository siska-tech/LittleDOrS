#!/usr/bin/env node
// Convert approved musical masters and recorded radio into an LVA1 runtime bank.
// Run: node tools/pack-audio.mjs MASTER_DIRECTORY path/to/LVAUDIO.PAK
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const rate = 16_000;
const blockSamples = 256;
const blockBytes = 132;
const limit = 2 * 1024 * 1024;
const music = ['title', 'ocean', 'cavern', 'citadel', 'boss', 'ending'];
const radio = [
  'launch', 'fleet', 'targets', 'upgraded', 'massive',
  'hostile', 'critical', 'assault', 'destroyed', 'accomplished',
];
const step = [
  7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60,
  66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371,
  408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707,
  1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484,
  7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385,
  24623, 27086, 29794, 32767,
];
const indexDelta = [-1, -1, -1, -1, 2, 4, 6, 8];

const clamp = (n, low, high) => Math.max(low, Math.min(high, n));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');

function pcm16(path, voice) {
  const filters = voice ? 'highpass=f=340,lowpass=f=3000' : 'highpass=f=28,lowpass=f=7400';
  const result = spawnSync('ffmpeg', [
    '-nostdin', '-v', 'error', '-i', path, '-af', filters,
    '-ar', String(rate), '-ac', '1', '-f', 's16le', 'pipe:1',
  ], { maxBuffer: 8 * 1024 * 1024 });
  if (result.status !== 0) {
    throw new Error(result.error?.message ?? result.stderr.toString());
  }
  const pcm = new Int16Array(result.stdout.length / 2);
  for (let i = 0; i < pcm.length; i++) pcm[i] = result.stdout.readInt16LE(i * 2);
  return pcm;
}

function normalizeAndFade(pcm, target, ramp) {
  const peak = pcm.reduce((max, sample) => Math.max(max, Math.abs(sample)), 0);
  if (peak < 64) throw new Error('Recording contains no usable signal');
  const gain = Math.min(4, target / peak);
  for (let i = 0; i < pcm.length; i++) {
    const edge = Math.min(1, i / ramp, (pcm.length - 1 - i) / ramp);
    pcm[i] = Math.round(pcm[i] * gain * edge);
  }
  return pcm;
}

function prepareLoop(pcm) {
  // Join with a short wrap crossover. The boundary is the original head at
  // crossover end, so its first derivative follows the source near that point.
  const overlap = Math.min(800, Math.floor(pcm.length / 8));
  if (overlap < 64) throw new Error('BGM master is too short');
  const loop = pcm.slice(overlap);
  for (let i = 0; i < overlap; i++) {
    const alpha = (i + 1) / overlap;
    const at = loop.length - overlap + i;
    loop[at] = Math.round(loop[at] * (1 - alpha) + pcm[i] * alpha);
  }
  const peak = loop.reduce((max, sample) => Math.max(max, Math.abs(sample)), 1);
  const gain = Math.min(2, 23_000 / peak);
  for (let i = 0; i < loop.length; i++) loop[i] = Math.round(loop[i] * gain);
  return loop;
}

function encode(pcm) {
  const encoded = Buffer.alloc(Math.ceil(pcm.length / blockSamples) * blockBytes);
  let index = 0;
  for (let start = 0; start < pcm.length; start += blockSamples) {
    let predictor = pcm[start];
    const block = start / blockSamples * blockBytes;
    encoded.writeInt16LE(predictor, block);
    encoded[block + 2] = index;
    for (let sample = 1; sample < blockSamples && start + sample < pcm.length; sample++) {
      const scale = step[index];
      let diff = pcm[start + sample] - predictor;
      let code = diff < 0 ? 8 : 0;
      let change = scale >> 3;
      diff = Math.abs(diff);
      if (diff >= scale) { code |= 4; diff -= scale; change += scale; }
      if (diff >= (scale >> 1)) { code |= 2; diff -= scale >> 1; change += scale >> 1; }
      if (diff >= (scale >> 2)) { code |= 1; change += scale >> 2; }
      predictor = clamp(predictor + (code & 8 ? -change : change), -32_768, 32_767);
      index = clamp(index + indexDelta[code & 7], 0, 88);
      const nibble = sample - 1;
      encoded[block + 4 + (nibble >> 1)] |= code << ((nibble & 1) * 4);
    }
  }
  return encoded;
}

function preparedRadio(take, start, end) {
  const clip = take.slice(Math.round(start * rate), Math.round(end * rate));
  // Retain 50ms of quiet on each end when the source has suitable silence.
  const step = rate / 100;
  let first = 0;
  let last = clip.length;
  const silent = (at, endAt) => {
    let energy = 0;
    for (let i = at; i < endAt; i++) energy += clip[i] * clip[i];
    return energy < 150 * 150 * (endAt - at);
  };
  while (first + step < last && silent(first, first + step)) first += step;
  while (last - step > first && silent(last - step, last)) last -= step;
  return normalizeAndFade(clip.slice(Math.max(0, first - 800), last + 800), 18_000, 96);
}

const [masterDir, output, mode] = process.argv.slice(2);
if (!masterDir || !output || (mode && mode !== '--partial')) {
  console.error('Usage: node tools/pack-audio.mjs MASTER_DIRECTORY OUTPUT.PAK [--partial]');
  process.exit(2);
}

const timelinePath = join(masterDir, 'radio-timing.json');
const radioPath = join(masterDir, 'radio.wav');
const timeline = existsSync(timelinePath) ? JSON.parse(readFileSync(timelinePath, 'utf8')) : null;
const take = existsSync(radioPath) ? pcm16(radioPath, true) : null;
if (take && (!Array.isArray(timeline) || timeline.length !== radio.length)) {
  throw new Error('Provide ten reviewed [start, end] second ranges in radio-timing.json');
}

const directory = Buffer.alloc(8 + 8 * (music.length + radio.length));
directory.write('LVA1', 0, 'ascii');
directory.writeUInt16LE(music.length + radio.length, 4);
directory.writeUInt16LE(rate, 6);
const payloads = [directory];
const clips = [];
let offset = directory.length;

for (const [id, name] of [...music, ...radio].entries()) {
  const voice = id >= music.length;
  const file = voice && take ? radioPath : join(masterDir, name + '.wav');
  if (!existsSync(file)) {
    if (mode === '--partial') continue;
    throw new Error('Missing approved source WAV for ' + name);
  }
  let pcm;
  if (!voice) {
    pcm = prepareLoop(pcm16(file, false));
  } else if (take) {
    const [start, end] = timeline[id - music.length];
    if (!(0 <= start && start < end && end <= take.length / rate)) {
      throw new Error('Invalid reviewed radio range for ' + name);
    }
    pcm = preparedRadio(take, start, end);
  } else {
    const source = pcm16(file, true);
    pcm = preparedRadio(source, 0, source.length / rate);
  }
  const encoded = encode(pcm);
  if (offset + encoded.length > limit) throw new Error('LVA1 exceeds 2 MiB');
  directory.writeUInt32LE(offset, 8 + 8 * id);
  directory.writeUInt32LE(pcm.length, 12 + 8 * id);
  payloads.push(encoded);
  clips.push({
    id, name, voice, samples: pcm.length, bytes: encoded.length,
    sourceSha256: sha(readFileSync(file)), encodedSha256: sha(encoded),
  });
  offset += encoded.length;
}

if (clips.length === 0) throw new Error('No approved masters found');
const pack = Buffer.concat(payloads, offset);
mkdirSync(dirname(output), { recursive: true });
writeFileSync(output, pack);
writeFileSync(output + '.json', JSON.stringify({
  format: 'LVA1', samplesPerSecond: rate, bytes: pack.length, sha256: sha(pack), clips,
}, null, 2) + '\n');
console.log('LVA1 bank: ' + pack.length + ' bytes, ' + clips.length + ' clips');
