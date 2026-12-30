/** Read-only Web Serial probe used to collect USBF8 hardware evidence. */
import { Client, type Transport } from "./client.ts";
import { decode, OP } from "./protocol.ts";
import { openFilePort, type Port } from "./web-serial.ts";

interface SerialRequest {
  requestPort(options: { filters: { usbVendorId: number; usbProductId: number }[] }): Promise<Port>;
}

interface Sample {
  op: number;
  requestId: number;
  ms: number;
  bytes: number;
  status: number;
}

const button = document.querySelector<HTMLButtonElement>("#run")!;
const result = document.querySelector<HTMLElement>("#result")!;
const path = document.querySelector<HTMLInputElement>("#path")!;
const repeats = document.querySelector<HTMLInputElement>("#repeats")!;
const expectedCrc = document.querySelector<HTMLInputElement>("#crc")!;
const label = document.querySelector<HTMLInputElement>("#label")!;
const serial = (navigator as Navigator & { serial?: SerialRequest }).serial;
document.querySelector<HTMLElement>("#environment")!.textContent =
  isSecureContext && serial ? "Web Serial 利用可" : "Web Serial を利用できる安全なコンテキストが必要です";

function summarize(samples: number[]) {
  const sorted = samples.toSorted((a, b) => a - b);
  if (!sorted.length) return null;
  return {
    n: sorted.length,
    meanMs: sorted.reduce((sum, value) => sum + value, 0) / sorted.length,
    p95Ms: sorted[Math.ceil(0.95 * sorted.length) - 1],
    maxMs: sorted.at(-1),
  };
}

button.addEventListener("click", async () => {
  const count = repeats.valueAsNumber;
  if (!serial || !Number.isInteger(count) || count < 1 || count > 64 || !/^[0-9a-f]{8}$/i.test(expectedCrc.value)) {
    result.textContent = "Web Serial、1〜64 回の反復、8 桁の既知 CRC-32 が必要です。";
    return;
  }
  button.disabled = true;
  const details: Record<string, unknown> = {
    timestamp: new Date().toISOString(), userAgent: navigator.userAgent, label: label.value,
    fixture: path.value, expectedCrc32: expectedCrc.value.toLowerCase(),
  };
  const samples: Sample[] = [];
  const runs: object[] = [];
  let client: Client | undefined;
  try {
    const port = await serial.requestPort({ filters: [{ usbVendorId: 0xc0de, usbProductId: 0xcaff }] });
    const base = await openFilePort(port);
    const measured: Transport = {
      close: () => base.close(),
      async exchange(request) {
        const begin = performance.now();
        const response = await base.exchange(request);
        const elapsed = performance.now() - begin;
        const reply = decode(response);
        samples.push({
          op: reply.op & 0x7f, requestId: reply.id, ms: elapsed, bytes: reply.payload.length, status: reply.status,
        });
        return response;
      },
    };
    client = new Client(measured);
    const hello = await client.connect();
    if (hello.capabilities.mode !== 1) throw new Error("RO セッションを確認できません");
    details.device = hello.device;
    details.capabilities = hello.capabilities;
    details.volumes = await client.volumes();
    const parent = path.value.slice(0, path.value.lastIndexOf("/")) || "/";
    let checked = 0;
    for await (const entry of client.list(parent)) {
      checked++;
      if (entry.name === path.value.slice(path.value.lastIndexOf("/") + 1)) break;
      if (checked === 128) break;
    }
    details.listRecords = checked;
    const metadata = await client.stat(path.value);
    if (metadata.directory || metadata.size === 0) throw new Error("計測には空でないファイルが必要です");
    details.stat = metadata;
    result.textContent = "ファイルを読み取り中です。この間に別の Shell CDC で応答時間を計測できます。";
    for (let attempt = 0; attempt < count; attempt++) {
      const start = performance.now();
      const download = await client.download(path.value, async () => {});
      const ms = performance.now() - start;
      const crc = download.crc32.toString(16).padStart(8, "0");
      if (crc !== details.expectedCrc32 || download.size !== metadata.size) {
        throw new Error(`fixture 照合失敗 (size=${download.size}, crc32=${crc})`);
      }
      runs.push({ bytes: download.size, ms, bytesPerSecond: download.size * 1000 / ms, crc32: crc });
    }
  } catch (error) {
    details.error = String(error);
  } finally {
    try { await client?.disconnect(); }
    catch (error) { details.disconnectError = String(error); }
    details.readRtt = summarize(samples.filter(sample => sample.op === OP.READ && !sample.status).map(sample => sample.ms));
    details.runs = runs;
    details.requests = samples;
    result.textContent = JSON.stringify(details, null, 2);
    button.disabled = false;
  }
});
