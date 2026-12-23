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
window.addEventListener('error', (e) => {
  if (panicked) return;
  sendCrash(HUB, e.error?.stack || e.message);
  // The player can also stop without a word of its own, by running out of memory for one.
  if (e.error instanceof WebAssembly.RuntimeError) {
    panicked = true;
    stopped(String(e.error.message || e.error));
  }
});
window.addEventListener('unhandledrejection', (e) => panicked || sendCrash(HUB, e.reason?.stack || e.reason));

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

function browserCanPlay() {
  const canvas = document.createElement('canvas');
  return typeof WebAssembly === 'object' && ('gpu' in navigator || !!canvas.getContext('webgl2')) && 'WebSocket' in window;
}

// Kept while the tab is open: whether the player stopped at the start with
// WebGPU here, so it draws with WebGL 2 instead, and whether Play had been
// pressed by then.
const WEBGL = 'playlibre.webgl';
const PRESSED = 'playlibre.pressed';
const STARTING_MS = 20000;
let withGpu = false;
let pressed = false;
let joinedAt = Infinity;

function kept(name) {
  try {
    return sessionStorage.getItem(name) === '1';
  } catch {
    return false;
  }
}

function keep(name, on) {
  try {
    if (on) sessionStorage.setItem(name, '1');
    else sessionStorage.removeItem(name);
    return true;
  } catch {
    return false;
  }
}

/** Starts the page again with WebGL 2, if the player stopped while starting with WebGPU. */
function startAgainWithWebgl() {
  if (!withGpu || performance.now() - joinedAt > STARTING_MS || kept(WEBGL) || !keep(WEBGL, true)) return false;
  keep(PRESSED, pressed);
  location.reload();
  return true;
}

/** Shows why the player stopped, with a way to start it again. */
function stopped(why) {
  if (startAgainWithWebgl()) return;
  $('start').hidden = false;
  $('bar').hidden = true;
  $('go').hidden = true;
  $('again').hidden = false;
  say(`The game stopped working. ${why}`, true);
}

async function webgpu() {
  if (kept(WEBGL)) return false;
  try {
    // A browser whose graphics are stuck may never answer.
    return !!(await Promise.race([navigator.gpu?.requestAdapter(), sleep(4000)]));
  } catch {
    return false;
  }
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

async function findServer(body) {
  for (let tries = 0; tries < 60; tries++) {
    const answer = await hub('/play', { body });
    if (answer?.server_id && !answer.wait) return answer.server_id;
    say('Starting a server for this game…');
    await sleep(400);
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

async function fetchPlayer(name) {
  loaded = 0;
  const v = encodeURIComponent(await playerVersion);
  const url = `/player/${name}.js?v=${v}`;
  const js = import(url);
  const wasm = fetch(`/player/${name}_bg.wasm?v=${v}`).then(async (response) => {
    if (!response.ok || !response.body) throw new Error(`/player/: ${response.status}`);
    size = (await js.catch(() => null))?.WASM_SIZE || 0;
    count(response.clone().body.getReader()).catch(() => {});
    return WebAssembly.compileStreaming(response);
  });
  return Promise.all([js, wasm, url]);
}

function startWorker(url, wasm) {
  try {
    const worker = new Worker('/play/worker.js', { type: 'module' });
    worker.postMessage({ url, wasm });
    window.playlibreWorker = worker;
  } catch {}
}

async function init(gpu) {
  if (gpu) {
    try {
      const [web, wasm, url] = await fetchPlayer('playlibre_web_webgpu');
      await web.default({ module_or_path: wasm });
      startWorker(url, wasm);
      withGpu = true;
      return web;
    } catch {
      /* WebGL 2 below */
    }
  }
  const [web, wasm, url] = await fetchPlayer('playlibre_web');
  await web.default({ module_or_path: wasm });
  startWorker(url, wasm);
  return web;
}

function loadPlayer() {
  $('bar').hidden = false;
  const web = webgpu().then(init);
  web.then(() => ($('bar').hidden = true), () => ($('bar').hidden = true));
  return web;
}

async function start(player, me, name, title) {
  const [web, chat, profile] = await Promise.all([player, chatLevel(me), account(me)]);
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

window.playlibreCrashed = (json) => {
  if (startAgainWithWebgl()) return;
  stopped(JSON.parse(json).crash);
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

addEventListener('keydown', (e) => {
  if (e.key === 'F1' || (e.shiftKey && e.key === 'F11')) e.preventDefault();
});

async function main() {
  const gameId = new URLSearchParams(location.search).get('game') || '';
  if (!gameId) {
    say('No game was chosen. Pick one on PlayLibre and press Play in browser.', true);
    return;
  }
  if (!browserCanPlay()) {
    say('This browser can’t run PlayLibre games (it needs WebGPU or WebGL 2, and WebAssembly). Try a recent Chrome, Edge, Firefox or Safari, or download the app.', true);
    return;
  }
  let player = loadPlayer();
  const me = savedSession();
  const ask = playRequest(gameId, me);
  hub('/play', { body: ask }).catch(() => {});
  let title = gameId.startsWith('starter:') ? gameId.slice(8) : 'this game';
  if (!gameId.startsWith('starter:')) {
    try {
      const info = await hub(`/games/${encodeURIComponent(gameId)}`);
      if (info?.title) title = info.title;
      if (info?.number) $('back').href = `/games/${info.number}`;
    } catch {
      /* the server list says if it's gone */
    }
  }
  $('title').textContent = title;
  document.title = `${title} · Play in browser · PlayLibre`;
  const name = me?.name || `Player${1000 + Math.floor(Math.random() * 9000)}`;
  say(me ? `Playing as ${name}.` : 'Playing as a guest. Sign in on PlayLibre to play as yourself and chat.');
  let started = start(player, me, name, title);
  started.catch(() => {});
  $('go').disabled = false;
  $('go').addEventListener('click', async () => {
    $('go').disabled = true;
    pressed = true;
    for (const sound of sounds) sound.resume().catch(() => {});
    try {
      say('Finding a server…');
      const serverId = await findServer(ask);
      waiting = true;
      progress();
      const web = await started;
      waiting = false;
      const url = await socketUrl(serverId, me);
      say('Starting…');
      $('game').focus();
      web.join(url);
      joinedAt = performance.now();
    } catch (e) {
      waiting = false;
      if (panicked) return;
      started.catch(() => {
        player = loadPlayer();
        started = start(player, me, name, title);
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
  if (kept(PRESSED)) {
    keep(PRESSED, false);
    $('go').click();
  }
}

main();
