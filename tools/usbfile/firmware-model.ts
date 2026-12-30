// RP2040JS fixture. The grant flows through a KHD1 peer and the local Shell.
import assert from "node:assert/strict";
import { OP, STATUS, crc32, decode, encode, empty, join, u16, u32, view, type Frame } from "./protocol.ts";

function keyFrame(kind: number, data: number[]): Uint8Array {
  const body = [kind, data.length, ...data];
  let crc = 0;
  for (const byte of body) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++) crc = ((crc << 1) ^ ((crc & 128) ? 7 : 0)) & 255;
  }
  return Uint8Array.of(0x7e, ...body, crc);
}

interface Model {
  enabled: boolean;
  incoming: Buffer[][];
  chip: { clock: { micros: number }; uart: { feedByte(byte: number): void }[] };
  wait(stage: string, condition: () => unknown): Generator;
  enumerate(composite: boolean, resetStarted: boolean, usbfile: boolean): Generator;
  write(ep: number, bytes: Uint8Array, stage: string): Generator;
  read(ep: number, stage: string): Generator<unknown, Buffer>;
  cdc(command: string, expected: string | RegExp): Generator;
  controlOut(packet: Uint8Array, label: string): Generator;
}

type Setup = (type: number, request: number, value: number, index: number, length: number) => Uint8Array;

export function* probeUsbFile(test: Model, setup: Setup) {
  yield* test.wait("USB controller", () => test.enabled);
  yield* test.enumerate(false, false, true);
  yield* test.controlOut(setup(0x21, 0x22, 3, 0, 0), "DTR on console interface");
  assert.match((yield* test.read(2, "console banner")).toString(), /LittleDOʳS USB CDC/);
  yield* test.read(2, "console reset");
  assert.match((yield* test.read(2, "console boot")).toString(), /^native=hello-ok/);
  yield* test.read(2, "console prompt");
  yield* test.cdc("VER\r", /A:\/> /);
  console.log("USBFILE: two CDC functions enumerate and Native Shell remains operational");
}

export function* exerciseUsbFile(test: Model, setup: Setup, keySpacingUs = 2500, maintenance = false) {
  const clock = test.chip.clock;
  const press = function* (line: string) {
    const feed = (record: Uint8Array) => {
      for (const byte of record) test.chip.uart[0].feedByte(byte);
    };
    feed(keyFrame(0xc5, [75, 72, 68, 75, 1, 1]));
    for (const letter of line) {
      const deadline = clock.micros + keySpacingUs;
      yield* test.wait("KHD1 spacing", () => clock.micros >= deadline);
      const code = letter.charCodeAt(0);
      const usage = letter === "\r" ? 0x28 : letter === " " ? 0x2c : code - 65 + 4;
      feed(keyFrame(1, [usage, 0, 1, code]));
    }
    const deadline = clock.micros + Math.max(8000, 3 * keySpacingUs);
    yield* test.wait("local shell consumes the command", () => clock.micros >= deadline);
  };
  const dtr = function* (value: number, iface = 2) {
    yield* test.controlOut(setup(0x21, 0x22, value, iface, 0), "set CDC DTR");
  };
  const request = (op: number, id: number, generation: number, payload = empty) =>
    encode({ op, id, generation, payload, status: 0 });
  const send = function* (frame: Uint8Array) {
    for (let offset = 0; offset < frame.length; offset += 13) {
      yield* test.write(4, frame.subarray(offset, offset + 13), "USBFILE OUT");
    }
  };
  const exchange = function* (frame: Uint8Array): Generator<unknown, Frame> {
    yield* send(frame);
    let reply = yield* test.read(4, "USBFILE IN (header)");
    const length = 24 + view(reply).getUint16(16, true);
    while (reply.length < length) {
      reply = Buffer.concat([reply, yield* test.read(4, "USBFILE IN (payload)")]);
    }
    if (length % 64 === 0) assert.equal((yield* test.read(4, "USBFILE IN ZLP")).length, 0);
    return decode(reply);
  };
  yield* test.wait("USB controller", () => test.enabled);
  yield* test.enumerate(false, false, true);

  yield* dtr(3);
  yield* send(request(OP.HELLO, 1, 0, Uint8Array.of(1, 1)));
  const deadline = clock.micros + 15_000;
  yield* test.wait("USBFILE remains disabled", () => clock.micros >= deadline);
  assert.equal(test.incoming[4].length, 0);
  yield* dtr(0);

  // More rounds than the VFS handle table capacity. A leak on DTR loss
  // eventually prevents OPEN_READ even though each protocol session is fresh.
  let lastGeneration = 0;
  for (let round = 0; round < 6; round++) {
    yield* press("USBFILE RO\r");
    yield* dtr(3);
    const hello = yield* exchange(request(OP.HELLO, 1, 0, Uint8Array.of(1, 1)));
    assert.equal(hello.status, 0);
    assert.ok(hello.generation > lastGeneration);
    lastGeneration = hello.generation;
    const open = yield* exchange(request(OP.OPEN_READ, 2, lastGeneration, Buffer.from("/docs/readme.txt")));
    assert.equal(open.status, 0);
    const read = request(OP.READ, 3, lastGeneration, join(open.payload.subarray(0, 8), u16(512)));
    const readStart = clock.micros;
    const data = yield* exchange(read);
    if (round === 0) {
      console.log(JSON.stringify({ usbfileModelReadBytes: data.payload.length, modelRoundTripUs: clock.micros - readStart }));
    }
    assert.match(Buffer.from(data.payload).toString(), /Profile: kagura-hd-rp2040/u);
    assert.deepEqual(yield* exchange(read), data);
    if (round === 5) {
      // Keep the file session active and open the independent console.
      yield* dtr(3, 0);
      assert.match((yield* test.read(2, "console banner")).toString(), /LittleDOʳS USB CDC/);
      yield* test.read(2, "console reset");
      yield* test.read(2, "console boot");
      yield* test.read(2, "console prompt");
      yield* test.cdc("VER\r", /A:\/> /);
      const volumes = yield* exchange(request(OP.LIST_VOLUMES, 4, lastGeneration));
      assert.deepEqual([...volumes.payload], [1]);
      const space = yield* exchange(request(OP.GET_SPACE, 5, lastGeneration, Uint8Array.of(1)));
      assert.equal(space.payload[0], 1);
      assert.equal(view(space.payload).getUint32(1, true), 448 * 4096);
      const listing = yield* exchange(request(OP.LIST_DIR, 6, lastGeneration, join(u32(0), Buffer.from("/docs"))));
      assert.equal(listing.status, 0);
      assert.equal(Buffer.from(listing.payload.subarray(6)).toString(), "readme.txt");
      const stat = yield* exchange(request(OP.STAT, 7, lastGeneration, Buffer.from("/docs/readme.txt")));
      assert.equal(stat.status, 0);
      assert.equal(view(stat.payload).getUint32(2, true), data.payload.length);
      const close = yield* exchange(request(OP.CLOSE, 8, lastGeneration, open.payload.subarray(0, 8)));
      assert.equal(view(close.payload).getUint32(0, true), crc32(data.payload));
      const mutation = yield* exchange(request(OP.REMOVE, 9, lastGeneration, Buffer.from("/docs/readme.txt")));
      assert.equal(mutation.status, STATUS.READ_ONLY);
      assert.equal((yield* exchange(request(OP.DISCONNECT, 10, lastGeneration))).status, 0);
      yield* test.cdc("TYPE /docs/readme.txt\r", /Profile: kagura-hd-rp2040/u);
    }
    if (round === 1) {
      yield* press("USBFILE OFF\r");
      yield* send(request(OP.CLOSE, 4, lastGeneration, open.payload.subarray(0, 8)));
      const revoked = clock.micros + 15_000;
      yield* test.wait("local revocation", () => clock.micros >= revoked);
      assert.equal(test.incoming[4].length, 0);
      yield* dtr(0);
    } else if (round === 2) {
      // The outstanding file owner must also retire on a USB bus reset.
      yield* test.enumerate(false, false, true);
    } else {
      yield* dtr(0);
    }
  }
  if (maintenance) {
    const hid = (usage: number, modifiers = 0, code = 0) => {
      for (const byte of keyFrame(1, [usage, modifiers, 1, code])) test.chip.uart[0].feedByte(byte);
    };
    hid(0x4c, 0x05); // Ctrl+Alt+Delete
    yield* press("USBFILE RO\r");
    yield* dtr(3);
    yield* send(request(OP.HELLO, 1, 0, Uint8Array.of(1, 1)));
    const blocked = clock.micros + 25_000;
    yield* test.wait("modal menu blocks a Shell grant", () => clock.micros >= blocked);
    assert.equal(test.incoming[4].length, 0, "menu key input reached the Shell");
    yield* dtr(0);
    for (let attempt = 0; attempt < 2; attempt++) {
      const waitUntil = clock.micros + 45_000;
      yield* test.wait("local menu settles", () => clock.micros >= waitUntil);
      hid(0x29, 0, 27); // Esc returns to the Shell
    }
    const resumed = clock.micros + 45_000;
    yield* test.wait("Shell resumes local entry", () => clock.micros >= resumed);
    yield* test.enumerate(false, false, true);
    yield* press("USBFILE RO\r");
    yield* dtr(3);
    const hello = yield* exchange(request(OP.HELLO, 1, 0, Uint8Array.of(1, 1)));
    assert.equal(hello.status, 0);
    yield* dtr(0);
    console.log("Maintenance KHD1: reserved chord and modal key isolation PASS");
  }
  console.log("USBFILE RP2040: composite descriptors, KHD1 local consent, replay, DTR reclamation, read-only policy and independent Shell PASS");
}
