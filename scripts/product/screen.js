// Every way from a graphics screen to the text terminal. After each one the
// panel must show the terminal in the terminal font: 40 rows, no cell that is
// not a glyph, no pixel of the application left in the margins, and the text
// the Core sent last.
const screens = [];
function shot(name) { panel.png(OUT + "/" + String(screens.length).padStart(2, "0") + "-" + name + ".png"); }
function graphics(name) { shot(name); screens.push({ name, kind: "graphics" }); }
function terminal(name, expect) {
  shot(name);
  const { rows, bad } = panel.terminal();
  let margin = 0;
  for (let y = 0; y < 320; y++) for (const x of [0, 319]) if (panel.at(x, y)) margin++;
  const text = rows.join("\n"), ok = bad.length === 0 && margin === 0 && expect.test(text);
  screens.push({ name, kind: "terminal", ok, bad: bad.length, firstBad: bad[0], margin, vsp: panel.vsp, expected: String(expect), rows: rows.filter(Boolean) });
  console.log(JSON.stringify(screens.at(-1)));
  if (!ok) evidence.failures.push({ label: "screen " + name, bad: bad.length, margin });
}
const screenPaths = { littwren: screenLittwren, command: screenCommand, native: screenNative, demos: screenDemos, memory: screenMemory, status: screenStatus, boot: function* () {} };
const productVersion = (process.env.LITTLEDORS_PRODUCT_VERSION ?? "0.1.2").replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const versionLine = new RegExp(productVersion);
const consoleBanner = String.raw`LittleDOrS ${productVersion} for PicoCalc\nCopyright \(C\) 2026 Siska Tech Lab\.\nOpen source, Apache License 2\.0`;
function* screenScenario(name) { graphics("manager"); yield* screenPaths[name](); }
/** Manager -> Littwren: text menu, graphics program, text menu again. */
function* screenLittwren() {
  const n = sessions.length;
  yield* pick("l"); yield* press(K.enter);
  yield* usb.wait("Littwren", () => sessions.slice(n).some(x => x.path === LW && x.init !== undefined));
  const lw = sessions.slice(n).find(x => x.path === LW);
  yield* textWait(lw, /q Shell\n/, "picker"); yield* settle(400);
  terminal("littwren-menu", /q Shell/);
  for (const [k, name] of [["1", "calculator"], ["2", "files"]]) {
    const before = menus(lw), presents = lw.presents;
    yield* press(k);
    yield* usb.wait(name + " frame", () => lw.presents > presents); yield* settle(400);
    graphics("littwren-" + name);
    yield* press(K.esc); yield* menuAgain(lw, before, name); yield* settle(400);
    terminal("littwren-after-" + name, /q Shell/);
  }
  yield* press("q"); yield* ready(HOME); graphics("manager-again");
}
/** Manager -> Command (the terminal) -> text commands, a text program, a
 *  graphics program -> manager. One font everywhere, nothing covered (D-30, D-31). */
function* screenCommand() {
  const s = session;
  yield* press(0x84, "c"); yield* press(K.enter);
  yield* usb.wait("manager left", () => s.calls[5] !== undefined); yield* settle(1500);
  terminal("command", new RegExp(consoleBanner + String.raw`\nHOME returns to the home screen\nA:.*>`));
  yield* type("DIR /bin"); yield* press(K.enter); yield* settle(1500);
  terminal("command-dir", /A:\/> ?DIR \/bin\n(?:.*\n)?calc\.xap\nedit\.xap\neditor\.xap\n[^]*sheet\.xap\nA:/);
  yield* type("nonsense"); yield* press(K.enter); yield* settle(800);
  terminal("command-unknown", /nonsense\n[^]*A:.*>/);
  yield* type("VERX"); yield* press(key(8)); yield* press(K.enter); yield* settle(800);
  terminal("command-backspace", versionLine);
  let n = sessions.length;
  yield* type("RUNWAIT /bin/littwren.xap"); yield* press(K.enter);
  yield* usb.wait("Littwren from the command line", () => sessions.slice(n).some(x => x.path === LW && x.init !== undefined));
  const r = sessions.slice(n).find(x => x.path === LW);
  yield* textWait(r, /q Shell\n/, "picker"); yield* settle(400);
  terminal("command-littwren", /q Shell/);
  yield* pressUntil("q", () => r.calls[5] !== undefined, "q"); yield* settle(800);
  n = sessions.length;
  yield* type("RUN /bin/calc.xap"); yield* press(K.enter);
  yield* usb.wait("Calc from the command line", () => sessions.slice(n).some(x => x.path === "/bin/calc.xap" && x.presents > 0)); yield* settle(500);
  graphics("command-calc");
  const c = sessions.slice(n).find(x => x.path === "/bin/calc.xap");
  yield* pressUntil(K.esc, () => c.calls[5] !== undefined, "Calc ends"); yield* settle(1000);
  yield* type("VER"); yield* press(K.enter); yield* settle(800);
  terminal("command-after-calc", versionLine);
  yield* type("HOME"); yield* press(K.enter); yield* ready(HOME); graphics("manager-again");
}
/** Manager -> Native Shell (Ctrl+N), then commands that scroll the terminal. */
function* screenNative() {
  const s = session;
  yield* press(key("n", 1)); yield* settle(1500);
  if (s.calls[5] === undefined) { yield* press(key(14)); yield* settle(1500); }
  assert.equal(s.calls[5], 0, "manager left for the Native Shell");
  terminal("native-shell", new RegExp(consoleBanner + String.raw`\nA:.*>`));
  for (const [c, expect] of [["VER", /VER/], ["DIR /bin", /littwren/], ["DIR /app", /main/], ["HELP", />/]]) {
    yield* type(c); yield* press(K.enter); yield* settle(1500);
    terminal("native-" + c.replace(/\W+/g, "-").toLowerCase(), expect);
  }
}

/** The first text after power-on, before the manager covers it. */
function* startUp() {
  let next = 0, seen = false;
  yield* usb.wait("start-up text", () => {
    if (chip.clock.micros < next) return false;
    next = chip.clock.micros + 5000;
    return seen = /Apache License 2\.0/.test(panel.terminal().rows.join("\n"));
  });
  const at = chip.clock.micros;
  shot("start-up"); console.log(JSON.stringify({ kind: "start-up", at, rows: panel.terminal().rows.filter(Boolean) }));
  return at;
}
/** When the parts of the home screen are there, in ms from the start of the
 *  manager: the last change of the title bar, of the page, and of all. */
function* startTimes() {
  yield* usb.wait("manager starts", () => session?.path === HOME);
  const home = session, zero = home.startedUs, sums = [0, 0], last = [0, 0], steps = [];
  let next = 0, quiet = 0;
  yield* usb.wait("home screen at rest", () => {
    const now = chip.clock.micros;
    if (now < next) return false;
    next = now + 5000;
    for (const [i, from, to] of [[0, 0, 22], [1, 22, 320]]) {
      let h = 0;
      for (let k = from * 320; k < to * 320; k++) h = Math.imul(h ^ panel.gram[k], 16777619) >>> 0;
      if (h !== sums[i]) { sums[i] = h; last[i] = now; quiet = now; if (!i || now - (steps.at(-1) ?? 0) > 100000) steps.push(now); }
    }
    return home.presents > 0 && now - quiet > 3e6;
  });
  const ms = t => Math.round((t - zero) / 1000);
  shot("home");
  console.log(JSON.stringify({ kind: "home screen", init: Math.round(home.initUs / 1000), title: ms(last[0]), firstFrame: Math.round(home.firstFrameUs / 1000), all: ms(last[1]), sdReads: sd?.reads }));
}
/** Manager -> the status page. */
function* screenStatus() {
  yield* press(0x84, "s"); graphics("system"); yield* press(K.enter); yield* settle(800); graphics("status");
  yield* press(K.esc); yield* settle(500); graphics("back");
}

/** Like usb.wait, but gives up after `ms` of model time. */
function* within(ms, what, test) {
  const until = chip.clock.micros + ms * 1000;
  yield* usb.wait(what, () => test() || chip.clock.micros >= until);
  return test();
}
/** Manager -> a text program of the inventory (Memory) -> manager. */
function* screenMemory() {
  yield* press(K.f2, "m"); graphics("memory-tile");
  const n = sessions.length;
  yield* press(K.enter); yield* settle(3000); shot("memory");
  const tell = at => console.log(JSON.stringify({ kind: "probe", at, sessions: sessions.slice(n).map(x => [x.path, x.init, x.calls, x.counts, x.presents, x.text.slice(-200)]), arena: arenaFree() }));
  tell("after start");
  for (const [name, k] of [["enter", K.enter], ["esc", K.esc], ["ctrl-c", { ...key(3), cancel: true }]]) {
    if (session.path === HOME) break;
    yield* press(k); yield* settle(1500); shot("memory-" + name); tell(name);
  }
  assert.ok(yield* within(3000, "manager again", () => session.path === HOME && session.presents > 0), "no way back from Memory");
}

/** Native Shell -> GFXDEMO and MEGADEMO -> back to a readable terminal. */
function* screenDemos() {
  const s = session;
  yield* press(key("n", 1)); yield* settle(1500);
  if (s.calls[5] === undefined) { yield* press(key(14)); yield* settle(1500); }
  assert.equal(s.calls[5], 0, "manager left for the Native Shell");
  // RUN starts these outside the lifecycle slot: no session of their own,
  // their frames count on the last one. GFXDEMO ends after its 8 frames (FRAMES).
  for (const [name, frames] of [["gfxdemo", 8], ["megademo", 10]]) {
    const before = s.presents, text = s.text.length, prompt = () => /hello-ok\r\nA:.*> $/.test(s.text.slice(text));
    yield* type("RUN /apps/" + name + ".xap"); yield* press(K.enter);
    const drew = yield* within(20000, name + " frames", () => s.presents - before >= frames);
    graphics(name);
    if (!prompt()) yield* press(key(27));
    const back = yield* within(5000, name + " end", prompt);
    console.log(JSON.stringify({ kind: "demo", name, frames: s.presents - before, back, resources: resources(), arena: arenaFree() }));
    assert.ok(drew && back, name + ": " + JSON.stringify(s.text.slice(text)));
    yield* type("VER"); yield* press(K.enter); yield* settle(800);
    terminal("after-" + name, versionLine);
  }
}

/** A packaged game or application from the card: found by the manager,
 *  loaded, drawing, answering to keys, and gone without a trace after Ctrl+C
 *  if it does not leave by itself. */
/** The manager shows its page first and then reads the card. Wait for that. */
function* cardRead() {
  let reads = sd.reads, at = chip.clock.micros;
  yield* usb.wait("the card is read", () => {
    if (sd.reads !== reads) { reads = sd.reads; at = chip.clock.micros; }
    return chip.clock.micros - at > 5e5;
  });
  console.log(JSON.stringify({ kind: "card read", ms: Math.round((at - session.startedUs) / 1000), sdReads: reads }));
}
function* gameScenario(name) {
  const [, path, initial] = name.split(":"), start = sessions.length;
  yield* cardRead();
  baseline = { resources: resources(), arena: arenaFree() };
  assert.deepEqual(baseline.resources, { handles: [], leases: [] }, "the manager keeps a file open");
  yield* press(K.f2);
  // Tiles share initials. The manager remembers the last tile, so one more
  // press goes on to the next one.
  let child;
  for (let turn = 1; turn <= 6 && !child; turn++) {
    yield* press(initial); shot("apps");
    screens.push({ name: "apps", kind: "graphics" });
    const n = sessions.length, t = chip.clock.micros, reads = sd.reads;
    yield* press(K.enter);
    yield* usb.wait(path + " INIT", () => sessions.slice(n).some(x => x.init !== undefined));
    const s = sessions[n];
    if (s.path.toLowerCase() !== path) {
      // A text program (Memory) may have ended already: Ctrl+C would then
      // reach the manager itself.
      yield* settle(1500);
      if (session.path !== HOME) yield* press({ ...key(3), cancel: true });
      assert.ok(yield* within(5000, "manager after " + s.path, () => session.path === HOME && session.presents > 0), "no way back from " + s.path);
      yield* settle(300); yield* cardRead(); yield* press(K.f2); continue;
    }
    child = s;
    console.log(JSON.stringify({ kind: "loaded", path: s.path, init: s.init, ms: Math.round((chip.clock.micros - t) / 1000), sdReads: sd.reads - reads, arena: arenaFree() }));
  }
  assert.ok(child, path + " not found among the applications");
  assert.equal(child.init, 0, path + " INIT");
  const until = chip.clock.micros + 20e6;
  yield* usb.wait(path + " first frame", () => session !== child || child.presents > 2 || chip.clock.micros > until);
  yield* settle(500); graphics("first");
  for (let i = 0; i < 2 && session === child; i++) { yield* press(K.enter); yield* settle(700); }
  graphics("after-enter");
  const live = session === child, colours = new Set(panel.gram.subarray(0, 320 * 320)).size;
  const report = { kind: "played", path: child.path, stillRunning: live, presents: child.presents, colours, sdReads: sd.reads, sdWrites: sd.writes, underruns: child.underruns, apiErrors: child.apiErrors.filter(e => e.status !== -7), pspUsed: child.pspTop - child.pspLow, pspGuard: child.guardIntact };
  console.log(JSON.stringify(report));
  if (live) yield* press({ ...key(3), cancel: true });
  yield* ready(HOME);
  // The manager opens files of its own while it reads the card.
  console.log(JSON.stringify({ kind: "back", resources: resources() }));
  yield* cardRead();
  console.log(JSON.stringify({ kind: "card read again", resources: resources() }));
  if (!live && child.presents === 0 && child.text) console.log(JSON.stringify({ kind: "text program", text: child.text }));
  else assert.ok(child.presents > 0 && colours > 2, path + " drew nothing");
  evidence.sd.push(record(path, child));
}

