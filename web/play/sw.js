const PLAYER = 'player';
const ASSETS = 'assets';
const MAX_ASSETS = 3000;
const ASSET = /^\/assets\/[0-9a-f]{64}$/;

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));

self.addEventListener('fetch', (e) => {
  const { request } = e;
  if (request.method !== 'GET' || request.headers.has('range')) return;
  const url = new URL(request.url);
  const v = url.searchParams.get('v');
  if (url.origin === location.origin && url.pathname.startsWith('/player/') && v) {
    e.respondWith(cached(e, PLAYER, `${url.pathname}?v=${v}`, (cache, keys) =>
      keys.filter((k) => new URL(k.url).searchParams.get('v') !== v).map((k) => cache.delete(k))));
  } else if (request.mode === 'cors' && ASSET.test(url.pathname)) {
    e.respondWith(cached(e, ASSETS, request.url, (cache, keys) =>
      keys.slice(0, Math.max(0, keys.length - MAX_ASSETS)).map((k) => cache.delete(k))));
  }
});

async function cached(e, name, key, trim) {
  let cache = null;
  try {
    cache = await caches.open(name);
    const hit = await cache.match(key);
    if (hit) return hit;
  } catch {}
  const response = await fetch(e.request);
  if (cache && response.ok && response.status === 200 && response.type !== 'opaque') {
    const copy = response.clone();
    e.waitUntil(cache.put(key, copy)
      .then(() => cache.keys())
      .then((keys) => Promise.all(trim(cache, keys)))
      .catch(() => {}));
  }
  return response;
}
