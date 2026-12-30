import { Client, CommitOutcomeUnknown } from "./client.js";
import { openFilePort } from "./web-serial.js";

const form = document.querySelector("#transfer");
const result = document.querySelector("#result");
const button = form.querySelector("button");
if (!isSecureContext || !navigator.serial) {
  button.disabled = true;
  result.textContent = "Web Serial を利用できる安全なコンテキストが必要です。";
}

form.addEventListener("submit", async event => {
  event.preventDefault();
  const data = new FormData(form);
  const file = data.get("file");
  const directory = data.get("directory");
  if (!(file instanceof File) || !/^[A-Za-z0-9][A-Za-z0-9_.-]{0,62}$/.test(file.name) ||
      (directory === "stage" && !file.name.endsWith(".ldp"))) {
    result.textContent = "英数字で始まるファイル名を指定してください。ステージングには .ldp が必要です。";
    return;
  }
  const path = "/sd/" + directory + "/" + file.name;
  let client;
  button.disabled = true;
  result.textContent = "";
  try {
    const port = await navigator.serial.requestPort({
      filters: [{ usbVendorId: 0xc0de, usbProductId: 0xcaff }],
    });
    client = new Client(await openFilePort(port));
    const { capabilities } = await client.connect();
    if (capabilities.mode !== 2) throw new Error("対象機で USBFILE RW を許可してください。");
    result.textContent = path + " に転送中";
    const { size, crc32 } = await client.upload(path, file.size, file.stream());
    result.textContent = path + "  " + size + " B  CRC-32 " + crc32.toString(16).padStart(8, "0");
  } catch (error) {
    result.textContent = error instanceof CommitOutcomeUnknown
      ? path + " の公開結果は不明です。再接続後に読み取りで確認してください。"
      : String(error);
  } finally {
    try {
      await client?.disconnect();
    } catch (error) {
      result.textContent += "\n接続終了: " + String(error);
    }
    button.disabled = false;
  }
});
