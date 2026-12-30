import assert from "node:assert/strict";

const IME = 0x150010;
const SELECT = IME + 2, OPEN = IME + 5, SUBMIT = IME + 6, POLL = IME + 7, ACK = IME + 8;
const CAPS = IME + 0x20, EXTEND = IME + 0x21;
const boundaries = new Set([
  "before-commit-frame", "commit-frame", "before-commit-ack", "commit-ack",
  "suffix-frame", "before-suffix-ack", "suffix-ack",
  "before-next-conversion", "next-conversion-ack",
]);

export function imeQualification(chip, usb, sd, boundary, send, read, resources, duringConversion) {
  assert(!sd || boundaries.has(boundary), "unknown SD IME removal boundary");
  const records = new Map();
  const acked = [];
  const openings = [];
  const logs = [];
  const conversionOnly = Boolean(sd) && (duringConversion || process.env.LITTLEDORS_STAGE4C_CONVERSION_ONLY === "1");
  const faultOnly = Boolean(sd) && !conversionOnly && process.env.LITTLEDORS_STAGE4C_FAULT_ONLY === "1";
  const fullOperations = Boolean(sd) && process.env.LITTLEDORS_STAGE4D_FULL_OPERATIONS === "1";
  const latencies = [];
  const maxModelUsByOperation = {};
  let sdCaps = false, pendingPrefix = false, prefix = 0;
  let partialIssuedAt;
  let removal, withdrawn = false, staleRejected = false;
  let previousBinding, keyAt;
  let suffixAcknowledged = false, nextConversion = false;
  let coldOpenModelUs, liveLoad;

  function remove(at) {
    if (sd && boundary === at && removal === undefined) {
      removal = { at, modelUs: chip.clock.micros, reads: sd.reads, resources: resources() };
      sd.remove();
    }
  }

  return {
    enter({ operation, input }) {
      if (operation === EXTEND && read(input + 17, 1)[0] === 4) {
        pendingPrefix = true;
        partialIssuedAt ??= keyAt;
        remove("before-commit-frame");
      }
      if (operation === ACK && prefix) {
        const sequence = read(input + 12, 4).readUInt32LE();
        if (sequence === prefix) remove("before-commit-ack");
        if (sequence === prefix + 1) remove("before-suffix-ack");
      }
      if (nextConversion && operation === SUBMIT && read(input + 12, 1)[0] === 6) {
        remove("before-next-conversion");
      }
    },
    leave({ operation, input, length, output }, status) {
      if (operation === CAPS && status === 16) sdCaps ||= (read(output + 8, 1)[0] & 32) !== 0;
      if (operation === OPEN && status < 0 && status !== -3) {
        throw Error("product IME OPEN failed: " + status);
      }
      if (operation === OPEN && status === 4) {
        coldOpenModelUs ??= chip.clock.micros - keyAt;
        openings.push(read(input + 4, 4).readUInt32LE());
        records.clear();
      }
      if (operation === SELECT && status === 0 && read(input + 4, 4).readUInt32LE() === 0) {
        withdrawn = true;
      }
      if (operation === POLL && status === -1 && previousBinding?.equals(read(input, 12))) {
        staleRejected = true;
      }
      if (operation === POLL && status >= 20) {
        const frame = read(output, status);
        if (!removal) previousBinding = read(input, 12);
        const sequence = frame.readUInt32LE(8);
        const offset = frame.readUInt16LE(14);
        const kind = frame[2];
        let record = records.get(sequence);
        if (offset === 0 || !record) {
          record = { kind, sequence, body: Buffer.alloc(frame.readUInt16LE(12)), fragments: 0 };
          records.set(sequence, record);
        }
        frame.copy(record.body, offset, 20);
        record.fragments++;
        if (pendingPrefix && kind === 1) {
          prefix = sequence;
          previousBinding = read(input, 12);
          remove("commit-frame");
        }
        if (prefix && sequence === prefix + 1 && offset + status - 20 === record.body.length) {
          remove("suffix-frame");
        }
      }
      if (operation === ACK && status === 0) {
        const sequence = read(input + 12, 4).readUInt32LE();
        const record = records.get(sequence);
        if (record) {
          acked.push({ kind: record.kind, sequence, text: record.body.toString(), fragments: record.fragments });
          if (keyAt !== undefined) {
            latencies.push(chip.clock.micros - keyAt);
            keyAt = undefined;
          }
        }
        if (prefix && sequence === prefix) remove("commit-ack");
        if (prefix && sequence === prefix + 1) {
          suffixAcknowledged = true;
          if (partialIssuedAt !== undefined) {
            maxModelUsByOperation.partialCommit = chip.clock.micros - partialIssuedAt;
          }
          remove("suffix-ack");
        }
        if (nextConversion && sequence === prefix + 2) remove("next-conversion-ack");
      }
      if (operation === 1 && status >= 0) logs.push(read(input, length).toString());
    },
    keyIssued() { keyAt = chip.clock.micros; },
    *exercise() {
      if (sd) {
        const mountAt = chip.clock.micros + 800_000;
        yield* usb.wait("SD dictionary insertion", () => sd.reads > 0 && chip.clock.micros >= mountAt);
      }
      send(9);
      yield* usb.wait("IMJP OPEN", () => openings.length === 1);
      assert.equal(sdCaps, Boolean(sd), "Core selected the wrong JP engine");

      function* keyAck(code, modifiers = 0, operation = "input") {
        const before = acked.length;
        send(code, modifiers);
        if (operation === "conversion" && duringConversion && !liveLoad) {
          liveLoad = yield* duringConversion(() => acked.length === before);
        }
        yield* usb.wait("IMJP ACK after " + JSON.stringify(code), () => acked.length > before);
        const elapsed = latencies.at(-1);
        if (elapsed !== undefined) {
          maxModelUsByOperation[operation] = Math.max(maxModelUsByOperation[operation] ?? 0, elapsed);
        }
        return acked.at(-1);
      }

      if (!faultOnly) {
        for (const ch of sd ? "nihongo" : "Nihongo") yield* keyAck(ch);
        assert.equal((yield* keyAck(" ", 0, "conversion")).text, "日本語");
        assert.equal((yield* keyAck(13)).text, "日本語");
      }
      if (conversionOnly) {
        return { conversionOnly: Boolean(conversionOnly), coldOpenModelUs, maxModelUsByOperation, output: acked.at(-1).text, liveLoad,
          reads: sd.reads, writes: sd.writes };
      }
      function* viAndDirect() {
        const before = openings.length;
        send(9);
        yield* usb.wait("IMVI OPEN", () => openings.length > before);
        yield* keyAck("a");
        yield* keyAck("w");
        assert.equal((yield* keyAck(13)).text, "ă");
        withdrawn = false;
        send(9);
        yield* usb.wait("Direct selected", () => withdrawn);
        send("A");
        const next = chip.clock.micros + 200_000;
        yield* usb.wait("Direct A", () => chip.clock.micros >= next);
        send("b");
        const finish = chip.clock.micros + 200_000;
        yield* usb.wait("Direct Ab", () => chip.clock.micros >= finish);
        send(13);
        yield* usb.wait("Editor logged the line", () => logs.length > 0);
        return logs.at(-1);
      }
      if (!sd) {
        const line = yield* viAndDirect();
        assert.equal(line, "日本語ăAb");
        return { line, generations: openings, modelKeyToAckMaxUs: Math.max(...latencies), maxModelUsByOperation };
      }

      let committed = "";
      if (!faultOnly) {
        for (const ch of "kou") yield* keyAck(ch);
        const panel = yield* keyAck("k", 1, "panel");
        assert.equal([...panel.text].length, 1, "expected a single-kanji candidate");
        const panelChoice = yield* keyAck(" ", 0, "candidateMove");
        assert.equal([...panelChoice.text].length, 1);
        assert.notEqual(panelChoice.text, panel.text);
        assert.equal((yield* keyAck(13)).text, panelChoice.text);

        for (const ch of "sanbyakuen") yield* keyAck(ch);
        let numeric = yield* keyAck(" ", 0, "numericRule");
        if (fullOperations) {
          // SPACE advances the active clause. Select the whole reading for
          // numeric rules, matching the frozen adapter's independent suite.
          numeric = yield* keyAck("j", 1, "numericRule");
        }
        for (let attempt = 0; numeric.text !== "300円" && attempt < 20; attempt++) {
          numeric = yield* keyAck(" ", 0, "candidateMove");
        }
        assert.equal(numeric.text, "300円");
        assert.equal((yield* keyAck(13)).text, "300円");
        committed = "日本語" + panelChoice.text + "300円";
      }

      let raw;
      for (const ch of "ashitanoasarenrakusuru") raw = yield* keyAck(ch);
      const initial = yield* keyAck(" ", 0, "longConversion");
      if (fullOperations) {
        yield* keyAck("f", 1, "nextClause");
        yield* keyAck("b", 1, "previousClause");
        yield* keyAck("u", 1, "clauseWiden");
        yield* keyAck("n", 1, "clauseNarrow");
      }
      const widened = yield* keyAck("u", 1, "clauseWiden");
      assert(initial.text.length > 0 && widened.text.length > 0);
      send("p", 1);
      const afterNext = boundary === "before-next-conversion" || boundary === "next-conversion-ack";
      if (afterNext) {
        yield* usb.wait("Partial commit suffix ACK", () => suffixAcknowledged);
        nextConversion = true;
        send(" ");
      }
      yield* usb.wait("Direct recovery after " + boundary, () => removal && withdrawn);

      const prefixRecord = records.get(prefix);
      const suffix = records.get(prefix + 1);
      const applied = afterNext || ["suffix-frame", "before-suffix-ack", "suffix-ack"].includes(boundary);
      const restored = applied
        ? prefixRecord.body.toString() + suffix.body.toString()
        : raw.text;
      const settle = chip.clock.micros + 500_000;
      yield* usb.wait("draw Direct recovery", () => chip.clock.micros >= settle);
      const recovered = resources();
      assert(!recovered.leases.some(lease => lease.slot === 5), "SD IME XIP lease survived withdrawal");
      assert(!recovered.handles.some(handle => handle.owner === 1847755739), "SD IME VFS handle survived withdrawal");
      send(13);
      const finish = chip.clock.micros + 500_000;
      yield* usb.wait("draw restored reading", () => chip.clock.micros >= finish);
      if (faultOnly) {
        send(13);
        yield* usb.wait("Editor logged recovered line", () => logs.length > 0);
        assert.equal(logs.at(-1), restored);
        return { faultOnly, removal, recovered, applied, recoveredLine: logs.at(-1), raw: raw.text,
          modelKeyToAckMaxUs: Math.max(...latencies), maxModelUsByOperation, reads: sd.reads, writes: sd.writes };
      }
      sd.insert();
      const presentAt = chip.clock.micros + 800_000;
      yield* usb.wait("SD reinserted", () => sd.initializations > 1 && chip.clock.micros >= presentAt);
      send(9);
      yield* usb.wait("SD IMJP reopened", () => openings.length === 2);
      assert(openings[1] > openings[0], "SD IME generation was reused");
      yield* usb.wait("old IMJP generation rejected", () => staleRejected);
      for (const ch of "ka") yield* keyAck(ch);
      assert.equal((yield* keyAck(13)).text, "か");
      const line = yield* viAndDirect();
      assert.equal(line, committed + restored + "かăAb");
      return { removal, recovered, initial, widened, applied, recoveredLine: line, raw: raw.text,
        staleRejected, generations: openings, modelKeyToAckMaxUs: Math.max(...latencies), maxModelUsByOperation,
        reads: sd.reads, writes: sd.writes };
    },
  };
}
