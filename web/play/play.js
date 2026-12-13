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
window.addEventListener('error', (e) => panicked || sendCrash(HUB, e.error?.stack || e.message));
window.addEventListener('unhandledrejection', (e) => panicked || sendCrash(HUB, e.reason?.stack || e.reason));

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

/** Seconds on the Hub's clock, which signatures are checked against. */
async function hubSeconds() {
  try {
    return Math.floor(Number(await hub('/time')) / 1000) || Math.floor(Date.now() / 1000);
  } catch {
    return Math.floor(Date.now() / 1000);
  }
}

function browserCanPlay() {
  const canvas = document.createElement('canvas');
  return typeof WebAssembly === 'object' && !!canvas.getContext('webgl2') && 'WebSocket' in window;
}

async function findServer(gameId, me) {
  const ticket = hex(window.crypto.getRandomValues(new Uint8Array(16)));
  const body = { game_id: gameId, ticket };
  if (me) {
    body.player_id = me.playerId;
    body.signature = hex(crypto.sign(unhex(me.secret), utf8(`playlibre play\n${me.playerId}\n${ticket}`)));
  }
  for (let tries = 0; tries < 60; tries++) {
    const answer = await hub('/play', { body });
    if (answer?.server_id && !answer.wait) return answer.server_id;
    say('Starting a server for this game…');
    await sleep(1500);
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

async function download(path) {
  const response = await fetch(path);
  if (!response.ok || !response.body) throw new Error(`/player/: ${response.status}`);
  const total = Number(response.headers.get('Content-Length')) || 0;
  let got = 0;
  const counted = response.body.pipeThrough(new TransformStream({
    transform(chunk, out) {
      got += chunk.length;
      say(total ? `Loading the game… ${Math.min(99, Math.floor((got / total) * 100))}%` : `Loading the game… ${(got / 1048576).toFixed(0)} MB`);
      out.enqueue(chunk);
    },
  }));
  return new Response(counted, { headers: { 'Content-Type': 'application/wasm' } });
}

async function main() {
  const gameId = new URLSearchParams(location.search).get('game') || '';
  if (!gameId) {
    say('No game was chosen. Pick one on PlayLibre and press Play in browser.', true);
    return;
  }
  if (!browserCanPlay()) {
    say('This browser can’t run PlayLibre games (it needs WebGL 2 and WebAssembly). Try a recent Chrome, Edge, Firefox or Safari, or download the app.', true);
    return;
  }
  const me = savedSession();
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
  $('go').disabled = false;
  $('go').addEventListener('click', async () => {
    $('go').disabled = true;
    try {
      say('Finding a server…');
      const serverId = await findServer(gameId, me);
      say('Loading the game…');
      const [player, chat, profile, wasm] = await Promise.all([
        import('/player/playlibre_web.js'), chatLevel(me), account(me), download('/player/playlibre_web_bg.wasm'),
      ]);
      await player.default({ module_or_path: wasm });
      const url = await socketUrl(serverId, me);
      say('Starting…');
      $('game').focus();
      const look = profile?.look && typeof profile.look === 'object' ? JSON.stringify(profile.look) : '';
      player.play(HUB, url, profile?.name || name, title, chat, look);
    } catch (e) {
      $('start').hidden = false;
      $('go').disabled = false;
      const why = String(e?.message || e);
      say(why.includes('/player/') || why.includes('Failed to fetch dynamically')
        ? 'Playing in the browser isn’t set up on this site yet. Download the app to play.'
        : why, true);
    }
  });
}

main();
