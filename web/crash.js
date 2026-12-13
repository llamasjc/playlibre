const sent = new Set();

function install() {
  try {
    let id = localStorage.getItem('playlibre.install');
    if (!id) {
      id = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, '0')).join('');
      localStorage.setItem('playlibre.install', id);
    }
    return id;
  } catch {
    return null;
  }
}

function platform() {
  const ua = navigator.userAgent;
  const browser = /Edg\//.test(ua) ? 'edge' : /OPR\//.test(ua) ? 'opera' : /Firefox\//.test(ua) ? 'firefox'
    : /Chrome\//.test(ua) ? 'chrome' : /Safari\//.test(ua) ? 'safari' : 'other';
  const os = /Android/.test(ua) ? 'android' : /iPhone|iPad/.test(ua) ? 'ios' : /Windows/.test(ua) ? 'windows'
    : /Mac OS/.test(ua) ? 'macos' : /Linux|CrOS/.test(ua) ? 'linux' : 'other';
  return `web ${browser} ${os}`;
}

export function sendCrash(hub, text, version = 'website') {
  text = String(text || '').trim();
  if (!text || /^Script error\.?$/.test(text) || text.includes('extension://')) return;
  if (sent.has(text) || sent.size >= 5) return;
  if (navigator.globalPrivacyControl || navigator.doNotTrack === '1') return;
  const id = install();
  if (!id) return;
  sent.add(text);
  fetch(`${hub}/stats/crash`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ install: id, version, platform: platform(), text: text.slice(0, 16000) }),
    keepalive: true,
  }).catch(() => {});
}
