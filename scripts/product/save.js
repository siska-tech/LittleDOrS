// Documents and settings on the card, in the product as shipped: every
// standard application saves and saves again, then the model starts from the
// flash and the card of that run and reads everything back. Model evidence:
// the card obeys, a real one may not.
/** Every file under /DATA of the FAT16 card, by path. */
function cardFiles(image = sd.image) {
  const u16 = o => image.readUInt16LE(o), fat = u16(14) * 512, per = u16(22), root = fat + 2 * per * 512, data = root + u16(17) * 32, size = image[13] * 512, out = {};
  const chain = n => { const list = []; for (; n >= 2 && n < 0xfff0; n = u16(fat + n * 2)) list.push(image.subarray(data + (n - 2) * size, data + (n - 1) * size)); return Buffer.concat(list); };
  const walk = (dir, path) => {
    for (let at = 0; at < dir.length && dir[at]; at += 32) {
      if (dir[at] === 0xe5 || dir[at + 11] === 15 || dir[at + 11] & 8 || dir[at] === 46) continue;
      const name = dir.toString("latin1", at, at + 8).trim(), ext = dir.toString("latin1", at + 8, at + 11).trim();
      const full = path + "/" + name + (ext && "." + ext), body = chain(dir.readUInt16LE(at + 26));
      if (dir[at + 11] & 16) walk(body, full); else if (full.startsWith("/DATA")) out[full] = body.subarray(0, dir.readUInt32LE(at + 28));
    }
  };
  walk(image.subarray(root, data), "");
  return out;
}
const dirtyMark = () => sd.image[0x25] & 1;
const CTRL_S = key("s", 1);
/** Until no sector has been written for 300 ms. */
function* written(what, before) {
  const until = chip.clock.micros + 15e6;
  let last = sd.writes, since = chip.clock.micros;
  yield* usb.wait(what, () => {
    if (sd.writes !== last) { last = sd.writes; since = chip.clock.micros; }
    return chip.clock.micros > until || sd.writes > before && chip.clock.micros - since > 300_000;
  });
  if (sd.writes <= before) { graphics("nothing-written"); assert.fail(what + ": nothing was written"); }
  assert.equal(dirtyMark(), 0, what + ": the card is left dirty");
  yield* settle(200);
}
function* save(what, ...codes) {
  const before = sd.writes, t = chip.clock.micros;
  yield* press(...codes);
  yield* written(what, before);
  console.log(JSON.stringify({ saved: what, sectors: sd.writes - before, ms: Math.round((chip.clock.micros - t) / 1000) - 500 }));
}
function* open(initial, path) {
  yield* press(K.f2);
  for (let turn = 1; turn < 5; turn++) {
    yield* press(...Array(turn).fill(initial));
    const n = sessions.length;
    yield* press(K.enter);
    yield* usb.wait(path, () => sessions.length > n && session.init !== undefined);
    yield* settle(500);
    if (session.path === path) return session;
    if (session.path !== HOME) yield* press({ ...key(3), cancel: true });
    yield* ready(HOME); yield* press(K.f2);
  }
  assert.fail(path + " not found");
}
function same(files, path, text) { assert.equal(files[path]?.toString(), text, path + " of " + Object.keys(files)); }
function* saveScenario(name) {
  yield* settle(1500);
  const parts = { editor: saveEditor, notes: saveNotes, sheet: saveSheet, organizer: saveOrganizer, settings: saveSettings };
  if (parts[name]) {
    yield* parts[name]();
    console.log(JSON.stringify({ files: Object.fromEntries(Object.entries(cardFiles()).map(([k, v]) => [k, v.length < 80 ? v.toString() : v.length])) }));
  }
  if (name === "again") yield* saveAgain();
  if (name === "dirty") yield* saveDirty();
  if (name === "pull") yield* savePull();
  if (name === "ime") yield* saveIme();
  if (name === "sorcery") yield* saveSorcery();
}
const EDIT = "/bin/edit.xap", NOTES = "/bin/notes.xap", SHEET = "/bin/sheet.xap", ORG = "/bin/organizer.xap";
function* saveEditor() {
  const app = yield* open("e", EDIT);
  yield* type("first");
  yield* press(CTRL_S); graphics("editor-name");
  yield* save("new document", K.enter);
  yield* type(" second"); yield* save("same name", CTRL_S);
  yield* type(" third"); yield* save("and again", CTRL_S); graphics("editor-saved");
  const files = cardFiles();
  same(files, "/DATA/NEW.TXT", "first second third");
  same(files, "/DATA/BAK/NEW.TXT", "first second");
  assert.equal(files["/DATA/TMP/NEW.TXT"], undefined);
  yield* leave(EDIT, HOME); evidence.sd.push(record("Editor", app));
}
function* saveNotes() {
  const app = yield* open("n", NOTES); graphics("notes-list");
  yield* press(0x87); graphics("notes-name"); yield* press(K.enter); yield* type("a note"); yield* save("note", CTRL_S);
  yield* type("!"); yield* save("note again", CTRL_S); graphics("notes-saved");
  yield* leave(NOTES, HOME); evidence.sd.push(record("Notes", app));
}
function* saveSheet() {
  const app = yield* open("s", SHEET);
  yield* type("42"); yield* press(K.enter);
  yield* press(CTRL_S); yield* save("sheet", K.enter);
  yield* type("7"); yield* press(K.enter); yield* save("sheet again", CTRL_S); graphics("sheet-saved");
  yield* leave(SHEET, HOME); evidence.sd.push(record("Sheet", app));
  assert.match(cardFiles()["/DATA/SHEET.CSV"].toString(), /42[\s\S]*7/);
}
function* saveOrganizer() {
  const app = yield* open("o", ORG);
  yield* press(0x83); yield* press(K.enter); yield* type("buy milk");
  yield* save("to-do", K.enter);
  yield* save("to-do done", " "); graphics("organizer-saved");
  yield* leave(ORG, HOME); evidence.sd.push(record("Organizer", app));
  assert.match(cardFiles()["/DATA/TODO.TXT"].toString(), /buy milk/);
}
function* saveSettings() {
  const calm = sd.writes;
  yield* press(K.f2, K.right, K.right); yield* settle(2500);
  assert.equal(sd.writes, calm, "moving about writes nothing");
  yield* press(0x84, 0xd5, K.enter); graphics("settings");
  yield* press(K.right); yield* save("settings", K.enter); graphics("settings-saved");
  assert.match(cardFiles()["/DATA/SYSMGR0.CFG"].toString(), /lang=ja/);
}
/** A second start with the card of the first: settings, documents, a new
 *  generation of the settings. */
function* saveAgain() {
  graphics("manager-ja");
  const before = cardFiles()["/DATA/NEW.TXT"].toString();
  yield* press(0x84); yield* settle(500); graphics("system-ja");
  yield* press(0xd5, K.enter, K.right); yield* save("settings", K.enter); graphics("settings-vi");
  assert.match(cardFiles()["/DATA/SYSMGR1.CFG"].toString(), /lang=vi/);
  assert.match(cardFiles()["/DATA/SYSMGR0.CFG"].toString(), /lang=ja/);
  // Files -> /sd/data/NEW.TXT -> Editor.
  yield* press(K.f2); 
  yield* press(0xd2); graphics("apps-vi"); yield* press(K.enter); yield* ready("/bin/files.xap");
  yield* type("sd"); yield* press(K.enter); yield* type("data"); yield* press(K.enter); graphics("files-data");
  yield* type("new"); yield* press(K.enter); yield* ready(EDIT); graphics("editor-reread");
  yield* type("*"); yield* save("edited after a restart", CTRL_S);
  same(cardFiles(), "/DATA/NEW.TXT", "*" + before);
  same(cardFiles(), "/DATA/BAK/NEW.TXT", before);
}
/** Saving while the Japanese engine reads its dictionary on the same card,
 *  and a clause that cannot be resized. */
function* saveIme() {
  yield* open("e", EDIT);
  yield* imeOpen("Editor", true);
  yield* romaji("nihongo"); yield* keyAck(" ", 0, "convert"); yield* keyAck(K.enter, 0, "commit");
  yield* press(CTRL_S); yield* save("with the engine open", K.enter);
  same(cardFiles(), "/DATA/NEW.TXT", "日本語");
  yield* romaji("watashihagakuseidesu"); yield* keyAck(" ", 0, "convert"); yield* keyAck("f", CTRL, "next clause");
  graphics("last-clause");
  for (const [k, name] of [["u", "widen-refused"], ["n", "narrow-refused"]]) { yield* press(key(k, CTRL)); yield* settle(700); graphics(name); }
  yield* keyAck("b", CTRL, "previous clause"); graphics("first-clause");
  yield* keyAck("u", CTRL, "widen"); graphics("widened");
  yield* keyAck("n", CTRL, "narrow"); yield* keyAck(K.enter, 0, "commit");
  yield* save("a second time", CTRL_S); graphics("saved-with-ime");
  same(cardFiles(), "/DATA/NEW.TXT", "日本語わたしは学生です");
  same(cardFiles(), "/DATA/BAK/NEW.TXT", "日本語");
  yield* leave(EDIT, HOME);
}
/** The card was left in the middle of a write: said at once, never written. */
function* saveDirty() {
  graphics("manager-locked");
  const image = Buffer.from(sd.image);
  yield* press(0x84); graphics("system-locked");
  yield* open("e", EDIT);
  yield* type("text"); yield* press(CTRL_S); yield* settle(500); yield* press(K.enter); yield* settle(500); graphics("editor-replace"); yield* press(K.left); yield* press(K.enter); yield* settle(1500); graphics("editor-locked");
  assert.ok(image.equals(sd.image), "a dirty card was written");
  assert.equal(sd.writes, 0);
}
/** Out in the middle of a save, then in again. PULL_SAVE=first: the very first
    save, which also makes the folders. PULL_AFTER counts written sectors. */
function* savePull() {
  yield* open("e", EDIT);
  const first = process.env.PULL_SAVE === "first";
  yield* type("first"); yield* press(CTRL_S);
  if (!first) { yield* save("new document", K.enter); yield* type(" second"); }
  // Out at the very sector, not at the next look of the script.
  let count = sd.writes, at = count + Number(process.env.PULL_AFTER ?? 9), out = false;
  Object.defineProperty(sd, "writes", { configurable: true, get: () => count, set(v) { count = v; if (!out && v >= at) { out = true; sd.remove(); } } });
  const before = count;
  yield* press(first ? K.enter : CTRL_S);
  assert.ok(yield* within(20_000, "the card pulled out", () => out), `the save wrote only ${count - before} sectors: PULL_AFTER is never reached`);
  yield* settle(1500); graphics("pulled");
  const files = cardFiles();
  if (!first) assert.ok(["/DATA/NEW.TXT", "/DATA/TMP/NEW.TXT", "/DATA/BAK/NEW.TXT"].some(p => ["first", "first second"].includes(files[p]?.toString())), "a version is there");
  console.log(JSON.stringify({ pulledAt: count, files: Object.fromEntries(Object.entries(files).map(([k, v]) => [k, v.toString()])) }));
  sd.insert(); yield* settle(3000); graphics("back");
  const dirty = dirtyMark(), writes = sd.writes;
  yield* press(CTRL_S); yield* settle(3000);
  if (first && !dirty) { yield* press(K.enter); yield* settle(3000); }
  graphics("saved-again");
  console.log(JSON.stringify({ dirty, writesAfter: sd.writes - writes, files: Object.fromEntries(Object.entries(cardFiles()).map(([k, v]) => [k, v.toString()])) }));
  if (dirty) assert.equal(sd.writes, writes, "a dirty card was written");
  else same(cardFiles(), "/DATA/NEW.TXT", first ? "first" : "first second");
}
// LittleSorcery: the credits, then the language changed in three runs. A
// second save has to replace the first one, and a cut save is found again.
const SORC = "/sd/bin/lsorcery.xap";
// A game sees a key go down and up, as the keyboard of the PicoCalc sends it.
function* tap(code, stays = true) {
  const app = session;
  yield* press({ ...key(code), native: true }, { ...key(code), native: true, up: true });
  if (stays) assert.ok(session === app, `key ${code} ended ${app.path}: ` + JSON.stringify([app.calls, app.text, app.apiErrors.slice(-4), session.path]));
}
function* saveSorcery() {
  const down = 0xb6, f5 = 0x85, sizes = [], langs = [];
  for (const run of [1, 2, 3]) {
    const game = yield* openCard("l", SORC);
    yield* press({ connect: true }); // the keyboard reports itself to each new application
    yield* settle(700); graphics("title-" + run);
    if (run === 1) {
      for (let i = 0; i < 4; i++) yield* tap(down);
      yield* tap(f5); yield* tap(down); yield* tap(down); yield* tap(f5); yield* settle(400); graphics("credits");
      yield* tap(K.bs); yield* tap(K.bs); yield* settle(300); graphics("title-again");
      yield* tap(0xb5);
    } else for (let i = 0; i < 3; i++) yield* tap(down);
    // The list begins at the language of now: one down each time.
    yield* tap(f5); yield* tap(down); yield* tap(f5); yield* settle(500); graphics("language-" + run);
    yield* tap(K.esc, false);
    yield* ready(HOME); yield* settle(800);
    const files = cardFiles(), saved = files["/DATA/LSAVE01.SAV"];
    assert.equal(saved?.length, 128, "save " + run + ": " + Object.keys(files));
    assert.equal(files["/DATA/LSAVE01.TMP"], undefined, "temporary file left");
    sizes.push(saved.length); langs.push(saved.toString("hex"));
    evidence.sd.push(record("LittleSorcery " + run, game));
  }
  assert.equal(new Set(langs).size, 3, "a save did not change");
}
function* openCard(initial, path) {
  yield* press(K.f2);
  for (let turn = 1; turn < 8; turn++) {
    yield* press(initial);
    const n = sessions.length;
    yield* press(K.enter);
    yield* usb.wait(path, () => sessions.length > n && sessions[n].init !== undefined);
    if (sessions[n].path === path) { yield* usb.wait(path + " picture", () => session.presents > 0 || session !== sessions[n]); return sessions[n]; }
    yield* settle(1500);
    if (session.path !== HOME) yield* press({ ...key(3), cancel: true });
    yield* ready(HOME); yield* press(K.f2);
  }
  assert.fail(path + " not found");
}
