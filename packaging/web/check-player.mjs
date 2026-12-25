// Starts the browser player in Chrome, with WebGPU and with WebGL 2, and
// fails if either stops: a player can build and still crash at its first
// frame. Needs Node 18+ and Chrome; drawing is on the processor.
//
//   node packaging/web/check-player.mjs <player-dir> [webgpu|webgl]
//
// <player-dir> is what build-player.sh made. The website's own page runs it,
// against a stand-in for the Hub that answers just enough to press Play.

import { spawn } from 'node:child_process';
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';

const LONGEST_MS = 240000;
const RUNS_ON_MS = 5000;
const web = join(dirname(fileURLToPath(import.meta.url)), '../../web');
const player = process.argv[2] || 'target/web-player';
const wanted = process.argv[3] ? [process.argv[3]] : ['webgpu', 'webgl'];
const chrome = [process.env.CHROME, '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser']
  .find((path) => path && existsSync(path));
if (!chrome) throw new Error('No Chrome found; set CHROME to one');

const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.wasm': 'application/wasm', '.svg': 'image/svg+xml' };
const FLAGS = {
  webgpu: ['--enable-unsafe-webgpu', '--enable-features=Vulkan', '--use-webgpu-adapter=swiftshader', '--use-vulkan=swiftshader',
    '--disable-vulkan-surface'],
  webgl: ['--disable-features=WebGPU', '--disable-blink-features=WebGPU'],
};

// Runs in the page: presses Play when it can, and says so once the game has
// taken over the page and gone on for a while.
const PRESS = `
const start = document.getElementById('start');
const go = document.getElementById('go');
const wait = setInterval(() => {
  if (start.hidden) {
    clearInterval(wait);
    setTimeout(() => start.hidden && fetch('/check/started', { method: 'POST' }), ${RUNS_ON_MS});
  } else if (!go.disabled) {
    go.click();
  }
}, 100);
`;

function check(mode) {
  return new Promise((resolve) => {
    const began = Date.now();
    const profile = mkdtempSync(join(tmpdir(), 'check-player-'));
    let drewWith = 'nothing';
    let threads = false;
    let browser;
    let timer;
    const end = (problem) => {
      if (!timer) return;
      clearTimeout(timer);
      timer = null;
      browser.once('exit', () => {
        server.close();
        server.closeAllConnections?.();
        rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
        resolve({ problem, drewWith, threads, seconds: (Date.now() - began) / 1000 });
      });
      browser.kill('SIGKILL');
    };
    const server = createServer((request, response) => {
      response.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
      response.setHeader('Cross-Origin-Embedder-Policy', 'require-corp');
      const path = decodeURIComponent(new URL(request.url, 'http://check').pathname);
      if (request.method === 'POST') {
        let body = '';
        request.on('data', (part) => (body += part));
        request.on('end', () => {
          response.setHeader('Content-Type', 'application/json');
          response.end(path === '/play' ? '{"server_id":"check"}' : '{}');
          if (path === '/stats/crash') end(JSON.parse(body).text);
          if (path === '/check/started') end(null);
        });
        return;
      }
      if (path === '/time') return response.end(String(Date.now()));
      if (path === '/check.js') {
        response.setHeader('Content-Type', 'text/javascript');
        return response.end(PRESS);
      }
      let file = normalize(path.startsWith('/player/') ? join(player, path.slice(8)) : join(web, path));
      if (path.endsWith('/')) file = join(file, 'index.html');
      if (!existsSync(file)) {
        response.statusCode = 404;
        return response.end();
      }
      if (path.endsWith('_threads_bg.wasm')) threads = true;
      if (path.endsWith('_bg.wasm')) drewWith = path.includes('webgpu') ? 'webgpu' : 'webgl';
      response.setHeader('Content-Type', TYPES[extname(file)] || 'application/octet-stream');
      if (extname(file) !== '.html') return createReadStream(file).pipe(response);
      const hub = `http://127.0.0.1:${server.address().port}`;
      response.end(readFileSync(file, 'utf8')
        .replace(/(<meta name="playlibre-hub" content=")[^"]*/, `$1${hub}`)
        .replace(/<link rel="preconnect"[^>]*>/, '')
        .replace('</body>', '<script type="module" src="/check.js"></script></body>'));
    });
    server.listen(0, '127.0.0.1', () => {
      browser = spawn(chrome, [
        '--headless=new', '--no-sandbox', '--no-first-run', '--disable-dev-shm-usage', `--user-data-dir=${profile}`,
        '--window-size=640,360', '--ignore-gpu-blocklist', '--use-angle=swiftshader', '--enable-unsafe-swiftshader',
        ...FLAGS[mode], `http://127.0.0.1:${server.address().port}/play/?game=starter:Tag`,
      ], { stdio: 'ignore' });
      browser.once('error', (error) => end(String(error)));
      timer = setTimeout(() => end(`it hadn't started after ${LONGEST_MS / 1000} s`), LONGEST_MS);
    });
  });
}

let failed = false;
for (const mode of wanted) {
  const { problem, drewWith, threads, seconds } = await check(mode);
  if (problem) {
    failed = true;
    console.log(`::error::The browser player stopped with ${mode}: ${problem.split('\n').slice(0, 2).join(' ')}`);
    console.log(problem);
  } else if (drewWith !== mode) {
    console.log(`::warning::This Chrome has no ${mode} to check the browser player with (it drew with ${drewWith})`);
  } else {
    console.log(`${mode}${threads ? ' with threads' : ''}: started in ${(seconds - RUNS_ON_MS / 1000).toFixed(1)} s and kept running`);
  }
}
process.exit(failed ? 1 : 0);
