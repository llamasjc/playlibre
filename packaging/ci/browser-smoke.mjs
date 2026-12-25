#!/usr/bin/env node
// Plays a game in the browser player, for real:
//   browser-smoke.mjs <playlibre> <web player folder> [options]
//
//   --game <name>       starter game to play              (default: Tag)
//   --seconds <n>       how long to play after joining    (default: 20)
//   --picture <f.png>   where to keep the last picture
//   --webgpu            the WebGPU player instead of the WebGL 2 one (no picture)
//   --threads           the player that uses other processor cores
//   --touch             as a phone: a touch screen, held upright
//   --graphics <1-10>   the graphics level                (default: automatic)
//
// It hosts the game with <playlibre>, stands in for the Hub's bridge from
// WebSockets to the game server, opens the player in headless Chrome with
// software drawing, joins, and fails when the player crashes, prints an
// error, doesn't get in, or draws only a sky. Needs Node 22 and Chrome
// ($CHROME, or on the PATH), and nothing from npm.
import { spawn } from 'node:child_process';
import { createHash, createPrivateKey, randomBytes, sign } from 'node:crypto';
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { connect, createServer as createTcp } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateSync } from 'node:zlib';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const plain = [];
const flags = {};
for (let args = process.argv.slice(2); args.length; ) {
  const arg = args.shift();
  if (arg === '--webgpu' || arg === '--threads' || arg === '--touch') flags[arg.slice(2)] = true;
  else if (arg.startsWith('--')) flags[arg.slice(2)] = args.shift();
  else plain.push(arg);
}
const [app, player] = plain.map((p) => resolve(p));
if (!app || !player) {
  console.error('usage: browser-smoke.mjs <playlibre> <web player folder> [options]');
  process.exit(2);
}
const game = flags.game || 'Tag';
const seconds = Number(flags.seconds || 20);
const module = (flags.webgpu ? 'playlibre_web_webgpu' : 'playlibre_web') + (flags.threads ? '_threads' : '');

const home = mkdtempSync(join(tmpdir(), 'browser-smoke-'));
const children = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function finish(code) {
  for (const child of children) child.kill('SIGKILL');
  try {
    rmSync(home, { recursive: true, force: true, maxRetries: 5 });
  } catch {
    /* Chrome may still be writing there */
  }
  process.exit(code);
}
function fail(why) {
  console.log(`::error::${why}`);
  finish(1);
}
setTimeout(() => fail('the whole check took over 8 minutes'), 480_000).unref();

const freePort = () =>
  new Promise((done) => {
    const s = createTcp().listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => done(port));
    });
  });

// The game server.
const door = await freePort();
const key = randomBytes(32);
writeFileSync(join(home, 'server.key'), key);
const serverLog = [];
const server = spawn(app, ['server', '--game', `starter:${game}`, '--no-hub', '--port', '0', '--web-port', String(door), '--key', join(home, 'server.key')], {
  env: { ...process.env, HOME: home, PLAYLIBRE_NO_UPDATE: '1', PLAYLIBRE_NO_COMMAND: '1' },
});
children.push(server);
for (const out of [server.stdout, server.stderr]) out.on('data', (d) => serverLog.push(String(d)));
server.on('exit', (code) => fail(`the game server closed (${code}):\n${serverLog.join('')}`));

const doorOpen = () =>
  new Promise((done) => {
    const s = connect(door, '127.0.0.1', () => (s.destroy(), done(true)));
    s.on('error', () => done(false));
  });
for (let i = 0; !(await doorOpen()); i++) {
  if (i > 300) fail(`the game server lets no browsers in:\n${serverLog.join('')}`);
  await sleep(200);
}
const pkcs8 = Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), key]);
const password = sign(null, Buffer.from('playlibre web door'), createPrivateKey({ key: pkcs8, format: 'der', type: 'pkcs8' })).toString('hex');

// The page, and the Hub's bridge.
const page = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
<style>html,body{margin:0;height:100%;overflow:hidden}canvas{width:100%;height:100%;display:block}</style>
<body><canvas id="game" tabindex="0"></canvas><script type="module">
Error.stackTraceLimit = 40;
window.playlibreCrash = (text) => console.error('CRASH ' + text);
window.playlibreCrashed = () => {};
const level = ${JSON.stringify(flags.graphics || '')};
if (level) localStorage.setItem('playlibre.graphics', level);
const url = '/player/${module}.js';
const web = await import(url);
const wasm = await WebAssembly.compileStreaming(fetch('/player/${module}_bg.wasm'));
const { memory } = await web.default({ module_or_path: wasm });
window.playlibreWorkers = [];
const workers = Math.max(1, Math.min(8, (navigator.hardwareConcurrency || 2) - 1));
for (let i = 0; i < workers; i++) {
  const worker = new Worker('/play/${flags.threads ? 'thread' : 'worker'}.js', { type: 'module' });
  worker.postMessage({ url, wasm, memory: ${flags.threads ? 'memory' : 'undefined'} });
  window.playlibreWorkers.push(worker);
}
while (${!!flags.threads} && web.threads_ready() < workers) await new Promise((r) => setTimeout(r, 10));
try { web.play(location.origin, 'Browser', ${JSON.stringify(game)}, 'standard', ''); } catch (e) {
  if (!String(e).includes('control flow')) throw e;
}
web.join('ws://' + location.host + '/door');
console.log('smoke: joining');
</script>`;
const types = { '.js': 'text/javascript', '.wasm': 'application/wasm' };
const site = createServer((request, response) => {
  const path = new URL(request.url, 'http://x').pathname;
  response.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
  response.setHeader('Cross-Origin-Embedder-Policy', 'require-corp');
  if (path === '/') return response.writeHead(200, { 'content-type': 'text/html' }).end(page);
  const file = path.startsWith('/player/') ? join(player, path.slice(8)) : join(root, 'web', path);
  if (path.includes('..') || !existsSync(file) || !statSync(file).isFile()) return response.writeHead(404).end();
  response.writeHead(200, { 'content-type': types[extname(file)] || 'application/octet-stream' });
  createReadStream(file).pipe(response);
});
site.on('upgrade', (request, socket) => {
  const accept = createHash('sha1').update(`${request.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
  socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  const host = connect(door, '127.0.0.1', () => host.write(`${password} -\n`));
  const end = () => (socket.destroy(), host.destroy());
  for (const s of [socket, host]) s.on('error', end).on('close', end);
  host.on('data', (data) => {
    for (let at = 0; at < data.length; at += 65535) {
      const part = data.subarray(at, at + 65535);
      const long = Buffer.from([0x82, 126, 0, 0]);
      long.writeUInt16BE(part.length, 2);
      socket.write(part.length < 126 ? Buffer.from([0x82, part.length]) : long);
      socket.write(part);
    }
  });
  let buffer = Buffer.alloc(0);
  socket.on('data', (data) => {
    buffer = Buffer.concat([buffer, data]);
    for (;;) {
      if (buffer.length < 6) return;
      let length = buffer[1] & 127;
      let at = 2;
      if (length === 126) (length = buffer.readUInt16BE(2)), (at = 4);
      else if (length === 127) {
        if (buffer.length < 14) return;
        (length = Number(buffer.readBigUInt64BE(2))), (at = 10);
      }
      if (buffer.length < at + 4 + length) return;
      const mask = buffer.subarray(at, at + 4);
      const body = Buffer.from(buffer.subarray(at + 4, at + 4 + length));
      for (let i = 0; i < body.length; i++) body[i] ^= mask[i & 3];
      const op = buffer[0] & 15;
      buffer = buffer.subarray(at + 4 + length);
      if (op === 8) return end();
      if (op <= 2) host.write(body);
    }
  });
});
await new Promise((r) => site.listen(0, '127.0.0.1', r));
const origin = `http://127.0.0.1:${site.address().port}`;

// Chrome, driven over its debugging socket.
const names = ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser'];
const chrome =
  process.env.CHROME || process.env.PATH.split(':').flatMap((d) => names.map((n) => join(d, n))).find((p) => existsSync(p));
if (!chrome) fail('no Chrome found');
const profile = join(home, 'chrome');
const drawing = flags.webgpu
  ? ['--enable-unsafe-webgpu', '--enable-features=Vulkan', '--use-webgpu-adapter=swiftshader', '--use-vulkan=swiftshader',
    '--disable-vulkan-surface']
  : ['--disable-features=WebGPU'];
children.push(
  spawn(
    chrome,
    ['--headless=new', '--no-sandbox', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--mute-audio',
      '--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist', '--window-size=960,600', ...drawing, 'about:blank'],
    { stdio: 'ignore' },
  ),
);
const portFile = join(profile, 'DevToolsActivePort');
for (let i = 0; i < 300 && !(existsSync(portFile) && readFileSync(portFile, 'utf8').includes('\n')); i++) await sleep(100);
if (!existsSync(portFile)) fail('Chrome did not start');
const debug = readFileSync(portFile, 'utf8').split('\n')[0];
const tab = (await (await fetch(`http://127.0.0.1:${debug}/json`)).json()).find((t) => t.type === 'page');
const socket = new WebSocket(tab.webSocketDebuggerUrl);
await new Promise((r) => (socket.onopen = r));
let next = 0;
const waiting = new Map();
const lines = [];
const bad = [];
function note(text) {
  lines.push(text);
  if (/CRASH|panicked|\bERROR\b|wgpu error|RuntimeError|Shader compilation|GL_INVALID|GPUValidationError/i.test(text)) bad.push(text);
}
socket.onmessage = ({ data }) => {
  const message = JSON.parse(data);
  if (message.id) {
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);
  } else if (message.method === 'Runtime.consoleAPICalled') {
    const text = message.params.args.map((a) => a.value ?? a.description ?? '').join(' ');
    // Bevy's log colours its lines with %c.
    note(text.replace(/%c/g, '').replace(/(color|background): ?[^;]*;?( font-weight: bold;?)?|font-style: italic/g, '').trim());
  } else if (message.method === 'Runtime.exceptionThrown') {
    const e = message.params.exceptionDetails;
    const text = e.exception?.description || e.text;
    // How the player hands the page back to the browser.
    if (!text.includes("isn't actually an error")) note(`RuntimeError ${text}`);
  } else if (message.method === 'Log.entryAdded') {
    const { level, text, source } = message.params.entry;
    if (source !== 'network') note(`${level} ${text}`);
  } else if (message.method === 'Inspector.targetCrashed') {
    fail('the page crashed');
  }
};
const send = (method, params = {}) =>
  new Promise((done) => {
    waiting.set(++next, done);
    socket.send(JSON.stringify({ id: next, method, params }));
  });
await Promise.all([send('Runtime.enable'), send('Log.enable'), send('Page.enable'), send('Inspector.enable')]);
if (flags.touch) {
  await send('Emulation.setDeviceMetricsOverride', { width: 412, height: 800, deviceScaleFactor: 1, mobile: true });
  await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
}
const began = Date.now();
await send('Page.navigate', { url: origin });

const joined = () => serverLog.join('').includes('Browser joined') || lines.some((l) => l.includes('Joined as'));
while (!joined()) {
  await sleep(250);
  if (bad.length || Date.now() - began > 240_000) break;
}
const took = ((Date.now() - began) / 1000).toFixed(1);
if (joined()) {
  console.log(`Joined ${game} after ${took} s.`);
  await sleep(seconds * 1000);
}

/** How much of the picture is a colour no sky has (redder or greener than blue), 0 to 1. */
function worldIn(png) {
  const width = png.readUInt32BE(16);
  const height = png.readUInt32BE(20);
  const channels = { 2: 3, 6: 4 }[png[25]];
  if (png[24] !== 8 || !channels) fail('Chrome gave a kind of PNG this check cannot read');
  const packed = [];
  for (let at = 8; at < png.length; at += 12 + png.readUInt32BE(at)) {
    if (png.toString('latin1', at + 4, at + 8) === 'IDAT') packed.push(png.subarray(at + 8, at + 8 + png.readUInt32BE(at)));
  }
  const raw = inflateSync(Buffer.concat(packed));
  const row = width * channels;
  const px = Buffer.alloc(row * height);
  let world = 0;
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (row + 1)];
    for (let i = 0; i < row; i++) {
      const left = i < channels ? 0 : px[y * row + i - channels];
      const up = y ? px[(y - 1) * row + i] : 0;
      const corner = y && i >= channels ? px[(y - 1) * row + i - channels] : 0;
      const p = left + up - corner;
      const [a, b, c] = [Math.abs(p - left), Math.abs(p - up), Math.abs(p - corner)];
      const paeth = a <= b && a <= c ? left : b <= c ? up : corner;
      px[y * row + i] = raw[y * (row + 1) + 1 + i] + [0, left, up, (left + up) >> 1, paeth][filter];
    }
    for (let i = 0; i < row; i += channels) {
      const [r, g, b] = px.subarray(y * row + i);
      if (Math.max(r, g) > b + 15) world++;
    }
  }
  return world / (width * height);
}

// Chrome without a screen shows nothing of what WebGPU draws, so there only
// what is printed counts.
const shot = !flags.webgpu && (await Promise.race([send('Page.captureScreenshot', { format: 'png' }), sleep(120_000)]));
const png = shot?.result?.data && Buffer.from(shot.result.data, 'base64');
if (png && flags.picture) writeFileSync(flags.picture, png);
console.log(lines.slice(-60).join('\n'));
if (bad.length) fail(`the browser player printed errors:\n${[...new Set(bad)].slice(0, 12).join('\n')}`);
if (!joined()) fail(`the player never got into the game:\n${serverLog.slice(-20).join('')}`);
if (flags.webgpu) {
  console.log('The WebGPU player joined the game.');
  finish(0);
}
if (!png) fail('no picture: the page stopped answering');
// When the world isn't drawn, the sky fills the picture.
const world = worldIn(png);
console.log(`${Math.round(world * 100)}% of the picture can't be sky.`);
if (world < 0.05) fail('only the sky is drawn');
console.log('The browser player joined and drew the game.');
finish(0);
