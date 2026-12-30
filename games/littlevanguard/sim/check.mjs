import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';

const locate = path => new URL(path, import.meta.url);
const wasm = await readFile(locate('target/wasm32-unknown-unknown/release/littlevanguard_sim.wasm'));
const bank = await readFile(locate('../assets/audio/LVAUDIO.PAK'));
const {instance: {exports: sim}} = await WebAssembly.instantiate(wasm);
sim.reset();
new Uint8Array(sim.memory.buffer, sim.bank_address(), bank.length).set(bank);
assert.equal(sim.mount_bank(bank.length), 1);
assert.equal(sim.mount_bank(bank.length), 0);

function drawHash() {
    const address = sim.draw();
    return createHash('sha256').update(new Uint8Array(sim.memory.buffer, address, 320 * 320 * 2)).digest('hex');
}

const title = drawHash();
let level = 0;
for (let i = 0; i < 45; i++) {
    sim.update(0, 0);
    const samples = new Int16Array(sim.memory.buffer, sim.sound(533), 533);
    for (const sample of samples) level = Math.max(level, Math.abs(sample));
}
assert.ok(level > 100, 'title music through the WebAssembly adapter');
sim.update(0, 4); // Left selects Cadet.
sim.update(16, 16); // Deploy.
for (let i = 0; i < 250; i++) sim.update(16, 0);
assert.notEqual(drawHash(), title);
sim.update(0, 128); // Pause.
const pause = drawHash();
assert.notEqual(pause, title);
sim.update(0, 128); // Resume.
assert.notEqual(drawHash(), pause);
sim.update(0, 256); // Quit confirmation.
assert.equal(sim.update(0, 16), 1);
const record = new Uint8Array(sim.memory.buffer, sim.save_address(), 16);
assert.equal(record[11], 0, 'difficulty persisted after quit');
sim.reset();
assert.equal(sim.update(0, 0), 0);
console.log('WASM display, input, pause, save and production-bank audio PASS');

