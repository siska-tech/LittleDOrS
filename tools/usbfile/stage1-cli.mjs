// SPDX-License-Identifier: Apache-2.0
import { spawn, spawnSync } from "node:child_process";
import { createReadStream } from "node:fs";
import { link, mkdtemp, open, rm, rmdir, stat } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { once } from "node:events";
import { Client, CommitOutcomeUnknown } from "./client.ts";
import { FRAME, HEADER, frameSize } from "./protocol.ts";

const usage = `Usage:
  node tools/usbfile/stage1-cli.mjs COM LOCATION list REMOTE_DIRECTORY
  node tools/usbfile/stage1-cli.mjs COM LOCATION stat REMOTE_FILE
  node tools/usbfile/stage1-cli.mjs COM LOCATION get REMOTE_FILE NEW_LOCAL_FILE
  node tools/usbfile/stage1-cli.mjs COM LOCATION put LOCAL_FILE NEW_DATA_NAME
  node tools/usbfile/stage1-cli.mjs COM LOCATION stage LDP_TOOL LOCAL_LDP NEW_VERSION.ldp
  node tools/usbfile/stage1-cli.mjs verify LDP_TOOL LOCAL_LDP
  node tools/usbfile/stage1-cli.mjs xap-command activate|run|rollback VERSION.ldp`;

function name(value, extension = "") {
  if (!/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}$/.test(value) || !/[a-zA-Z0-9]$/.test(value) ||
      !value.endsWith(extension) || value.toLowerCase().endsWith(".tmp")) {
    throw new Error("Invalid SD file name");
  }
  return value;
}

function verify(tool, file) {
  const verification = spawnSync(resolve(tool), ["verify", resolve(file)], { encoding: "utf8", windowsHide: true });
  if (verification.error) throw verification.error;
  if (verification.status !== 0) throw new Error(verification.stderr?.trim() || "LDP1 verification failed");
  return verification.stdout.trim();
}

export function stdioTransport(child) {
  const exit = once(child, "exit");
  const output = child.stdout[Symbol.asyncIterator]();
  let input = Buffer.alloc(0);
  let closing;
  // A failed serial open may finish before the first request.
  exit.catch(() => {});
  child.stdin.on("error", () => {});
  return {
    async exchange(frame) {
      if (closing) throw new Error("File CDC transport closed");
      const prefix = Buffer.alloc(4);
      prefix.writeUInt32LE(frame.length);
      await new Promise((resolve, reject) => {
        child.stdin.write(Buffer.concat([prefix, frame]), error => error ? reject(error) : resolve());
      });
      while (input.length < HEADER || input.length < frameSize(input)) {
        const chunk = await output.next();
        if (chunk.done) throw new Error("File CDC transport ended before its reply");
        input = Buffer.concat([input, chunk.value]);
        if (input.length > FRAME) throw new Error("File CDC response exceeds frame bound");
      }
      if (input.length !== frameSize(input)) throw new Error("Unexpected bytes after File CDC response");
      const response = input;
      input = Buffer.alloc(0);
      return response;
    },
    close() {
      return closing ??= (async () => {
        child.stdin.end();
        const timeout = setTimeout(() => child.kill(), 500);
        try { await exit; } finally { clearTimeout(timeout); }
      })();
    },
  };
}

async function* fileChunks(path) {
  yield* createReadStream(path);
}

function windowsTransport(port, location) {
  if (process.platform !== "win32") throw new Error("The current File CDC CLI transport requires Windows");
  if (!/^COM[0-9]+$/i.test(port) || !location.startsWith("PCIROOT(")) throw new Error(usage);
  return stdioTransport(spawn("pwsh", [
    "-NoProfile", "-NonInteractive", "-File", fileURLToPath(new URL("./windows-file-cdc.ps1", import.meta.url)),
    port, location,
  ], { stdio: ["pipe", "pipe", "inherit"], windowsHide: true }));
}

async function download(client, remote, target) {
  const output = resolve(target);
  const directory = await mkdtemp(join(dirname(output), ".lduf-"));
  const staged = join(directory, "download");
  try {
    const writer = await open(staged, "wx");
    let result;
    try {
      result = await client.download(remote, async chunk => { await writer.writeFile(chunk); });
      await writer.sync();
    } finally {
      await writer.close();
    }
    await link(staged, output);
    return result;
  } finally {
    await rm(staged, { force: true });
    // Only this CLI's newly created directory is eligible for removal.
    await rmdir(directory);
  }
}

export async function main(argv, { connect = windowsTransport, log = console.log, verifyPackage = verify } = {}) {
  if (argv[0] === "--help" && argv.length === 1) return log(usage);
  if (argv[0] === "verify" && argv.length === 3) return log(verifyPackage(argv[1], argv[2]));
  if (argv[0] === "xap-command" && argv.length === 3) {
    const version = name(argv[2], ".ldp");
    if (argv[1] === "activate") return log("PKG ACTIVATE " + version);
    if (["run", "rollback"].includes(argv[1])) return log("RUN /sd/apps/" + version);
    throw new Error(usage);
  }
  const [port, location, operation, ...args] = argv;
  const counts = { list: 1, stat: 1, get: 2, put: 2, stage: 3 };
  if (!Object.hasOwn(counts, operation) || counts[operation] !== args.length || !port || !location) {
    throw new Error(usage);
  }
  let source;
  let size;
  let remote;
  if (operation === "put" || operation === "stage") {
    if (operation === "stage") {
      verifyPackage(args[0], args[1]);
      source = args[1];
      remote = "/sd/stage/" + name(args[2], ".ldp");
    } else {
      source = args[0];
      remote = "/sd/data/" + name(args[1]);
    }
    const info = await stat(source);
    if (!info.isFile()) throw new Error("Select a regular local file");
    size = info.size;
  }
  const commitTimeout = Math.min(120_000, Math.max(5000, Math.ceil((size ?? 0) / 512) * 50));
  const client = new Client(connect(port, location), 5000, commitTimeout);
  let failed = false;
  try {
    const { capabilities } = await client.connect();
    if (source !== undefined) {
      if (capabilities.mode !== 2) throw new Error("USBFILE RW must be granted from the target Shell");
      const result = await client.upload(remote, size, fileChunks(source));
      return log(JSON.stringify({ path: remote, ...result }));
    }
    if (operation === "stat") return log(JSON.stringify(await client.stat(args[0])));
    if (operation === "get") return log(JSON.stringify(await download(client, ...args)));
    for await (const entry of client.list(args[0])) log(JSON.stringify(entry));
  } catch (error) {
    failed = true;
    throw error;
  } finally {
    await client.disconnect().catch(error => { if (!failed) throw error; });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).catch(error => {
    if (error instanceof CommitOutcomeUnknown) {
      console.error(`${error.path}: COMMIT outcome unknown. Reconnect and inspect the file before taking further action.`);
    } else {
      console.error(error.message);
    }
    process.exitCode = 1;
  });
}
