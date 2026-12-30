// SPDX-License-Identifier: Apache-2.0
// Every request to draw is also drawn by the model itself (panel.js); the
// panel must agree when a PRESENT is complete. Inserted by run-model.mjs and
// bench-model.mjs into scripts/app15/test-product-lifecycle.mjs.
export const panelHook = "    imeObserve(pendingApi, status);\n    if (operation === 0x120000 && status === 0) {\n      const at = input - 0x20000000, op = chip.sram[at + 2];\n      if (op === 4) panel.polled(chip.sram[at + 3], chip.readUint8(pendingApi.output + 3), session.path); else panel.request(chip.sram.subarray(at, at + length), session.path);\n    }";
export const panelVerdict = 'console.log(JSON.stringify({ panel: { compared: panel.compared, transfers: panel.transfers, otherFormats: panel.other, wrong: panel.wrong.length, firstWrong: panel.wrong[0] } })); if (panel.wrong.length) evidence.failures.push({ label: "panel", ...panel.wrong[0] });';
