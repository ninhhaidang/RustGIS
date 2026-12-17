// Run the production Rust Fetch reader in Chrome. Build with:
// trunk build smoke/ranges.html --locked --cargo-profile dev --dist /tmp/rustgis-ranges
// node smoke/ranges.mjs --dist /tmp/rustgis-ranges --chrome /path/to/chrome
import { startChrome } from './chrome.mjs';
import { createServer } from 'node:http';
import { readFileSync, mkdtempSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { gzipSync } from 'node:zlib';
const args = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = args.indexOf('--' + name);
  if (i < 0) return fallback;
  const value = args[i + 1];
  if (!value?.trim() || value.startsWith('--')) throw new Error(`--${name} needs a value`);
  return value;
};
let dist, chrome;
try {
  dist = resolve(opt('dist', join(import.meta.dirname, '../../../dist/ranges')));
  chrome = opt('chrome', process.env.CHROME || 'google-chrome');
} catch (e) {
  console.error(`ranges: FAILED: ${e.message}`);
  process.exit(2);
}
const LIMIT_MS = 30000;
const work = mkdtempSync(join(tmpdir(), 'rustgis-ranges-'));
const server = createServer((req, res) => {
  if (req.url === '/gzip') {
    const compressed = gzipSync(Buffer.from('fits'));
    res.writeHead(200, {'Content-Encoding': 'gzip', 'Content-Length': compressed.length});
    res.end(compressed);
    return;
  }
  if (['/gzip-whole', '/gzip-hidden', '/gzip-part'].includes(req.url)) {
    const compressed = gzipSync(Buffer.alloc(200, 'x'));
    const last = compressed.length - 1;
    const range = {'/gzip-whole': `bytes 0-${last}/${last + 1}`, '/gzip-part': `bytes 0-${last}/900`}[req.url];
    res.writeHead(206, {'Content-Encoding': 'gzip', 'Content-Length': compressed.length, ...(range && {'Content-Range': range})});
    res.end(compressed);
    return;
  }
  const file = new URL(req.url, 'http://localhost').pathname.slice(1) || 'index.html';
  if (!file.split('/').every(part => /^[\w.-]+$/.test(part) && part !== '..')) { res.writeHead(404).end(); return; }
  try {
    const bytes = readFileSync(join(dist, file));
    res.writeHead(200, {'Content-Type': file.endsWith('.wasm') ? 'application/wasm' : file.endsWith('.js') ? 'text/javascript' : 'text/html'});
    res.end(bytes);
  } catch { res.writeHead(404).end(); }
});
await new Promise(ok => server.listen(0, '127.0.0.1', ok));
const { send, listeners, stop } = startChrome(chrome, work, LIMIT_MS);

// Page errors and panics, kept for the failure message: a panic stops the page's task, so the
// status never says PASSED or FAILED and the wait below ends only at its limit.
const exceptions = [];
try {
  const {targetId} = await send('Target.createTarget', {url: 'about:blank'});
  const {sessionId} = await send('Target.attachToTarget', {targetId, flatten: true});
  await send('Page.enable', {}, sessionId);
  listeners.add(msg => {
    if (msg.method === 'Runtime.exceptionThrown') exceptions.push(msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text);
    if (msg.method === 'Runtime.consoleAPICalled' && ['error', 'assert'].includes(msg.params.type)) {
      exceptions.push(msg.params.args.map(arg => arg.value ?? arg.description ?? '').join(' '));
    }
  });
  await send('Runtime.enable', {}, sessionId);
  const loaded = new Promise((ok, fail) => {
    const timer = setTimeout(() => { listeners.delete(onLoad); fail(new Error('page load timed out')); }, LIMIT_MS);
    const onLoad = msg => {
      if (msg.method === 'Page.loadEventFired') { clearTimeout(timer); listeners.delete(onLoad); ok(); }
    };
    listeners.add(onLoad);
  });
  loaded.catch(() => {});
  await send('Page.navigate', {url: `http://127.0.0.1:${server.address().port}/index.html`}, sessionId);
  await loaded;
  const result = await send('Runtime.evaluate', {expression: `new Promise(resolve => {
    const check = () => {
      const text = document.body?.textContent || '';
      if (/^(PASSED|FAILED):/.test(text)) resolve(text);
      else requestAnimationFrame(check);
    }; check();
  })`, awaitPromise: true, returnByValue: true}, sessionId);
  const text = result.result.value;
  if (!text?.startsWith('PASSED:') || exceptions.length) throw new Error(JSON.stringify({text, exceptions}));
  console.log(text);
} catch (e) {
  const thrown = exceptions.length && !e.message.includes('"exceptions"') ? ` (page errors: ${JSON.stringify(exceptions)})` : '';
  console.error(`ranges: FAILED: ${e.message}${thrown}`);
  process.exitCode = 1;
} finally {
  try {
    await stop();
  } catch (e) {
    console.error(`ranges: FAILED: ${e.message}`);
    process.exitCode = 1;
  }
  server.closeAllConnections();
  await new Promise(ok => server.close(ok));
  // Chrome's helper processes can outlive it and still write here: the delete is tried again for
  // about 5 s. Not with `rmSync`, which rounds each wait down to whole seconds.
  try {
    await rm(work, {recursive: true, force: true, maxRetries: 10, retryDelay: 100});
  } catch (e) {
    console.error(`ranges: FAILED: couldn't delete ${work}: ${e.message}`);
    process.exitCode = 1;
  }
}
