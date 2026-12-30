const width = 320, height = 320, rate = 16000;
const canvas = document.querySelector('canvas');
const view = canvas.getContext('2d');
const image = view.createImageData(width, height);
const response = await fetch('./littlevanguard_sim.wasm');
const {instance: {exports: game}} = await WebAssembly.instantiate(await response.arrayBuffer());
const secretKey = 'littlevanguard-save-v1';
const save = () => new Uint8Array(game.memory.buffer, game.save_address(), 16);
const initial = localStorage.getItem(secretKey);
if (initial?.length === 32 && /^[0-9a-f]+$/.test(initial)) {
    save().set(initial.match(/../g).map(byte => Number.parseInt(byte, 16)));
}
game.reset();
const bankResponse = await fetch('./LVAUDIO.PAK');
if (bankResponse.ok) {
    const bytes = new Uint8Array(await bankResponse.arrayBuffer());
    if (bytes.length <= 2 * 1024 * 1024) {
        new Uint8Array(game.memory.buffer, game.bank_address(), bytes.length).set(bytes);
        game.mount_bank(bytes.length);
    }
}
const keys = new Map(Object.entries({
    ArrowUp: 1, ArrowDown: 2, ArrowLeft: 4, ArrowRight: 8,
    F5: 16, KeyZ: 16, Enter: 16,
    F4: 32, KeyX: 32,
    F3: 64, KeyC: 64,
    F2: 128, Space: 128, KeyP: 128,
    Escape: 256,
}));
let held = 0, pressed = 0, oldSave = initial;
window.addEventListener('keydown', event => {
    const bit = keys.get(event.code);
    if (!bit) return;
    event.preventDefault();
    if (!(held & bit)) pressed |= bit;
    held |= bit;
});
window.addEventListener('keyup', event => {
    const bit = keys.get(event.code);
    if (bit) {event.preventDefault(); held &= ~bit;}
});
window.addEventListener('blur', () => {held = 0; pressed = 0;});

let audio, nextSample = 0, fraction = 0;
document.querySelector('#start').addEventListener('click', async event => {
    audio ??= new AudioContext();
    await audio.resume();
    event.target.textContent = 'Audio enabled';
    event.target.disabled = true;
});
function mix() {
    if (!audio || audio.state !== 'running') return;
    nextSample = Math.max(nextSample, audio.currentTime + 0.032);
    if (nextSample > audio.currentTime + .15) return;
    fraction += rate;
    const frames = Math.floor(fraction / 30);
    fraction %= 30;
    const pcm = new Int16Array(game.memory.buffer, game.sound(frames), frames);
    const buffer = audio.createBuffer(1, frames, rate);
    buffer.copyToChannel(Float32Array.from(pcm, value => value / 32768), 0);
    const src = new AudioBufferSourceNode(audio, {buffer});
    src.connect(audio.destination);
    src.start(nextSample);
    nextSample += frames / rate;
}
document.querySelector('#capture').addEventListener('click', () => {
    const link = document.createElement('a');
    link.href = canvas.toDataURL('image/png');
    link.download = 'littlevanguard.png';
    link.click();
});
let last = 0;
function frame(now) {
    if (now >= last) {
        last = Math.max(now - 34, last) + 1000 / 30;
        const exit = game.update(held, pressed);
        pressed = 0;
        const record = Array.from(save(), byte => byte.toString(16).padStart(2, '0')).join('');
        if (record !== oldSave) {localStorage.setItem(secretKey, record); oldSave = record;}
        if (exit) game.reset();
        const pixels = new Uint16Array(game.memory.buffer, game.draw(), width * height);
        for (let index = 0; index < pixels.length; index++) {
            const pixel = pixels[index], offset = index * 4;
            image.data[offset] = ((pixel >> 11) & 31) * 255 / 31;
            image.data[offset + 1] = ((pixel >> 5) & 63) * 255 / 63;
            image.data[offset + 2] = (pixel & 31) * 255 / 31;
            image.data[offset + 3] = 255;
        }
        view.putImageData(image, 0, 0);
        mix();
    }
    requestAnimationFrame(frame);
}
requestAnimationFrame(frame);

