import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { Client, CommitOutcomeUnknown } from "./client.ts";
import { MockDevice } from "./mock.ts";
import { openFilePort, type Port } from "./web-serial.ts";
import { OP, STATUS, ProtocolError, crc32, decode, encode, join, pathBytes, u32, empty } from "./protocol.ts";

function fixture() {
  const device = new MockDevice();
  device.files.set("/data/hello", Uint8Array.of(1, 2, 3));
  return device;
}

const status = (code: number) => (error: unknown) => error instanceof ProtocolError && error.status === code;
const bytes = (text: string) => new TextEncoder().encode(text);
const frame = (op: number, generation: number, id: number, payload = empty) =>
  encode({ op, generation, id, payload, status: 0 });
async function* chunks(value: Uint8Array) { yield value; }

test("golden packets round trip byte for byte and CRC agrees with IEEE reference", () => {
  const fixtures = readFileSync(new URL("./golden.hex", import.meta.url), "utf8").trim().split(/\r?\n/);
  for (const row of fixtures) {
    const [name, hex] = row.split(" ");
    const packet = Buffer.from(hex, "hex");
    assert.equal(Buffer.from(encode(decode(packet))).toString("hex"), hex, name);
  }
  assert.equal(crc32(bytes("123456789")), 0xcbf43926);
});

test("reference client browses and streams files through the mock", async () => {
  const device = fixture();
  device.grant(2);
  const client = new Client(device.open());
  const info = await client.connect();
  assert.equal(info.capabilities.mode, 2);
  assert.deepEqual(await client.volumes(), [{ id: 1, root: "/" }]);
  assert.equal((await client.space(1)).free, device.capacity - 3);
  const list = [];
  for await (const entry of client.list("/data")) list.push(entry.name);
  assert.deepEqual(list, ["hello"]);
  const value = Uint8Array.from({ length: 1399 }, (_, index) => index & 255);
  const upload = await client.upload("/data/next", value.length, chunks(value));
  await client.rename("/data/next", "/data/moved");
  assert.equal((await client.stat("/data/moved")).size, value.length);
  const retrieved: Uint8Array[] = [];
  const download = await client.download("/data/moved", async (chunk) => { retrieved.push(chunk); });
  assert.deepEqual(join(...retrieved), value);
  assert.deepEqual(download, upload);
  await client.mkdir("/data/empty");
  await client.remove("/data/empty");
  await client.remove("/data/moved");
  await client.disconnect();
  assert.throws(() => device.open(), status(STATUS.DENIED));
});

test("read-only consent, protected namespace, no replacement and disk full", async () => {
  const device = fixture();
  device.grant(1);
  const ro = new Client(device.open());
  await ro.connect();
  await assert.rejects(ro.remove("/data/hello"), status(STATUS.READ_ONLY));
  await ro.disconnect();
  device.grant(2);
  const rw = new Client(device.open());
  await rw.connect();
  await assert.rejects(rw.upload("/data/hello", 0, chunks(empty)), status(STATUS.EXISTS));
  await assert.rejects(rw.upload("/data/TEST.XSV", 0, chunks(empty)), status(STATUS.DENIED));
  await assert.rejects(rw.rename("/data/hello", "/sys/hello"), status(STATUS.DENIED));
  await assert.rejects(rw.upload("/data/full", device.capacity, chunks(empty)), status(STATUS.NO_SPACE));
  assert.throws(() => pathBytes("/data/../sys"), status(STATUS.INVALID));
  assert.throws(() => pathBytes("/data/\ud800"), status(STATUS.INVALID));
  assert.notDeepEqual(pathBytes("/data/é"), pathBytes("/data/e\u0301"));
  await rw.disconnect();
});

test("duplicate write commits once, stale session and stale token are refused", async () => {
  const device = fixture();
  device.grant(2);
  const transport = device.open();
  const hello = frame(OP.HELLO, 0, 1, bytes("\x01\x01"));
  const generation = decode(await transport.exchange(hello)).generation;
  const start = decode(await transport.exchange(frame(OP.BEGIN_WRITE, generation, 2, join(u32(3), pathBytes("/data/new")))));
  const data = bytes("abc");
  const write = frame(OP.WRITE_CHUNK, generation, 3, join(start.payload, u32(0), data));
  assert.deepEqual(await transport.exchange(write), await transport.exchange(write));
  const commit = frame(OP.COMMIT_WRITE, generation, 4, join(start.payload, u32(crc32(data))));
  const first = await transport.exchange(commit);
  assert.equal(decode(first).status, 0);
  assert.deepEqual(await transport.exchange(commit), first);
  assert.equal(device.used(), 6);
  const stale = decode(await transport.exchange(frame(OP.ABORT_WRITE, generation, 5, start.payload)));
  assert.equal(stale.status, STATUS.STALE_HANDLE);
  const old = decode(await transport.exchange(frame(OP.REMOVE, generation - 1, 6, bytes("/data/new"))));
  assert.equal(old.status, STATUS.STALE_SESSION);
  assert.equal(device.files.size, 2);
});

test("aborted, disconnected, short and corrupt transfers never publish content", async () => {
  const device = fixture();
  device.grant(2);
  const transport = device.open();
  const generation = decode(await transport.exchange(frame(OP.HELLO, 0, 1, Uint8Array.of(1, 1)))).generation;
  const path = "/data/staged";
  const token = decode(await transport.exchange(frame(OP.BEGIN_WRITE, generation, 2, join(u32(4), bytes(path))))).payload;
  await transport.exchange(frame(OP.WRITE_CHUNK, generation, 3, join(token, u32(0), bytes("ab"))));
  const commit = frame(OP.COMMIT_WRITE, generation, 4, join(token, u32(0)));
  assert.equal(decode(await transport.exchange(commit)).status, STATUS.VERIFY_FAILED);
  await transport.close();
  assert.equal(device.files.has(path), false);

  device.grant(2);
  const client = new Client(device.open());
  await client.connect();
  const controller = new AbortController();
  async function* cancelAfterChunk() {
    yield bytes("ab");
    controller.abort();
    yield bytes("cd");
  }
  await assert.rejects(client.upload(path, 4, cancelAfterChunk(), controller.signal), { name: "AbortError" });
  await assert.rejects(client.upload(path, 4, chunks(bytes("ab"))), /ended before/);
  assert.equal(device.files.has(path), false);
  assert.equal((await client.upload(path, 2, chunks(bytes("ab")))).size, 2);
  await client.disconnect();
});

test("simulated VFS failure, mutation conflict, failed INIT and failed STOP release access", async () => {
  const device = fixture();
  device.grant(2);
  device.failStart = true;
  assert.throws(() => device.open(), status(STATUS.IO));
  assert.throws(() => device.open(), status(STATUS.DENIED));
  device.failStart = false;
  device.grant(2);
  const client = new Client(device.open());
  await client.connect();
  device.nextFailure = STATUS.IO;
  await assert.rejects(client.stat("/data/hello"), status(STATUS.IO));
  device.conflict = true;
  await assert.rejects(client.remove("/data/hello"), status(STATUS.BUSY));
  device.failStop = true;
  await assert.rejects(client.disconnect(), status(STATUS.IO));
  device.failStop = false;
  device.grant(1);
  const next = new Client(device.open());
  await next.connect();
  assert.equal((await next.stat("/data/hello")).size, 3);
  await next.disconnect();
});

test("reference client closes the transport on response timeout", async () => {
  let closed = false;
  const client = new Client({
    async exchange() { return new Promise(() => {}); },
    async close() { closed = true; },
  }, 15);
  await assert.rejects(client.connect(), /timed out/);
  assert.equal(closed, true);
});

test("lost COMMIT reply is checked by reads after reconnect and never replays COMMIT", async () => {
  const device = fixture();
  device.grant(2);
  const original = device.open();
  let commits = 0;
  let aborts = 0;
  const interrupted = new Client({
    close: () => original.close(),
    async exchange(request) {
      if (decode(request).op === OP.ABORT_WRITE) aborts++;
      const response = await original.exchange(request);
      if (decode(request).op === OP.COMMIT_WRITE) {
        commits++;
        throw new Error("COMMIT reply lost");
      }
      return response;
    },
  });
  await interrupted.connect();
  const contents = bytes("verified after reconnect");
  const expected = { size: contents.length, crc32: crc32(contents) };
  await assert.rejects(interrupted.upload("/data/final", contents.length, chunks(contents)), error => {
    assert.ok(error instanceof CommitOutcomeUnknown);
    assert.equal(error.path, "/data/final");
    assert.deepEqual(error.expected, expected);
    assert.match(String(error.cause), /COMMIT reply lost/);
    return true;
  });
  assert.equal(commits, 1);

  device.grant(1);
  const observer = new Client(device.open());
  await observer.connect();
  assert.equal(await observer.inspectPublication("/data/final", expected), "content-matches");
  assert.equal(await observer.inspectPublication("/data/final", { ...expected, crc32: 0 }), "different");
  assert.equal(await observer.inspectPublication("/data/missing", expected), "absent");
  await observer.disconnect();
  assert.equal(commits, 1);
  assert.equal(aborts, 0);
});

test("an identical file from another transaction cannot resolve an uncertain COMMIT", async () => {
  const device = fixture();
  const path = "/data/same";
  const data = bytes("identical");
  const expected = { size: data.length, crc32: crc32(data) };
  device.grant(2);
  const transport = device.open();
  const first = new Client({
    close: () => transport.close(),
    async exchange(packet) {
      if (decode(packet).op === OP.COMMIT_WRITE) throw new Error("COMMIT never delivered");
      return transport.exchange(packet);
    },
  });
  await first.connect();
  await assert.rejects(first.upload(path, data.length, chunks(data)), CommitOutcomeUnknown);

  device.grant(2);
  const second = new Client(device.open());
  await second.connect();
  assert.deepEqual(await second.upload(path, data.length, chunks(data)), expected);
  await second.disconnect();

  device.grant(1);
  const observer = new Client(device.open());
  await observer.connect();
  assert.equal(await observer.inspectPublication(path, expected), "content-matches");
  await observer.disconnect();
});

test("Web Serial adapter handles arbitrary stream fragments and drops DTR", async () => {
  const device = fixture();
  device.grant(1);
  const transport = device.open();
  let sink!: ReadableStreamDefaultController<Uint8Array>;
  const signals: boolean[] = [];
  const port: Port = {
    async open() {},
    readable: new ReadableStream({ start(controller) { sink = controller; } }),
    writable: new WritableStream({
      async write(packet) {
        const reply = await transport.exchange(packet);
        for (let offset = 0; offset < reply.length; offset += 3) {
          sink.enqueue(reply.slice(offset, offset + 3));
        }
      },
    }),
    async setSignals({ dataTerminalReady }) { signals.push(dataTerminalReady); },
    async close() { await transport.close(); },
  };
  const client = new Client(await openFilePort(port));
  await client.connect();
  assert.equal((await client.stat("/data/hello")).size, 3);
  await client.disconnect();
  assert.deepEqual(signals, [true, false]);
});
