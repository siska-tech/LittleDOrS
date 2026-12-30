// SPDX-License-Identifier: Apache-2.0
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm, rmdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { MockDevice } from "./mock.ts";
import { decode, encode, OP } from "./protocol.ts";
import { main, stdioTransport } from "./stage1-cli.mjs";

test("CLI publishes new downloads and preserves existing local files", async () => {
  const directory = await mkdtemp(join(tmpdir(), "lduf-cli-"));
  try {
    const target = join(directory, "saved.txt");
    const device = new MockDevice();
    const content = Buffer.alloc(1031, 0xa5);
    device.files.set("/data/found", content);
    const connect = () => { device.grant(1); return device.open(); };
    const args = ["COM25", "PCIROOT(0)", "get", "/data/found", target];
    await main(args, { connect, log() {} });
    assert.deepEqual(await readFile(target), content);
    await writeFile(target, "original");
    await assert.rejects(main(args, { connect, log() {} }), { code: "EEXIST" });
    assert.equal(await readFile(target, "utf8"), "original");
  } finally {
    await rm(join(directory, "saved.txt"), { force: true });
    await rmdir(directory);
  }
});

test("CLI verifies a package before CDC admission and stages it under its requested version", async () => {
  const directory = await mkdtemp(join(tmpdir(), "lduf-cli-"));
  try {
    const local = join(directory, "fixture.ldp");
    await writeFile(local, "test input");
    const args = ["COM25", "PCIROOT(0)", "stage", "ldp.exe", local, "demo-v2.ldp"];
    const log = [];
    await assert.rejects(main(args, {
      connect: () => assert.fail("corrupt package opened a port"),
      verifyPackage: () => { throw new Error("invalid fixture"); },
    }), /invalid fixture/);

    const device = new MockDevice();
    const connect = () => {
      device.grant(2);
      const port = device.open();
      return {
        close: () => port.close(),
        exchange(packet) {
          const request = decode(packet);
          if (request.op !== OP.BEGIN_WRITE) return port.exchange(packet);
          const header = request.payload.subarray(0, 4);
          const path = Buffer.from(request.payload.subarray(4)).toString();
          assert.equal(path, "/sd/stage/demo-v2.ldp");
          return port.exchange(encode({ ...request, payload: Buffer.concat([header, Buffer.from("/data/demo-v2.ldp")]) }));
        },
      };
    };
    await main(args, { connect, verifyPackage() {}, log: line => log.push(line) });
    assert.equal(Buffer.from(device.files.get("/data/demo-v2.ldp")).toString(), "test input");
    await main(["xap-command", "rollback", "demo-v1.ldp"], { log: line => log.push(line) });
    assert.equal(log.at(-1), "RUN /sd/apps/demo-v1.ldp");
  } finally {
    await rm(join(directory, "fixture.ldp"), { force: true });
    await rmdir(directory);
  }
});

test("CLI pipe transport joins fragmented responses", async () => {
  const script = `
    let input = Buffer.alloc(0);
    process.stdin.on('data', chunk => {
      input = Buffer.concat([input, chunk]);
      if (input.length < 4) return;
      const length = input.readUInt32LE(0);
      if (input.length !== 4 + length) return;
      process.stdout.write(input.subarray(4, 9));
      setImmediate(() => process.stdout.write(input.subarray(9)));
    });
  `;
  const bridge = spawn(process.execPath, ["-e", script], { stdio: ["pipe", "pipe", "inherit"] });
  const port = stdioTransport(bridge);
  try {
    const frame = encode({ op: OP.HELLO, generation: 0, id: 1, status: 0, payload: Uint8Array.of(1, 1) });
    assert.deepEqual(await port.exchange(frame), Buffer.from(frame));
  } finally {
    await port.close();
  }
});
