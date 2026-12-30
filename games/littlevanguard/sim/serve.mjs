import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';

const files = new Map([
    ['/', ['index.html', 'text/html; charset=utf-8']],
    ['/play.mjs', ['play.mjs', 'text/javascript']],
    ['/littlevanguard_sim.wasm', ['target/wasm32-unknown-unknown/release/littlevanguard_sim.wasm', 'application/wasm']],
    ['/LVAUDIO.PAK', ['../assets/audio/LVAUDIO.PAK', 'application/octet-stream']],
]);
createServer(async (req, res) => {
    const entry = files.get(req.url);
    if (!entry) {res.writeHead(404).end(); return;}
    try {
        const bytes = await readFile(new URL(entry[0], import.meta.url));
        res.writeHead(200, {'Content-Type': entry[1], 'Cache-Control': 'no-store'}).end(bytes);
    } catch {
        res.writeHead(404).end('Build the simulator or audio package first.');
    }
}).listen(8787, '127.0.0.1', () => console.log('http://127.0.0.1:8787/'));

