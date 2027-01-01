// Playing a game in the browser, without the app: asks the Hub for a server
// with POST /play, as the app does, then starts the player (the app's engine
// built for WebAssembly, in /player/) on a WebSocket the Hub passes on to
// that server. Signed in on this site, the player plays as themselves, with
// their avatar; otherwise as a guest who can't chat.

import * as crypto from '/vendor/crypto.js';
import { sendCrash } from '/crash.js';

const HUB = (() => {
  const official = document.querySelector('meta[name="playlibre-hub"]')?.content || 'https://hub.playlibre.net';
  try {
    return (localStorage.getItem('playlibre.hub') || official).replace(/\/+$/, '');
  } catch {
    return official;
  }
})();

let panicked = false;
window.playlibreCrash = (text, version) => {
  panicked = true;
  sendCrash(HUB, text, version);
};
function crashText(error) {
  const stack = String(error?.stack || '');
  const message = error instanceof Error ? String(error) : String(error?.message || error || '');
  return stack.startsWith(message) ? stack : `${message}\n${stack}`.trim();
}

function failed(error) {
  if (panicked) return;
  const text = crashText(error);
  if (/Module terminated|requestPointerLock/.test(text)) return;
  sendCrash(HUB, text);
  // The player can also stop without a word of its own, by running out of memory for one.
  if (error instanceof WebAssembly.RuntimeError) {
    panicked = true;
    stopped(String(error.message || error));
  }
}
window.addEventListener('error', (e) => failed(e.error || e.message));
window.addEventListener('unhandledrejection', (e) => failed(e.reason));

const sounds = [];
if (window.AudioContext) {
  const Base = window.AudioContext;
  window.AudioContext = class extends Base {
    constructor(...args) {
      super(...args);
      sounds.push(this);
    }
  };
}

for (const type of ['pointerdown', 'keydown']) {
  addEventListener(type, () => {
    for (const sound of sounds) {
      if (sound.state !== 'running' && sound.state !== 'closed') sound.resume().catch(() => {});
    }
  }, true);
}

const $ = (id) => document.getElementById(id);
const utf8 = (text) => new TextEncoder().encode(text);
const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
const unhex = (text) => Uint8Array.from(text.match(/../g) || [], (h) => parseInt(h, 16));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function savedSession() {
  for (const store of [sessionStorage, localStorage]) {
    try {
      const saved = JSON.parse(store.getItem('playlibre.session') || 'null');
      if (saved?.playerId && saved?.secret) return saved;
    } catch {
      /* storage blocked: a guest */
    }
  }
  return null;
}

function say(text, error) {
  // Once the player has stopped, only the reason for it stays up.
  if (panicked && !error) return;
  $('note').textContent = text;
  $('note').className = error ? 'error' : 'soft';
}

async function hub(path, options = {}) {
  const response = await fetch(HUB + path, {
    method: options.body ? 'POST' : 'GET',
    headers: options.body ? { 'Content-Type': 'application/json' } : {},
    body: options.body ? JSON.stringify(options.body) : undefined,
    cache: 'no-store',
  });
  const text = await response.text();
  if (!response.ok) throw new Error(text.trim() || `The Hub said ${response.status}`);
  return text ? JSON.parse(text) : null;
}

/** How far the Hub's clock, which signatures are checked against, is ahead of ours. */
const skew = hub('/time')
  .then((time) => Number(time) - Date.now() || 0)
  .catch(() => 0);

async function hubSeconds() {
  return Math.floor((Date.now() + (await skew)) / 1000);
}

function webgl2() {
  return !!document.createElement('canvas').getContext('webgl2');
}

async function browserCanPlay() {
  return typeof WebAssembly === 'object' && 'WebSocket' in window && (webgl2() || (await webgpu()));
}

const NO_GPU = 'playlibre.webgl';
const NO_GRAPHICS = 'This browser can’t run PlayLibre games (it needs WebGPU or WebGL 2, and WebAssembly). Try a recent Chrome, Edge, Firefox or Safari, or download the app.';
const REJOIN = 'playlibre.rejoin';
const REJOIN_REST = 60_000;
const NO_THREADS = 'playlibre.nothreads';
const STARTING_MS = 20_000;
let onGpu = false;
let pressed = false;
let joined = false;
let joinedAt = Infinity;
let leaving = false;

function useWebGL() {
  if (!webgl2()) return false;
  try {
    sessionStorage.setItem(NO_GPU, '1');
    if (sessionStorage.getItem(NO_GPU) !== '1') return false;
    // Play presses itself again if it had been pressed.
    const last = JSON.parse(sessionStorage.getItem(REJOIN) || 'null');
    sessionStorage.setItem(REJOIN, JSON.stringify({ at: last?.at || 0, join: pressed }));
  } catch {
    return false;
  }
  leaving = true;
  location.reload();
  return true;
}

/** Shows why the player stopped, with a way to start it again, unless it can start again with WebGL 2. */
function stopped(why) {
  const starting = performance.now() - joinedAt <= STARTING_MS;
  if (leaving || (onGpu && starting && useWebGL())) return false;
  leaving = true;
  $('start').hidden = false;
  $('bar').hidden = true;
  $('go').hidden = true;
  $('again').hidden = false;
  say(`The game stopped working. ${why}`, true);
  return true;
}

function rejoin() {
  try {
    const last = JSON.parse(sessionStorage.getItem(REJOIN) || 'null');
    if (last && Date.now() - last.at < REJOIN_REST) return false;
    sessionStorage.setItem(REJOIN, JSON.stringify({ at: Date.now(), join: joined }));
    if (!sessionStorage.getItem(REJOIN)) return false;
  } catch {
    return false;
  }
  leaving = true;
  const reload = () => document.hidden || location.reload();
  document.addEventListener('visibilitychange', reload);
  reload();
  return true;
}

function rejoining() {
  try {
    const last = JSON.parse(sessionStorage.getItem(REJOIN) || 'null');
    if (!last?.join) return false;
    sessionStorage.setItem(REJOIN, JSON.stringify({ at: last.at }));
    return true;
  } catch {
    return false;
  }
}

function speed(kind, what = 'speed') {
  try {
    return Number(localStorage.getItem(`playlibre.${what}.${kind}`)) || 0;
  } catch {
    return 0;
  }
}

function webglFaster() {
  const gpu = speed('webgpu');
  const gl = speed('webgl');
  const gpuRate = speed('webgpu', 'fps');
  const glRate = speed('webgl', 'fps');
  if (gpu && gl && Math.abs(gl - gpu) > 0.5) return gl > gpu;
  if (gpuRate && glRate) return glRate > gpuRate * 1.1;
  if (!gpu) return false;
  return !gl && gpu < 3;
}

let adapter;
function webgpu() {
  adapter ||= (async () => {
    try {
      if (sessionStorage.getItem(NO_GPU)) return false;
    } catch {}
    if (webgl2() && webglFaster()) return false;
    try {
      const found = await Promise.race([navigator.gpu?.requestAdapter(), sleep(3000)]);
      window.playlibreCard = [found?.info?.vendor || '', found?.info?.architecture || ''].join(' ').trim();
      if (found && (found.info?.isFallbackAdapter || found.isFallbackAdapter) && webgl2()) return false;
      return !!found;
    } catch {
      return false;
    }
  })();
  return adapter;
}

function playRequest(gameId, me) {
  const ticket = hex(window.crypto.getRandomValues(new Uint8Array(16)));
  const body = { game_id: gameId, ticket, web: true };
  if (me) {
    body.player_id = me.playerId;
    body.signature = hex(crypto.sign(unhex(me.secret), utf8(`playlibre play\n${me.playerId}\n${ticket}`)));
  }
  return body;
}

async function findServer(body, first) {
  for (let tries = 0; tries < 100; tries++) {
    const answer = (tries === 0 && (await first)) || (await hub('/play', { body }));
    if (answer?.server_id && !answer.wait) return answer.server_id;
    say('Starting a server for this game…');
    await sleep(250);
  }
  throw new Error('The server took too long to start. Try again in a minute.');
}

async function socketUrl(serverId, me) {
  const url = new URL(`${HUB.replace(/^http/, 'ws')}/play/web/${encodeURIComponent(serverId)}`);
  if (me) {
    const time = await hubSeconds();
    const text = `playlibre web play\n${me.playerId}\n${serverId}\n${time}`;
    url.searchParams.set('player', me.playerId);
    url.searchParams.set('time', String(time));
    url.searchParams.set('signature', hex(crypto.sign(unhex(me.secret), utf8(text))));
  }
  return url.toString();
}

async function chatLevel(me) {
  if (!me) return '';
  try {
    const rule = await hub(`/accounts/${encodeURIComponent(me.playerId)}/chat`);
    return rule?.muted_secs > 0 ? 'off' : rule?.chat || 'off';
  } catch {
    return 'off';
  }
}

async function account(me) {
  if (!me) return null;
  try {
    return await hub(`/accounts/${encodeURIComponent(me.playerId)}`);
  } catch {
    return null;
  }
}

let loaded = 0;
let size = 0;
let waiting = false;

function fill() {
  if (size) $('bar').firstElementChild.style.width = `${Math.min(100, (loaded / size) * 100)}%`;
}

function progress() {
  say(size ? `Loading the game… ${Math.min(99, Math.floor((loaded / size) * 100))}%` : `Loading the game… ${(loaded / 1048576).toFixed(0)} MB`);
}

async function count(reader) {
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    loaded += value.length;
    fill();
    if (waiting) progress();
  }
}

const playerVersion = (async () => {
  const meta = document.querySelector('meta[name="playlibre-player"]')?.content;
  if (meta) return meta;
  try {
    const response = await fetch('/player/version', { cache: 'no-store' });
    if (response.ok) return (await response.text()).trim();
  } catch {}
  return String(Date.now());
})();

let early = null;

function prefetch() {
  let gpu = !!navigator.gpu && !webglFaster();
  try {
    if (sessionStorage.getItem(NO_GPU)) gpu = false;
  } catch {}
  if (!gpu && !webgl2()) return;
  const name = gpu ? 'playlibre_web_webgpu' : 'playlibre_web';
  const stop = new AbortController();
  early = { name: canShare() ? `${name}_threads` : name, stop };
  early.got = fetchOnce(early.name, '', stop.signal);
  early.got.catch(() => {});
}

async function fetchPlayer(name, tries = 3) {
  const guess = early;
  early = null;
  if (guess?.name === name) {
    try {
      return await guess.got;
    } catch {}
  } else guess?.stop.abort();
  for (let i = 0; ; i++) {
    try {
      return await fetchOnce(name, i ? `&try=${i}` : '');
    } catch (e) {
      if (i + 1 >= tries) throw e;
      await sleep(1000);
    }
  }
}

async function fetchOnce(name, again, signal) {
  loaded = 0;
  const v = encodeURIComponent(await playerVersion);
  const url = `/player/${name}.js?v=${v}${again}`;
  const js = import(url);
  const wasm = fetch(`/player/${name}_bg.wasm?v=${v}`, { signal }).then(async (response) => {
    if (!response.ok || !response.body) throw new Error(`/player/: ${response.status}`);
    size = (await js.catch(() => null))?.WASM_SIZE || 0;
    count(response.clone().body.getReader()).catch(() => {});
    return WebAssembly.compileStreaming(response);
  });
  return Promise.all([js, wasm, url]);
}

function startWorker(url, wasm) {
  const count = Math.max(1, Math.min(8, (navigator.hardwareConcurrency || 2) - 1));
  window.playlibreWorker = () => {
    const worker = new Worker('/play/worker.js', { type: 'module' });
    worker.postMessage({ url, wasm });
    return worker;
  };
  window.playlibreWorkers = [];
  for (let i = 0; i < count; i++) {
    try {
      window.playlibreWorkers.push(window.playlibreWorker());
    } catch {}
  }
}

const CORES = navigator.hardwareConcurrency || 1;

function canShare() {
  try {
    if (sessionStorage.getItem(NO_THREADS)) return false;
  } catch {
    return false;
  }
  return window.crossOriginIsolated && typeof SharedArrayBuffer === 'function' && typeof Atomics.waitAsync === 'function'
    && CORES >= 4 && !matchMedia('(pointer: coarse)').matches;
}

async function startThreads(web, url, wasm, memory) {
  const count = Math.min(6, CORES - 1);
  for (let i = 0; i < count; i++) {
    new Worker('/play/thread.js', { type: 'module' }).postMessage({ url, wasm, memory });
  }
  for (let i = 0; web.threads_ready() < count && i < 500; i++) await sleep(10);
}

async function loadKind(name) {
  if (canShare()) {
    try {
      const [web, wasm, url] = await fetchPlayer(`${name}_threads`, 1);
      const { memory } = await web.default({ module_or_path: wasm });
      await startThreads(web, url, wasm, memory);
      return web;
    } catch {
      /* the one without threads */
    }
  }
  const [web, wasm, url] = await fetchPlayer(name);
  await web.default({ module_or_path: wasm });
  startWorker(url, wasm);
  return web;
}

async function init(gpu) {
  if (gpu) {
    try {
      const web = await loadKind('playlibre_web_webgpu');
      onGpu = true;
      return web;
    } catch {
      /* WebGL 2 below */
    }
  }
  const gl = $('game').getContext('webgl2', {
    antialias: false,
    depth: false,
    stencil: false,
    powerPreference: 'high-performance',
  });
  if (!gl) throw new Error(NO_GRAPHICS);
  return loadKind('playlibre_web');
}

function loadPlayer() {
  $('bar').hidden = false;
  const web = webgpu().then(init);
  web.then(() => ($('bar').hidden = true), () => ($('bar').hidden = true));
  return web;
}

async function start(player, about, name, title) {
  const [web, chat, profile] = await Promise.all([player, about.chat, about.profile]);
  const look = profile?.look && typeof profile.look === 'object' ? JSON.stringify(profile.look) : '';
  web.play(HUB, profile?.name || name, title, chat, look);
  return web;
}

function install() {
  try {
    let id = localStorage.getItem('playlibre.install');
    if (!id) {
      id = hex(window.crypto.getRandomValues(new Uint8Array(16)));
      localStorage.setItem('playlibre.install', id);
    }
    return id;
  } catch {
    return hex(window.crypto.getRandomValues(new Uint8Array(16)));
  }
}

window.playlibreReport = (json) => {
  const report = JSON.parse(json);
  report.install = install();
  report.platform = `web ${navigator.userAgentData?.platform || ''}`.trim();
  return hub('/stats/report', { body: report });
};

window.playlibreSlow = () => {
  if (!leaving && onGpu && !speed('webgl', 'fps')) useWebGL();
};

window.playlibreGraphicsLost = (json) => {
  if (leaving || (joined && rejoin()) || (onGpu && useWebGL())) return;
  window.playlibreCrashed(json);
};

$('game').addEventListener('webglcontextlost', () => {
  if (!leaving && !rejoin()) window.playlibreCrashed(JSON.stringify({ crash: 'WebGL context lost' }));
});

window.playlibreCrashed = (json) => {
  try {
    sessionStorage.setItem(NO_THREADS, '1');
  } catch {
    /* no storage */
  }
  if (!stopped(JSON.parse(json).crash)) return;
  const send = $('send');
  send.hidden = false;
  send.onclick = async () => {
    send.disabled = true;
    try {
      await window.playlibreReport(json);
      send.textContent = 'Sent';
    } catch (e) {
      send.disabled = false;
      say(String(e?.message || e), true);
    }
  };
};

$('again').addEventListener('click', () => location.reload());

$('game').addEventListener('mousedown', (e) => {
  if (e.button === 1) e.preventDefault();
});

$('game').addEventListener('pointerdown', () => {
  if (window.playlibreHold && !document.pointerLockElement) {
    Promise.resolve($('game').requestPointerLock()).catch(() => {});
  }
});

document.addEventListener('fullscreenchange', () => {
  if (document.fullscreenElement) navigator.keyboard?.lock?.(['Escape']).catch(() => {});
});

addEventListener('beforeunload', (e) => {
  if (joined && !leaving && !window.playlibreLeaving) e.preventDefault();
});

let pinch = 0;
let pinchScale = 0;
window.playlibreTrackpad = false;
window.playlibrePinch = () => {
  const lines = pinch / Math.log(1.25);
  pinch = 0;
  return lines;
};

addEventListener(
  'wheel',
  (e) => {
    if (e.target !== $('game')) return;
    if (e.ctrlKey) {
      e.preventDefault();
      e.stopPropagation();
      if (!pinchScale) pinch -= (e.deltaMode === 1 ? e.deltaY * 20 : e.deltaY) / 100;
      return;
    }
    window.playlibreTrackpad =
      e.deltaMode === 0 && (e.deltaX !== 0 || (e.wheelDeltaY ? e.wheelDeltaY % 120 !== 0 : !Number.isInteger(e.deltaY)));
  },
  { capture: true, passive: false },
);

addEventListener('gesturestart', (e) => {
  e.preventDefault();
  pinchScale = 1;
});
addEventListener('gesturechange', (e) => {
  e.preventDefault();
  if (e.scale > 0 && pinchScale) pinch += Math.log(e.scale / pinchScale);
  pinchScale = e.scale;
});
addEventListener('gestureend', (e) => {
  e.preventDefault();
  pinchScale = 0;
});

addEventListener('keydown', (e) => {
  if (e.key === 'F1' || (e.shiftKey && e.key === 'F11')) e.preventDefault();
});

async function main() {
  navigator.serviceWorker?.register('/play/sw.js').catch(() => {});
  const gameId = new URLSearchParams(location.search).get('game') || '';
  if (!gameId) {
    say('No game was chosen. Pick one on PlayLibre and press Play in browser.', true);
    return;
  }
  prefetch();
  const me = savedSession();
  const about = { chat: chatLevel(me), profile: account(me) };
  const ask = playRequest(gameId, me);
  const asked = performance.now();
  const first = hub('/play', { body: ask }).catch(() => null);
  const starter = gameId.startsWith('starter:');
  const info = starter ? null : hub(`/games/${encodeURIComponent(gameId)}`).catch(() => null);
  if (!(await browserCanPlay())) {
    early?.stop.abort();
    say(NO_GRAPHICS, true);
    return;
  }
  let player = loadPlayer();
  let title = starter ? gameId.slice(8) : 'this game';
  const game = await info;
  if (game?.title) title = game.title;
  if (game?.number) $('back').href = `/games/${game.number}`;
  $('title').textContent = title;
  document.title = `${title} · Play in browser · PlayLibre`;
  const name = me?.name || `Player${1000 + Math.floor(Math.random() * 9000)}`;
  say(me ? `Playing as ${name}.` : 'Playing as a guest. Sign in on PlayLibre to play as yourself and chat.');
  let started = start(player, about, name, title);
  started.catch((e) => e?.message === NO_GRAPHICS && say(NO_GRAPHICS, true));
  $('go').disabled = false;
  $('go').addEventListener('click', async () => {
    if (leaving) return;
    $('go').disabled = true;
    pressed = true;
    for (const sound of sounds) sound.resume().catch(() => {});
    try {
      say('Finding a server…');
      const serverId = await findServer(ask, performance.now() - asked < 20_000 && first);
      waiting = true;
      progress();
      const web = await started;
      waiting = false;
      const url = await socketUrl(serverId, me);
      say('Starting…');
      $('game').focus();
      web.join(url);
      joined = true;
      joinedAt = performance.now();
    } catch (e) {
      waiting = false;
      if (panicked) return;
      started.catch(() => {
        player = loadPlayer();
        started = start(player, about, name, title);
        started.catch(() => {});
      });
      $('start').hidden = false;
      $('go').disabled = false;
      const why = String(e?.message || e);
      say(why.includes('/player/') || why.includes('Failed to fetch dynamically')
        ? 'Playing in the browser isn’t set up on this site yet. Download the app to play.'
        : why, true);
    }
  });
  if (rejoining()) $('go').click();
}

main();
