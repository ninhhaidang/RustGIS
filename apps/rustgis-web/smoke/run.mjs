// Browser smoke test for the web app: starts a `trunk build` in headless Chrome, offline, and
// drives the app as a user would. Add Data from Command Search, Move Down, Undo and Redo, Save,
// then a fresh page that opens the saved file and saves it again. Open Script from Command Search,
// paste and run a script that edits the table, exports it as CSV, then exports the map as PNG.
// Check the downloaded rows and image pixels. A last page defines a stub `window.rustgisHost`
// (see docs/installation.md) that supplies one GeoJSON to Add Data and records the saves, and
// checks that nothing was downloaded, that `onReady`'s handle adds a web address, and that a save
// the stub answers `false` still downloads. Before it, the script's page summarises a STAC collection
// served here (`cube.reduce`), which the browser reads with callbacks after the call answers
// pending (#3883): one of its band files is held until the test has seen it asked for, then the
// layer is waited for in a saved copy.
// It fails on any page error, console error or panic, and on files that don't reflect what was done.
// CI compiles the browser build; this runs it, where a clock or blocking call that only
// fails at run time shows (AGENTS.md › Never break wasm).
//
//   cd apps/rustgis-web && trunk build --release && cargo xtask web-pwa ../../dist/web
//   node smoke/run.mjs [--dist ../../dist/web] [--chrome /path/to/chrome] [--limit ms] [--shot failure.png]
//     [--summary-shot reading.png] [--keep]
//
// --summary-shot saves a screenshot of the page while the summary's held file is being read, its
// progress and Cancel in the status bar.
//
// (CI packages its dev build instead; see the `wasm` job in .github/workflows/ci.yml.)
//
// No packages: Node's standard library, and Chrome driven through its DevTools protocol on a pipe.
// The app's interface is drawn on a canvas, so the test uses only what doesn't move when the
// interface is rearranged: shortcuts, Command Search by name, paste, the browser's file chooser and
// downloads. Nothing waits a fixed time; each step waits for the event it causes, and the project
// state is read from saved copies.

import { startChrome } from "./chrome.mjs";
import { createServer } from "node:http";
import { copyFileSync, mkdtempSync, mkdirSync, readFileSync, truncateSync, writeFileSync, existsSync, statSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve, normalize, extname, dirname, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { inflateSync } from "node:zlib";

const args = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  if (i < 0) return fallback;
  if (!args[i + 1] || args[i + 1].startsWith("--")) throw new Error(`--${name} needs a value`);
  return args[i + 1];
};
const here = dirname(fileURLToPath(import.meta.url));
const dist = resolve(opt("dist", join(here, "../../../dist/web")));
const chrome = opt("chrome", process.env.CHROME || "google-chrome");
// Each wait gives up after this long; the whole run takes a few seconds on a laptop.
const LIMIT_MS = Number(opt("limit", "120000"));
if (!Number.isFinite(LIMIT_MS) || LIMIT_MS <= 0) {
  console.error("smoke: --limit takes a number of milliseconds");
  process.exit(2);
}
const shot = opt("shot", null);
const summaryShot = opt("summary-shot", null);
if (!existsSync(join(dist, "index.html"))) throw new Error(`${dist}: no index.html; build the app with trunk first`);

const work = mkdtempSync(join(tmpdir(), "rustgis-smoke-"));
const downloads = join(work, "downloads");
mkdirSync(downloads);
const failures = [];
let crashed = false;
// The deliberate failed WebAssembly load below runs on its own origin and expects exactly its
// wasm 404; nothing else is exempt from failing the smoke test.
let failureOrigin = null;
let expectedWasmFailureUrl = null;
let bootstrapDiagnosisLogged = false;
// The deliberate early errors below check that unrelated page errors don't cover a healthy start.
let expectedStrayErrors = new Set();
const external = new Set();
const step = (s) => console.log(`smoke: ${s}`);

// The job's data (the W1 workflow's, crates/engine/tests/integration/workflows.rs): parcel ids
// with leading zeros in a layer and in a table, which must stay text in the browser too.
const WEST = -90.05, SOUTH = 35.1, STEP = 0.005;
const rect = (w, s, e, n) => ({ type: "Polygon", coordinates: [[[w, s], [e, s], [e, n], [w, n], [w, s]]] });
const id = (k) => String(101 + k).padStart(5, "0");
const parcels = [...Array(12).keys()].map((k) => {
  const [w, s] = [WEST + (k % 4) * STEP, SOUTH + Math.floor(k / 4) * STEP];
  return { type: "Feature", properties: { parcel_id: id(k) }, geometry: rect(w, s, w + STEP, s + STEP) };
});
const zoning = [
  { type: "Feature", properties: { zone: "R1" }, geometry: rect(WEST, SOUTH, WEST + 2.5 * STEP, SOUTH + 3 * STEP) },
  { type: "Feature", properties: { zone: "C2" }, geometry: rect(WEST + 2.5 * STEP, SOUTH, WEST + 4 * STEP, SOUTH + 2 * STEP) },
];
const fc = (features) => JSON.stringify({ type: "FeatureCollection", features });
const inputs = {
  "parcels.geojson": fc(parcels),
  "zoning.geojson": fc(zoning),
  "assessments.csv": "parcel_id,value_usd\n" + [0, 1, 3].map((k) => `${id(k)},${100000 + k * 1000}\n`).join(""),
};
for (const [name, text] of Object.entries(inputs)) writeFileSync(join(work, name), text);
// The sparse SHP should be rejected on its metadata alone. The tiny DBF can open as a
// standalone table, so it detects a refusal that accidentally orphans a companion.
const oversizedShapefile = join(work, "roads.shp");
const shapeTable = join(work, "ROADS.dbf");
const independentTable = join(work, "independent.csv");
writeFileSync(oversizedShapefile, "");
truncateSync(oversizedShapefile, (256 << 20) + 1);
copyFileSync(join(here, "../../../crates/engine/testdata/reading-losses/shp-row.dbf"), shapeTable);
writeFileSync(independentTable, "id,value\n1,2\n");

// A STAC collection "s2" of three dates over [10, 11] × [45, 46], each a 4 × 4 band of 0.25°
// cells, date k's cells all 10 (k + 1): its mean is 20 everywhere. Served on the app's origin (the
// browser is offline but for it) at /stac/v1/search and /stac/b{k}.tif, with byte ranges.
const DATES = 3;
const geotiff = (value) => {
  // A little-endian GeoTIFF of one strip of Float32 values, in WGS 84 (EPSG:4326).
  const [w, h] = [4, 4];
  const pixels = Buffer.alloc(w * h * 4);
  for (let i = 0; i < w * h; i++) pixels.writeFloatLE(value, i * 4);
  const doubles = (xs) => { const b = Buffer.alloc(xs.length * 8); xs.forEach((x, i) => b.writeDoubleLE(x, i * 8)); return b; };
  const shorts = (xs) => { const b = Buffer.alloc(xs.length * 2); xs.forEach((x, i) => b.writeUInt16LE(x, i * 2)); return b; };
  const scale = doubles([0.25, 0.25, 0]);
  const tie = doubles([0, 0, 0, 10, 46, 0]);
  const keys = shorts([1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326]);
  // [tag, type (3 SHORT, 4 LONG, 12 DOUBLE), count, value or the bytes it points at]
  const entries = [[256, 3, 1, w], [257, 3, 1, h], [258, 3, 1, 32], [259, 3, 1, 1], [262, 3, 1, 1], [273, 4, 1, "pixels"],
    [277, 3, 1, 1], [278, 3, 1, h], [279, 4, 1, pixels.length], [284, 3, 1, 1], [339, 3, 1, 3],
    [33550, 12, 3, scale], [33922, 12, 6, tie], [34735, 3, 16, keys]];
  const ifdSize = 2 + entries.length * 12 + 4;
  let at = 8 + ifdSize;
  const extra = [];
  const ifd = Buffer.alloc(ifdSize);
  ifd.writeUInt16LE(entries.length, 0);
  entries.forEach(([tag, type, count, v], i) => {
    const o = 2 + i * 12;
    ifd.writeUInt16LE(tag, o);
    ifd.writeUInt16LE(type, o + 2);
    ifd.writeUInt32LE(count, o + 4);
    if (Buffer.isBuffer(v)) {
      ifd.writeUInt32LE(at, o + 8);
      extra.push(v);
      at += v.length;
    } else if (v === "pixels") {
      ifd.writeUInt32LE(8 + ifdSize + scale.length + tie.length + keys.length, o + 8);
    } else if (type === 3) ifd.writeUInt16LE(v, o + 8);
    else ifd.writeUInt32LE(v, o + 8);
  });
  const head = Buffer.from([0x49, 0x49, 42, 0, 8, 0, 0, 0]);
  return Buffer.concat([head, ifd, ...extra, pixels]);
};
const bands = [...Array(DATES).keys()].map((k) => geotiff(10 * (k + 1)));
// The second date's file is held, its first request, until the test lets it go.
let heldAsked = false;
let letGo;
const held = new Promise((ok) => (letGo = ok));
const stac = async (path, req, res) => {
  if (path.startsWith("stac/v1/search")) {
    const features = [...Array(DATES).keys()].map((k) => ({
      type: "Feature", id: `s${k}`, collection: "s2", bbox: [10, 45, 11, 46], geometry: null,
      properties: { datetime: `2024-0${k + 1}-01T00:00:00Z` },
      assets: { B04: { href: `${origin}/stac/b${k}.tif` } },
    }));
    res.writeHead(200, { "content-type": "application/geo+json", "cache-control": "no-store" });
    res.end(JSON.stringify({ type: "FeatureCollection", features }));
    return;
  }
  const k = /^stac\/b(\d)\.tif$/.exec(path)?.[1];
  const body = k === undefined ? undefined : bands[Number(k)];
  if (!body) {
    res.writeHead(404).end();
    return;
  }
  if (k === "1" && !heldAsked) {
    heldAsked = true;
    await held;
  }
  const range = /^bytes=(\d*)-(\d*)$/.exec(req.headers.range ?? "");
  const headers = { "content-type": "image/tiff", "accept-ranges": "bytes", "cache-control": "no-store" };
  if (!range) {
    res.writeHead(200, headers).end(body);
    return;
  }
  const [from, to] = range[1] === "" ? [Math.max(0, body.length - Number(range[2])), body.length - 1]
    : [Number(range[1]), Math.min(body.length - 1, range[2] === "" ? body.length - 1 : Number(range[2]))];
  res.writeHead(206, { ...headers, "content-range": `bytes ${from}-${to}/${body.length}` }).end(body.subarray(from, to + 1));
};

// The build, served as a web server would: on the loopback, so the page is a secure context and
// its service worker installs.
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json",
  ".webmanifest": "application/manifest+json", ".txt": "text/plain", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" };
const requestPath = (req) => {
  try {
    return normalize(decodeURIComponent(new URL(req.url, "http://x").pathname)).replace(/^\/+/, "");
  } catch {
    return null;
  }
};
const serveDist = (path, res, cacheControl = "no-store") => {
  const file = join(dist, path || "index.html");
  if (!file.startsWith(dist + sep) || !existsSync(file) || !statSync(file).isFile()) {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream", "cache-control": cacheControl });
  res.end(readFileSync(file));
};
// What the stub host page's `onReady` handle adds by its web address.
const hostGeojson = fc([{ type: "Feature", properties: { n: 1 }, geometry: { type: "Point", coordinates: [WEST, SOUTH] } }]);
const server = createServer((req, res) => {
  const path = requestPath(req);
  if (path === null) {
    res.writeHead(400).end();
    return;
  }
  if (path === "host/addurl.geojson") {
    res.writeHead(200, { "content-type": "application/geo+json", "cache-control": "no-store" });
    res.end(hostGeojson);
    return;
  }
  if (path.startsWith("stac/")) {
    stac(path, req, res).catch((e) => failures.push(`the STAC collection's server: ${e.message}`));
    return;
  }
  serveDist(path, res);
});
await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
const origin = `http://127.0.0.1:${server.address().port}`;

// Shared offline Chrome, SwiftShader and CDP transport, also used by ranges.mjs.
const { send, listeners, stop, isStopped } = startChrome(chrome, join(work, "profile"), LIMIT_MS);
// The next event `method` for which `test` holds, or an error naming `what` after the limit, or
// as soon as the page throws (a panic ends the app, so nothing more will come). Its error is kept
// until the caller awaits it, which may be after the steps that cause the event.
const event = (method, what, test = () => true) => {
  const waiting = new Promise((ok, fail) => {
    if (crashed) return fail(new Error(`no ${what}: the page stopped with an error`));
    const done = () => {
      clearTimeout(timer);
      listeners.delete(l);
    };
    const timer = setTimeout(() => {
      done();
      fail(new Error(`no ${what} within ${LIMIT_MS / 1000} s`));
    }, LIMIT_MS);
    const l = (msg) => {
      if (msg.method === method && test(msg.params)) {
        done();
        ok(msg.params);
      } else if (msg.method === "Runtime.exceptionThrown") {
        done();
        fail(new Error(`no ${what}: the page stopped with an error`));
      }
    };
    listeners.add(l);
  });
  waiting.catch(() => {});
  return waiting;
};
// Start listening before navigating, and clean up if either the action or the load fails.
const pageLoad = async (action) => {
  let listener, timer;
  const loaded = new Promise((ok, fail) => {
    listener = (msg) => {
      if (msg.sessionId === session && msg.method === "Page.loadEventFired") ok();
    };
    listeners.add(listener);
    timer = setTimeout(() => fail(new Error(`no page load within ${LIMIT_MS / 1000} s`)), LIMIT_MS);
  });
  try {
    await Promise.all([loaded, Promise.resolve().then(action)]);
  } finally {
    clearTimeout(timer);
    listeners.delete(listener);
  }
};

const local = (url) => !url || url.startsWith(origin) || (failureOrigin && url.startsWith(failureOrigin + "/"))
  || /^(data|blob|about|chrome-error):/.test(url);
const expectedWasmFailure = ({ method, params }) => {
  if (!expectedWasmFailureUrl) return false;
  if (method === "Log.entryAdded" && params.entry.level === "error" && params.entry.source === "network") {
    return params.entry.url === expectedWasmFailureUrl;
  }
  if (method === "Runtime.consoleAPICalled" && params.type === "error") {
    const args = params.args ?? [];
    if (args.length === 2 && args[0].value === "RustGIS couldn't load:"
      && (args[1].description ?? args[1].value ?? "").includes(expectedWasmFailureUrl)) {
      bootstrapDiagnosisLogged = true;
      return true;
    }
  }
  return false;
};
const expectedStrayError = ({ method, params }) => {
  if (!expectedStrayErrors.size || method !== "Runtime.exceptionThrown") return false;
  const d = params.exceptionDetails;
  const description = d.exception?.description ?? d.text ?? "";
  return [...expectedStrayErrors].some((message) => description.includes(`Error: ${message}`));
};
listeners.add((msg) => {
  if (expectedWasmFailure(msg) || expectedStrayError(msg)) return;
  const { method, params } = msg;
  if (method === "Runtime.exceptionThrown") {
    crashed = true;
    const d = params.exceptionDetails;
    failures.push(`page error: ${d.exception?.description ?? d.text}`);
  } else if (method === "Runtime.consoleAPICalled" && ["error", "assert"].includes(params.type)) {
    failures.push(`console.${params.type}: ${params.args.map((a) => a.value ?? a.description ?? "").join(" ")}`);
  } else if (method === "Log.entryAdded" && params.entry.level === "error") {
    // The page's images from the asset host can't load offline; that's expected, and listed.
    if (params.entry.source === "network" && !local(params.entry.url)) external.add(params.entry.url);
    else failures.push(`browser error: ${params.entry.text} ${params.entry.url ?? ""}`.trim());
  }
});

// A hosting page's own script, run before the app starts: `window.rustgisHost` with a stub picker
// that gives one GeoJSON to Add Data, a stub save that records what it is given and answers
// `__host.stored`, and `onReady`, which keeps the handle. What it records is read from `__host`.
const HOST_STUB = `(() => {
  const state = { picks: [], saves: [], stored: true, api: null };
  window.__host = state;
  const geojson = ${JSON.stringify(hostGeojson)};
  window.rustgisHost = {
    pick: async (options) => {
      state.picks.push(options);
      return options.purpose === "data" ? [{ name: "stub.geojson", bytes: new TextEncoder().encode(geojson) }] : null;
    },
    save: async ({ name, bytes }) => {
      state.saves.push({ name, text: new TextDecoder().decode(bytes) });
      return state.stored;
    },
    onReady: (api) => {
      state.api = api;
    },
  };
})()`;

let session;
let failureServer = null;
// `label` names the script in an error in its place (one that holds a whole file, say).
const js = async (expression, label = expression) => {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, session);
  if (r.exceptionDetails) throw new Error(`${label}: ${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
  return r.result.value;
};
// Two animation frames: the app has handled the input before and drawn the result.
const frames = () => js("new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(() => ok(true))))");
const KEYS = { Enter: 13, Escape: 27, k: 75, o: 79, s: 83, y: 89, z: 90 };
const press = async (key, ctrl = false) => {
  const code = key.length === 1 ? `Key${key.toUpperCase()}` : key;
  const common = { key, code, windowsVirtualKeyCode: KEYS[key], modifiers: ctrl ? 2 : 0 };
  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...common, ...(key === "Enter" ? { text: "\r" } : {}) }, session);
  await send("Input.dispatchKeyEvent", { type: "keyUp", ...common }, session);
  await frames();
};
const type = async (text) => {
  for (const ch of text) {
    const code = /[a-z]/i.test(ch) ? `Key${ch.toUpperCase()}` : ch === " " ? "Space" : "";
    await send("Input.dispatchKeyEvent", { type: "keyDown", key: ch, code, text: ch }, session);
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: ch, code }, session);
  }
  await frames();
};
// Waits until `expression` holds in the page, a frame at a time, or fails naming `what`.
const until = async (expression, what) => {
  const deadline = Date.now() + LIMIT_MS;
  while (!(await js(expression))) {
    if (crashed) throw new Error(`${what}: the page stopped with an error`);
    if (Date.now() > deadline) throw new Error(`${what} within ${LIMIT_MS / 1000} s`);
    await frames();
  }
};
// Where the keys go: eframe focuses a hidden <input> while egui edits text (a search box, a file
// name) and the canvas otherwise, so a key is sent only once the app is ready for it.
const typing = (what) => until(`document.activeElement?.tagName === "INPUT"`, `no text box took the keys for ${what}`);
const onCanvas = (what) => until(`document.activeElement?.id === "rustgis_canvas"`, `the app didn't take ${what}`);
// eframe takes keys only while it counts the canvas as focused, which it checks as it draws a
// frame or on a focus event it can miss while busy (starting up), so an idle app can drop the
// next key. Moving the pointer over the map makes it draw, and so check, first.
let nudges = 0;
const shortcut = async (key, what, ready = onCanvas) => {
  await ready(what);
  const { x, y } = await js(`(() => {
    const bounds = document.getElementById("rustgis_canvas").getBoundingClientRect();
    return { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 };
  })()`);
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x + (nudges++ % 2), y }, session);
  await frames();
  await press(key, true);
};
// Runs a command from Command Search (Ctrl+K), by the name it shows there.
const search = async (name) => {
  await shortcut("k", "Ctrl+K");
  await typing("Command Search");
  await type(name);
  await press("Enter");
};
// Gives `files` to the file picker that `trigger` opens. The app's picker opens the browser's
// chooser while the key that asked counts as the user's action; past that (a loaded machine can
// take seconds to handle the key) it shows its own panel to choose them in, as a user then does.
// The ids and class come from the `rfd` crate's wasm backend (0.18.0, `src/backend/wasm.rs`): its
// panel is `#rfd-overlay`, with the file input `#rfd-input`, and it carries the `hidden` class when
// the chooser could open at once. Check them again when `rfd` is bumped.
const PANEL = "#rfd-overlay:not(.hidden) #rfd-input";
const pick = async (what, trigger, files) => {
  // Watched only while picking: no wait is left behind when the panel takes the files.
  let chooser = null;
  const seen = ({ method, params }) => {
    if (method === "Page.fileChooserOpened") chooser = params;
  };
  listeners.add(seen);
  try {
    await choose(what, trigger, files, () => chooser);
  } finally {
    listeners.delete(seen);
  }
};
const choose = async (what, trigger, files, chooser) => {
  await trigger();
  const deadline = Date.now() + LIMIT_MS;
  for (;;) {
    if (chooser()) {
      await send("DOM.setFileInputFiles", { files, backendNodeId: chooser().backendNodeId }, session);
      return;
    }
    if (await js(`!!document.querySelector(${JSON.stringify(PANEL)})`)) {
      const { root } = await send("DOM.getDocument", {}, session);
      const { nodeId } = await send("DOM.querySelector", { nodeId: root.nodeId, selector: PANEL }, session);
      await send("DOM.setFileInputFiles", { files, nodeId }, session);
      step(`${what}: the files were chosen in the app's own file panel (the browser no longer counted the key as the user's)`);
      return;
    }
    if (crashed) throw new Error(`no file chooser from ${what}: the page stopped with an error`);
    if (Date.now() > deadline) throw new Error(`no file chooser from ${what} within ${LIMIT_MS / 1000} s`);
    await frames();
  }
};

// Opens the app on a fresh page load and waits until it has started. `before`, a script, runs
// in the page before the app's module does (a hosting page's own script).
const start = async (before = null) => {
  const added = before ? await send("Page.addScriptToEvaluateOnNewDocument", { source: before }, session) : null;
  const loaded = event("Page.loadEventFired", "page load");
  await send("Page.navigate", { url: `${origin}/?blank` }, session);
  await loaded;
  if (added) await send("Page.removeScriptToEvaluateOnNewDocument", { identifier: added.identifier }, session);
  const deadline = Date.now() + LIMIT_MS;
  for (;;) {
    const state = await js(`(() => { const l = document.getElementById("rustgis_loading"); return l ? l.textContent : null })()`);
    if (state === null) break;
    if (state.includes("failed to start")) throw new Error(`the app didn't start: ${state.trim()}`);
    if (Date.now() > deadline) throw new Error("the app didn't start: still loading");
    await frames();
  }
  await js(`document.getElementById("rustgis_canvas").focus(), true`);
  await onCanvas("the keyboard after starting");
};

// Downloads that have finished, by id: a small one can finish before its start is seen.
const finished = new Set();
listeners.add(({ method, params }) => {
  if (method === "Browser.downloadProgress" && params.state === "completed") finished.add(params.guid);
});
const download = async (begun, what) => {
  const { guid, suggestedFilename } = await begun;
  if (!finished.has(guid)) {
    await event("Browser.downloadProgress", `completed download of ${what}`, (p) => p.guid === guid && p.state === "completed");
  }
  return { bytes: readFileSync(join(downloads, guid)), suggestedFilename };
};
// Saves the project and returns the downloaded file. Ctrl+S asks for a file name the first time
// (Save As, whose name box takes Enter); a project with a name downloads straight away.
let saves = 0;
const save = async () => {
  const begun = event("Browser.downloadWillBegin", "download after Save");
  let started = false;
  begun.then(() => (started = true), () => {});
  await shortcut("s", "Ctrl+S");
  const deadline = Date.now() + LIMIT_MS;
  while (!started) {
    if (await js(`document.activeElement?.tagName === "INPUT"`)) {
      await press("Enter");
      break;
    }
    if (crashed || Date.now() > deadline) break;
    await frames();
  }
  const { bytes, suggestedFilename } = await download(begun, "the saved project");
  const file = join(downloads, `save-${++saves}-${suggestedFilename.replace(/[^\w.-]/g, "_")}`);
  writeFileSync(file, bytes);
  return { file, project: JSON.parse(bytes.toString("utf8")) };
};
// Saves until the project passes `ready`: the app reads files and runs work between frames, so a
// save shows when it has landed. Fails after the limit, saying what the last save held.
const saveUntil = async (what, ready) => {
  const deadline = Date.now() + LIMIT_MS;
  for (;;) {
    const saved = await save();
    if (ready(saved.project)) return saved;
    if (Date.now() > deadline) throw new Error(`${what}: the saved project has layers ${layerNames(saved.project)}`);
    await frames();
  }
};
const layerNames = (p) => JSON.stringify((p.maps?.[0]?.layers ?? []).map((l) => l.name));
const value = (cell) => (cell && typeof cell === "object" ? Object.values(cell)[0] : cell);

const checkCsv = (bytes) => {
  // The fixture only has plain cells: no commas, quotes or newlines within a cell.
  const [header, ...rows] = bytes.toString("utf8").replace(/\r?\n$/, "").split(/\r?\n/);
  if (header !== "parcel_id,value_usd") throw new Error(`CSV header: expected parcel_id,value_usd, got ${JSON.stringify(header)}`);
  if (rows.length !== 3) throw new Error(`CSV row count: expected 3, got ${rows.length}`);
  const edited = rows.map((row) => row.split(",")).find(([id]) => id === "00101");
  if (edited?.[1] !== "100500") throw new Error(`CSV parcel 00101: expected edited value 100500, got ${edited?.[1] ?? "no row"}`);
  step(`CSV: ${rows.length} rows, parcel 00101 = ${edited[1]}`);
};

const checkPng = async (bytes, width, height) => {
  if (!bytes.subarray(0, 8).equals(Buffer.from("89504e470d0a1a0a", "hex"))) throw new Error("PNG signature is missing");
  // Let Chrome decode the downloaded bytes so this check does not need a PNG library.
  const image = await js(`(async () => {
    const bytes = Uint8Array.from(atob("${bytes.toString("base64")}"), (c) => c.charCodeAt(0));
    const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const { width, height } = bitmap;
    if (width !== ${width} || height !== ${height}) {
      bitmap.close();
      return { width, height };
    }
    const ctx = new OffscreenCanvas(width, height).getContext("2d");
    ctx.drawImage(bitmap, 0, 0);
    bitmap.close();
    const pixels = new Uint32Array(ctx.getImageData(0, 0, width, height).data.buffer);
    return { width, height, varied: pixels.some((pixel) => pixel !== pixels[0]) };
  })()`, "PNG download could not be decoded");
  if (image.width !== width || image.height !== height) {
    throw new Error(`PNG dimensions: expected ${width}×${height}, got ${image.width}×${image.height}`);
  }
  if (!image.varied) throw new Error("PNG is one flat colour");
  step(`PNG: ${width}×${height}, ${bytes.length} bytes, more than one colour`);
};

try {
  await send("Browser.setDownloadBehavior", { behavior: "allowAndName", downloadPath: downloads, eventsEnabled: true });
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  ({ sessionId: session } = await send("Target.attachToTarget", { targetId, flatten: true }));
  for (const domain of ["Page", "Runtime", "Log"]) await send(`${domain}.enable`, {}, session);
  await send("Page.setInterceptFileChooserDialog", { enabled: true }, session);
  listeners.add(({ method, params, sessionId }) => {
    if (method !== "Page.javascriptDialogOpening") return;
    // Leaving with unsaved work asks first, and the test says yes; any other dialog is unexpected.
    const leaving = params.type === "beforeunload";
    if (!leaving) failures.push(`unexpected ${params.type} dialog: ${params.message}`);
    send("Page.handleJavaScriptDialog", { accept: leaving }, sessionId).catch((e) => failures.push(`dialog: ${e.message}`));
  });

  step("starting the app");
  await start();

  step("Add Data: two layers and a table through the file chooser");
  await pick("Add Data", () => search("Add Data"), Object.keys(inputs).map((f) => join(work, f)));
  const added = await saveUntil("Add Data", (p) => p.maps?.[0]?.layers?.length === 2 && p.tables?.length === 1);
  const layers = layerNames(added.project);
  const table = added.project.tables[0];
  const ids = table.features.map((f) => value(f.attrs[0]));
  if (JSON.stringify(ids) !== JSON.stringify(["00101", "00102", "00104"])) failures.push(`the table's parcel ids lost their zeros: ${ids}`);
  const parcelLayer = added.project.maps[0].layers.find((l) => l.name === "parcels");
  const parcelIds = (parcelLayer?.dataset?.features ?? []).map((f) => value(f.attrs[0]));
  const wantIds = [...Array(12).keys()].map(id);
  if (JSON.stringify(parcelIds) !== JSON.stringify(wantIds)) failures.push(`the parcels layer's ids aren't ${wantIds[0]}…${wantIds[11]}: ${parcelIds}`);

  // Move Down moves the active layer: the last one added, zoning, on top (the shell reads picked
  // files in order). These commands run in the frame that takes the key, so one save shows each.
  step("Move Down from Command Search, then Undo and Redo");
  const order = (p) => layerNames(p);
  const want = JSON.stringify(["parcels", "zoning"]);
  if (layers !== JSON.stringify(["zoning", "parcels"])) throw new Error(`Add Data left the layers ${layers}, not zoning on top`);
  const after = async (what, expected) => {
    const saved = await save();
    if (order(saved.project) !== expected) throw new Error(`${what}: the layers are ${order(saved.project)}, not ${expected}`);
    return saved;
  };
  await search("Move Down");
  await after("Move Down", want);

  step("Refuse an oversized Shapefile with its DBF and keep the unrelated table");
  await pick("Add Data", () => search("Add Data"), [shapeTable, oversizedShapefile, independentTable]);
  const mixed = await saveUntil("the unrelated table opened", (p) => p.tables?.some((t) => t.name === "independent"));
  const tableNames = (p) => (p.tables ?? []).map((t) => t.name).sort().join(",");
  if (tableNames(mixed.project) !== "assessments,independent") {
    throw new Error(`the refused Shapefile left an unexpected table: ${tableNames(mixed.project)}`);
  }
  await shortcut("z", "Ctrl+Z");
  const undoneTable = await after("Undo the unrelated table", want);
  if (tableNames(undoneTable.project) !== "assessments") throw new Error("Undo did not remove the unrelated table");
  // The next Undo must reach the Move Down that preceded the pick.
  await shortcut("z", "Ctrl+Z");
  await after("Undo", layers);
  await shortcut("y", "Ctrl+Y");
  const redone = await after("Redo", want);

  step("a fresh page opens the saved project, which saves the same");
  await start();
  await pick("Open (Ctrl+O)", () => shortcut("o", "Ctrl+O"), [redone.file]);
  const again = await saveUntil("Open", (p) => order(p) === order(redone.project));
  const data = (p) => JSON.stringify([p.maps.map((m) => m.layers.map((l) => [l.name, l.dataset])), p.tables]);
  if (data(again.project) !== data(redone.project)) failures.push("the reopened project's layers or tables differ from the saved ones");
  step(`${saves} saves; layers ${order(again.project)}`);

  step("Script: edit assessments, then export the table to CSV and the map to PNG");
  const [csv, png] = ["edited-assessments.csv", "parcels-map.png"];
  const [width, height] = [320, 240];
  const script = [
    'edit.calculateField {"table":"assessments","field":"value_usd","expression":"value_usd + 500"}',
    `share.exportTable ${JSON.stringify({ table: "assessments", path: csv })}`,
    "map.zoomFull {}",
    `share.exportMap ${JSON.stringify({ path: png, width, height })}`,
    `cube.reduce ${JSON.stringify({ url: `${origin}/stac/v1`, collection: "s2", asset: "B04", bbox: [10, 45, 11, 46],
      start: "2024-01-01", end: "2024-12-31", stat: "mean", name: "smoke mean" })}`,
  ].join("\n");
  await search("Script");
  await typing("the Script editor after Command Search");
  // Pass a paste to eframe without reading or changing the host clipboard.
  await js(`(() => {
    const clipboardData = new DataTransfer();
    clipboardData.setData("text/plain", ${JSON.stringify(script)});
    document.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
    return true;
  })()`);
  const begun = (name) => event("Browser.downloadWillBegin", `script download of ${name}`, (p) => p.suggestedFilename === name);
  const csvStarted = begun(csv);
  const pngStarted = begun(png);
  await shortcut("Enter", "the pasted script", typing);
  checkCsv((await download(csvStarted, csv)).bytes);
  await checkPng((await download(pngStarted, png)).bytes, width, height);

  step("cube.reduce on a STAC collection: read in the browser, then its layer added");
  {
    const deadline = Date.now() + LIMIT_MS;
    while (!heldAsked) {
      if (crashed) throw new Error("the summary: the page stopped with an error");
      if (Date.now() > deadline) throw new Error(`the summary didn't read its second date's file within ${LIMIT_MS / 1000} s`);
      await frames();
    }
  }
  if (summaryShot) {
    await frames();
    const { data } = await send("Page.captureScreenshot", { format: "png" }, session);
    writeFileSync(summaryShot, Buffer.from(data, "base64"));
    step(`screenshot while the summary is read: ${summaryShot}`);
  }
  letGo();
  // The script's editor has the keys: a click on the map gives them back to it, for Ctrl+S.
  {
    const { x, y } = await js(`(() => {
      const bounds = document.getElementById("rustgis_canvas").getBoundingClientRect();
      return { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 };
    })()`);
    for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) {
      await send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 }, session);
    }
    await frames();
  }
  const summarised = await saveUntil("the summary's layer", (p) => (p.maps?.[0]?.layers ?? []).some((l) => l.name === "smoke mean"));
  // Its GeoTIFF, kept in the project: one strip of Float32, deflated or not, all 20.
  const tif = Buffer.from(summarised.project.maps[0].layers.find((l) => l.name === "smoke mean").raster?.embedded ?? "", "base64");
  const tag = (id) => {
    const at = tif.length > 8 ? tif.readUInt32LE(4) : 0;
    for (let i = 0; at && i < tif.readUInt16LE(at); i++) {
      const o = at + 2 + i * 12;
      if (tif.readUInt16LE(o) === id) return tif.readUInt16LE(o + 2) === 3 ? tif.readUInt16LE(o + 8) : tif.readUInt32LE(o + 8);
    }
    return undefined;
  };
  const strip = tif.subarray(tag(273) ?? 0, (tag(273) ?? 0) + (tag(279) ?? 0));
  const cells = tag(259) === 8 ? inflateSync(strip) : strip;
  const means = [...Array(cells.length / 4).keys()].map((i) => cells.readFloatLE(i * 4));
  if (means.length !== 16 || means.some((v) => v !== 20)) throw new Error(`the summary's cells aren't the mean of 10, 20 and 30: ${means}`);
  step(`summary added, its 16 cells 20: layers ${layerNames(summarised.project)}`);

  step("a hosting page supplies Open and Save: nothing is downloaded, the handle adds an address, false falls through");
  await start(HOST_STUB);
  let downloadsBegun = 0;
  listeners.add(({ method }) => {
    if (method === "Browser.downloadWillBegin") downloadsBegun++;
  });
  // Add Data asks the page, not the browser's chooser: its one GeoJSON is the project's first layer.
  await search("Add Data");
  await until(`window.__host.picks.length === 1`, "the host page wasn't asked to pick");
  const asked = await js(`JSON.stringify(window.__host.picks[0])`);
  if (!JSON.parse(asked).extensions.includes("geojson") || JSON.parse(asked).purpose !== "data") failures.push(`the host's pick was asked ${asked}`);
  const hostLayers = () => js(`(() => {
    const last = window.__host.saves[window.__host.saves.length - 1];
    return last ? JSON.stringify(JSON.parse(last.text).maps[0].layers.map((l) => l.name)) : "[]";
  })()`);
  // Saves (Ctrl+S asks for a file name the first time) until the project has `count` layers.
  const hostSavesUntil = async (count, what) => {
    const deadline = Date.now() + LIMIT_MS;
    for (;;) {
      const before = await js(`window.__host.saves.length`);
      await shortcut("s", "Ctrl+S");
      while ((await js(`window.__host.saves.length`)) === before) {
        if (await js(`document.activeElement?.tagName === "INPUT"`)) await press("Enter");
        if (crashed || Date.now() > deadline) throw new Error(`${what}: the host page's save wasn't called`);
        await frames();
      }
      const names = JSON.parse(await hostLayers());
      if (names.length >= count) return names;
      if (Date.now() > deadline) throw new Error(`${what}: the saved project has layers ${names}`);
      await frames();
    }
  };
  const first = await hostSavesUntil(1, "the host's pick");
  if (!first.includes("stub")) failures.push(`the host's file wasn't added as a layer: ${first}`);
  if (downloadsBegun !== 0) failures.push(`the host stored the save, yet ${downloadsBegun} download(s) began`);
  await until(`window.__host.api !== null`, "the host page's onReady wasn't called");
  await js(`window.__host.api.addUrl(location.origin + "/host/addurl.geojson", "added")`);
  const second = await hostSavesUntil(2, "the handle's addUrl");
  step(`host page: layers ${second}`);
  if (downloadsBegun !== 0) failures.push(`the host stored the saves, yet ${downloadsBegun} download(s) began`);
  await js(`window.__host.stored = false`);
  const fallen = await save();
  if (fallen.project.maps?.[0]?.layers?.length !== 2) failures.push("the save the host left to the browser didn't download the project");

  step("an unrelated early error and rejection don't cover a healthy start");
  {
    const stray = ["stray early error", "stray early rejection"];
    expectedStrayErrors = new Set(stray);
    const added = await send("Page.addScriptToEvaluateOnNewDocument", { source: `
      window.__trunkStarted = false;
      addEventListener("TrunkApplicationStarted", () => { window.__trunkStarted = true; });
      setTimeout(() => { throw new Error(${JSON.stringify(stray[0])}); }, 0);
      Promise.reject(new Error(${JSON.stringify(stray[1])}));
    ` }, session);
    await pageLoad(() => send("Page.navigate", { url: `${origin}/?blank` }, session));
    await send("Page.removeScriptToEvaluateOnNewDocument", { identifier: added.identifier }, session);
    await until(`document.getElementById("rustgis_loading") === null`, "the app after an early error and rejection");
    await frames();
    expectedStrayErrors.clear();
    const state = JSON.parse(await js(`JSON.stringify({
      failureHidden: document.getElementById("rustgis_load_failed").hidden,
      localHidden: document.getElementById("rustgis_local").hidden,
      started: window.__trunkStarted === true,
      bindings: typeof window.wasmBindings === "object" && window.wasmBindings !== null,
    })`));
    if (!state.failureHidden) failures.push("an unrelated early error covered a healthy start");
    if (!state.localHidden) failures.push("the local-file notice showed on a served page");
    if (!state.started || !state.bindings) failures.push(`the healthy bootstrap contract was lost: ${JSON.stringify(state)}`);
  }

  step("the app's own start-failure message stays in the loading notice");
  {
    const added = await send("Page.addScriptToEvaluateOnNewDocument", { source: `
      Object.defineProperty(navigator, "gpu", { value: undefined, configurable: true });
      HTMLCanvasElement.prototype.getContext = function () { return null; };
    ` }, session);
    await pageLoad(() => send("Page.navigate", { url: `${origin}/?embed&blank` }, session));
    await send("Page.removeScriptToEvaluateOnNewDocument", { identifier: added.identifier }, session);
    await until(`document.getElementById("rustgis_loading")?.textContent.includes("RustGIS failed to start:")`, "the app's start-failure message");
    const state = JSON.parse(await js(`JSON.stringify({
      text: document.getElementById("rustgis_loading").innerText,
      failureHidden: document.getElementById("rustgis_load_failed").hidden,
    })`));
    if (!state.text.includes("RustGIS failed to start:") || !state.text.includes("A browser with WebGPU or WebGL2 is required.")) {
      failures.push(`the app's start-failure message changed: ${state.text}`);
    }
    if (!state.failureHidden) failures.push("the load-failure notice covered the app's start-failure message");
  }

  step("a failed WebAssembly load shows a message, and Reload fetches a fresh page keeping query options");
  {
    let failWasm = true;
    const indexRequests = [];
    failureServer = createServer((req, res) => {
      const path = requestPath(req);
      if (path === null) {
        res.writeHead(400).end();
        return;
      }
      if (failWasm && path.endsWith("_bg.wasm")) {
        expectedWasmFailureUrl = `${failureOrigin}/${path}`;
        res.writeHead(404, { "cache-control": "no-store" }).end();
        return;
      }
      const index = path === "" || path === "index.html";
      if (index) {
        const url = new URL(req.url, "http://x");
        indexRequests.push(url.pathname + url.search);
      }
      serveDist(path, res, index ? "public, max-age=600" : "no-store");
    });
    await new Promise((ok) => failureServer.listen(0, "127.0.0.1", ok));
    failureOrigin = `http://127.0.0.1:${failureServer.address().port}`;
    bootstrapDiagnosisLogged = false;
    await pageLoad(() => send("Page.navigate", { url: `${failureOrigin}/?embed&blank&keep=one%20two#` }, session));
    const failureState = `(() => {
      const notice = document.getElementById("rustgis_load_failed");
      return !!notice && !notice.hidden && document.getElementById("rustgis_loading") === null;
    })()`;
    await until(failureState, "the WebAssembly load-failure message");
    await frames();
    if (!bootstrapDiagnosisLogged) failures.push("the caught bootstrap diagnosis wasn't logged to the console");
    const failure = JSON.parse(await js(`(() => {
      const notice = document.getElementById("rustgis_load_failed");
      const button = document.getElementById("rustgis_reload");
      return JSON.stringify({
        role: notice.getAttribute("role"),
        text: notice.innerText,
        button: button && button.textContent.trim(),
        focused: button === document.activeElement,
      });
    })()`));
    if (failure.role !== "alert") failures.push(`the load-failure message has role ${failure.role}, not alert`);
    if (!/couldn't load/i.test(failure.text)) failures.push(`the load-failure message doesn't say RustGIS couldn't load: ${failure.text}`);
    if (!failure.text.includes("code or WebAssembly") || !failure.text.includes("missing or blocked")) {
      failures.push(`the load-failure message doesn't cover import/init failures: ${failure.text}`);
    }
    if (failure.button !== "Reload") failures.push(`the load-failure button is ${failure.button}, not Reload`);
    if (!failure.focused) failures.push("the load-failure message didn't focus its Reload button");
    // Reload once while the Wasm still fails: the cache-busting marker replaces itself, and a
    // literal trailing # stays a bare fragment while the fresh page is requested by query.
    await pageLoad(() => js(`document.getElementById("rustgis_reload").click(), true`));
    await until(failureState, "the WebAssembly load-failure message after Reload");
    const firstReload = JSON.parse(await js(`JSON.stringify({
      search: location.search,
      href: location.href,
      hash: location.hash,
      network: performance.getEntriesByType("navigation")[0]?.name ?? "",
    })`));
    const firstQuery = new URLSearchParams(firstReload.search);
    if (firstQuery.getAll("rustgis-reload").length !== 1) failures.push(`Reload accumulated its marker: ${firstReload.search}`);
    if (firstQuery.get("embed") === null || firstQuery.get("blank") === null || firstQuery.get("keep") !== "one two") {
      failures.push(`Reload lost query options: ${firstReload.search}`);
    }
    if (firstReload.hash !== "" || !firstReload.href.endsWith("#")) {
      failures.push(`Reload lost a bare trailing fragment: ${firstReload.href}`);
    }
    if (new URLSearchParams(new URL(firstReload.network).search).getAll("rustgis-reload").length !== 1) {
      failures.push(`Reload didn't request the fresh page by query: ${firstReload.network}`);
    }
    await frames();
    failWasm = false;
    expectedWasmFailureUrl = null;
    await pageLoad(() => js(`document.getElementById("rustgis_reload").click(), true`));
    await until(`(() => {
      const notice = document.getElementById("rustgis_load_failed");
      return document.getElementById("rustgis_loading") === null && (!notice || notice.hidden);
    })()`, "the app after Reload");
    const reload = JSON.parse(await js(`JSON.stringify({
      search: location.search,
      href: location.href,
      hash: location.hash,
      network: performance.getEntriesByType("navigation")[0]?.name ?? "",
      hidden: document.getElementById("rustgis_load_failed")?.hidden ?? true,
    })`));
    const query = new URLSearchParams(reload.search);
    if (reload.hidden !== true) failures.push("the load-failure message stayed visible after Reload");
    if (query.getAll("rustgis-reload").length !== 1) failures.push(`Reload accumulated its marker: ${reload.search}`);
    if (query.get("embed") === null || query.get("blank") === null || query.get("keep") !== "one two") {
      failures.push(`Reload lost query options: ${reload.search}`);
    }
    if (!reload.search.includes("keep=one%20two")) failures.push(`Reload changed another query option: ${reload.search}`);
    if (reload.hash !== "" || !reload.href.endsWith("#")) failures.push(`Reload lost a bare trailing fragment: ${reload.href}`);
    if (new URLSearchParams(new URL(reload.network).search).getAll("rustgis-reload").length !== 1) {
      failures.push(`Reload didn't request the fresh page by query: ${reload.network}`);
    }
    const fresh = indexRequests.slice(1).map((r) => new URL(r, failureOrigin));
    if (indexRequests.length < 3 || !fresh.every((u) => u.searchParams.getAll("rustgis-reload").length === 1)) {
      failures.push(`Reload didn't request fresh pages past the cache: ${JSON.stringify(indexRequests)}`);
    }
  }
} catch (e) {
  failures.push(e.message);
  if (shot && !isStopped()) {
    try {
      const focus = await js(`(() => { const a = document.activeElement; return a ? a.tagName + "#" + a.id : "none" })()`);
      step(`keyboard focus at the failure: ${focus}`);
      const { data } = await send("Page.captureScreenshot", { format: "png" }, session);
      writeFileSync(shot, Buffer.from(data, "base64"));
      step(`screenshot of the failure: ${shot}`);
    } catch (why) {
      step(`no screenshot: ${why.message}`);
    }
  }
} finally {
  letGo();
  try {
    await stop();
  } catch (e) {
    failures.push(e.message);
  }
  server.closeAllConnections();
  server.close();
  if (failureServer) {
    failureServer.closeAllConnections();
    failureServer.close();
  }
  if (args.includes("--keep")) step(`kept ${work}`);
  else {
    // Chrome's helper processes can outlive it and still write here: the delete is tried again for
    // about 5 s. Not with `rmSync`, which rounds each wait down to whole seconds.
    try {
      await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    } catch (e) {
      failures.push(`couldn't delete ${work}: ${e.message}`);
    }
  }
}

if (external.size) step(`left offline: ${[...external].join(", ")}`);
if (failures.length) {
  for (const f of failures) console.error(`smoke: FAILED: ${f}`);
  process.exit(1);
}
step("passed");
