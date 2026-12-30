import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { join } from "node:path";

const output = process.argv[2];
if (!output) throw new Error("usage: node tools/usbfile/build-stage1.mjs OUTPUT");
mkdirSync(output, { recursive: true });
writeFileSync(join(output, "package.json"), JSON.stringify({ type: "module" }));
for (const name of ["client", "protocol", "web-serial"]) {
  const source = new URL(name + ".ts", import.meta.url);
  const module = stripTypeScriptTypes(readFileSync(source, "utf8"));
  writeFileSync(join(output, name + ".js"), module.replace(/(from "\.\/[\w-]+)\.ts"/g, '$1.js"'));
}
for (const name of ["stage1.html", "stage1.js"]) {
  copyFileSync(new URL(name, import.meta.url), join(output, name));
}
